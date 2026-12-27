use crate::mega_client;
use crate::runner::{
    apply_run_result, load_account_credentials, refresh_single_account_with_mode, run_batch,
    run_job_action, SessionMode,
};
use crate::secrets::SecretStore;
use crate::startup;
use crate::state::{
    AccountRecord, AppState, AutoSelectPolicy, CollisionStrategy, RunOutcome, ScheduledJob,
    StateStore,
};
use crate::ui::{EventCallbacks, MegaManagerApp, ToastKind, UiEvent, UpdateUiState};
use crate::updater::{self, AvailableUpdate};
use chrono::{Duration, Utc};
use gpui::*;
use std::sync::Arc;
use uuid::Uuid;

/// Runs a blocking `StateStore::update` inside `tokio::task::spawn_blocking` so Tokio worker
/// threads are never blocked by advisory file-lock polling.
pub async fn spawn_store_update<F, R>(
    store: &StateStore,
    tx: &tokio::sync::mpsc::UnboundedSender<UiEvent>,
    mutate: F,
) -> Option<R>
where
    F: FnOnce(&mut AppState) -> anyhow::Result<R> + Send + 'static,
    R: Send + 'static,
{
    let store_clone = store.clone();
    match tokio::task::spawn_blocking(move || store_clone.update(mutate)).await {
        Ok(Ok((fresh, res))) => {
            let _ = tx.send(UiEvent::StateUpdated(fresh));
            Some(res)
        }
        Ok(Err(err)) => {
            let _ = tx.send(UiEvent::ToastError(format!(
                "Failed to save state: {err}"
            )));
            None
        }
        Err(err) => {
            let _ = tx.send(UiEvent::ToastError(format!(
                "State update task failed: {err}"
            )));
            None
        }
    }
}

/// Canonical scheduled-job execution shared by the 60s background ticker and manual `Run Now`.
/// Uses `session_mode` to reuse or fail-close when targeting an active MEGAcmd session.
/// Returns `(ok, summary, session_cleared)`.
pub async fn execute_scheduled_job(
    account: &AccountRecord,
    job: &ScheduledJob,
    store: &StateStore,
    secrets: &dyn SecretStore,
    tx: &tokio::sync::mpsc::UnboundedSender<UiEvent>,
    interactive_mfa: bool,
    session_mode: SessionMode,
) -> (bool, String, bool) {
    let mut cb = EventCallbacks {
        tx: tx.clone(),
        interactive_mfa,
    };
    let (res, session_cleared) =
        run_job_action(account, job.action, secrets, &mut cb, session_mode).await;
    if session_cleared {
        let _ = tx.send(UiEvent::ActiveSessionChanged(None));
    }
    let ok = res.outcome == RunOutcome::Success;
    let summary = res.message.clone();
    let job_id = job.id;
    let summary_for_store = summary.clone();
    let _ = spawn_store_update(store, tx, move |s| {
        apply_run_result(s, &res);
        if let Some(j) = s.jobs.iter_mut().find(|x| x.id == job_id) {
            let ran = Utc::now();
            j.last_run_at = Some(ran);
            let hours = j.interval_hours.clamp(1, 8760);
            j.next_run_at = Some(
                ran.checked_add_signed(Duration::hours(i64::from(hours)))
                    .unwrap_or(ran),
            );
            j.last_summary = Some(summary_for_store);
        }
        Ok(())
    })
    .await;
    (ok, summary, session_cleared)
}

impl MegaManagerApp {
    /// Centralized fail-closed state mutation helper for UI actions.
    /// Blocks all writes when `state_load_error.is_some()` and surfaces persistence errors.
    pub fn update_state<F, R>(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
        mutate: F,
    ) -> Option<R>
    where
        F: FnOnce(&mut AppState) -> anyhow::Result<R>,
    {
        if self.state_load_error.is_some() {
            self.push_toast(
                ToastKind::Error,
                "Edits are paused because state.json could not be loaded.",
                cx,
            );
            return None;
        }
        match self.store.update(mutate) {
            Ok((fresh, result)) => {
                self.state = fresh;
                cx.notify();
                Some(result)
            }
            Err(err) => {
                self.push_toast(ToastKind::Error, format!("Failed to save state: {err}"), cx);
                None
            }
        }
    }

    pub fn has_active_fuse_mounts(&self) -> bool {
        self.fuse_mounts.iter().any(|m| m.is_enabled)
    }

    pub fn start_refresh_targets(
        &mut self,
        targets: Vec<AccountRecord>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy || targets.is_empty() || self.state_load_error.is_some() {
            return;
        }
        // Single-account refresh targeting the currently logged-in MEGAcmd session can run
        // directly on the live session without logging out or unmounting WinFsp drives.
        let single_active_reuse = targets.len() == 1
            && self.active_session_account == Some(targets[0].id);

        let do_refresh = move |app: &mut MegaManagerApp, _window: &mut Window, cx: &mut Context<MegaManagerApp>| {
            app.is_busy = true;
            app.active_steps.clear();
            let store = app.store.clone();
            let secrets = Arc::clone(&app.secrets);
            let lock = Arc::clone(&app.mega_op_lock);
            let tx = app.event_tx.clone();
            let targets = targets.clone();

            app.rt.spawn(async move {
                let _guard = lock.lock().await;
                let mut callbacks = EventCallbacks {
                    tx: tx.clone(),
                    interactive_mfa: true,
                };

                if single_active_reuse {
                    let acc = &targets[0];
                    let (result, session_cleared) = refresh_single_account_with_mode(
                        acc,
                        secrets.as_ref(),
                        &mut callbacks,
                        SessionMode::ReuseActiveOnly,
                    )
                    .await;
                    let _ = tx.send(UiEvent::AccountRunFinished(result.account_id));
                    let res_clone = result.clone();
                    let saved = spawn_store_update(&store, &tx, move |s| {
                        apply_run_result(s, &res_clone);
                        Ok(())
                    })
                    .await
                    .is_some();
                    let is_err = result.outcome != RunOutcome::Success || !saved;
                    let message = if result.outcome != RunOutcome::Success {
                        result.message
                    } else if !saved {
                        "Account refreshed on MEGA, but failed to persist updated timestamp to state.json."
                            .to_string()
                    } else {
                        "Account refreshed — heartbeat uploaded & permanently deleted.".to_string()
                    };
                    let _ = tx.send(UiEvent::BatchFinished {
                        message,
                        is_error: is_err,
                        session_cleared,
                    });
                    return;
                }

                let summary = run_batch(
                    &targets,
                    &store,
                    secrets.as_ref(),
                    &mut callbacks,
                    |_idx, _total, _acc| {},
                    |result, persisted| {
                        let _ = tx.send(UiEvent::AccountRunFinished(result.account_id));
                        if let Ok(fresh) = persisted {
                            let _ = tx.send(UiEvent::StateUpdated(fresh));
                        }
                    },
                )
                .await;

                let message = if summary.has_issues() {
                    format!(
                        "Refresh finished: {} OK, {} skipped (2FA), {} failed.",
                        summary.succeeded, summary.skipped_2fa, summary.failed
                    )
                } else if targets.len() == 1 {
                    "Account refreshed successfully — heartbeat uploaded & permanently deleted."
                        .to_string()
                } else {
                    format!("All {} account(s) refreshed successfully.", summary.succeeded)
                };
                let _ = tx.send(UiEvent::BatchFinished {
                    message,
                    is_error: summary.has_issues(),
                    session_cleared: true,
                });
            });
            cx.notify();
        };

        if single_active_reuse {
            do_refresh(self, window, cx);
        } else {
            self.guard_session_switch("Unmount & Refresh", do_refresh, window, cx);
        }
    }

    pub fn test_account_quota(
        &mut self,
        account: AccountRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy || self.state_load_error.is_some() {
            return;
        }
        let is_active_session = self.active_session_account == Some(account.id);

        let run_quota = move |app: &mut MegaManagerApp, _window: &mut Window, cx: &mut Context<MegaManagerApp>| {
            app.is_busy = true;
            let store = app.store.clone();
            let secrets = Arc::clone(&app.secrets);
            let lock = Arc::clone(&app.mega_op_lock);
            let tx = app.event_tx.clone();
            let account = account.clone();

            app.rt.spawn(async move {
                let _guard = lock.lock().await;

                // When `is_active_session` is true, we skipped `guard_session_switch`: strictly
                // reuse the verified live session (fail closed if whoami disagrees, never logout).
                let (quota_res, session_cleared) = if is_active_session {
                    if !mega_client::is_active_session_for(&account.email).await {
                        let _ = tx.send(UiEvent::BatchFinished {
                            message: format!(
                                "Active MEGAcmd session is no longer logged in as '{}'. Reconnect in Files or unmount drives before retrying.",
                                account.email
                            ),
                            is_error: true,
                            session_cleared: false,
                        });
                        return;
                    }
                    (mega_client::fetch_quota_on_active_session().await, false)
                } else {
                    let creds = match load_account_credentials(&account, secrets.as_ref()) {
                        Ok(c) => c,
                        Err(msg) => {
                            let _ = tx.send(UiEvent::BatchFinished {
                                message: msg,
                                is_error: true,
                                session_cleared: false,
                            });
                            return;
                        }
                    };
                    (
                        mega_client::run_quota_check(
                            &account.email,
                            &creds.0,
                            creds.1.as_deref().map(String::as_str),
                        )
                        .await,
                        true,
                    )
                };

                match quota_res {
                    Ok((used, total)) => {
                        let acc_id = account.id;
                        let _ = spawn_store_update(&store, &tx, move |s| {
                            if let Some(a) = s.find_account_mut(acc_id) {
                                a.quota_used_bytes = Some(used);
                                a.quota_total_bytes = Some(total);
                                a.last_error = None;
                            }
                            Ok(())
                        })
                        .await;
                        let _ = tx.send(UiEvent::BatchFinished {
                            message: format!(
                                "{}: {} / {}",
                                account.display_name(),
                                crate::state::format_bytes(used),
                                crate::state::format_bytes(total)
                            ),
                            is_error: false,
                            session_cleared,
                        });
                    }
                    Err(err) => {
                        let _ = tx.send(UiEvent::BatchFinished {
                            message: err.to_string(),
                            is_error: true,
                            session_cleared,
                        });
                    }
                }
            });
            cx.notify();
        };

        if is_active_session {
            run_quota(self, window, cx);
        } else {
            self.guard_session_switch("Unmount & Test Quota", run_quota, window, cx);
        }
    }

    pub fn move_account_order(
        &mut self,
        id: Uuid,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_state(window, cx, |s| {
            s.move_account(id, delta);
            Ok(())
        });
    }

    pub fn toggle_account_enabled(
        &mut self,
        id: Uuid,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_state(window, cx, |s| {
            if let Some(a) = s.find_account_mut(id) {
                a.is_enabled = enabled;
            }
            Ok(())
        });
    }

    pub fn run_scheduled_job_now(
        &mut self,
        job: ScheduledJob,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy || self.state_load_error.is_some() {
            return;
        }
        let Some(account) = self.state.find_account(job.account_id).cloned() else {
            self.push_toast(ToastKind::Error, "Account for this job no longer exists.", cx);
            return;
        };
        let is_active = self.active_session_account == Some(account.id);
        let session_mode = if is_active {
            SessionMode::ReuseActiveOnly
        } else {
            SessionMode::FreshLogin
        };
        let do_run = move |app: &mut MegaManagerApp, _window: &mut Window, cx: &mut Context<MegaManagerApp>| {
            app.is_busy = true;
            let store = app.store.clone();
            let secrets = Arc::clone(&app.secrets);
            let lock = Arc::clone(&app.mega_op_lock);
            let tx = app.event_tx.clone();
            let job = job.clone();
            let account = account.clone();

            app.rt.spawn(async move {
                let _guard = lock.lock().await;
                let (ok, summary, session_cleared) = execute_scheduled_job(
                    &account,
                    &job,
                    &store,
                    secrets.as_ref(),
                    &tx,
                    true,
                    session_mode,
                )
                .await;
                let _ = tx.send(UiEvent::BatchFinished {
                    message: summary,
                    is_error: !ok,
                    session_cleared,
                });
            });
            cx.notify();
        };

        if is_active {
            do_run(self, window, cx);
        } else {
            self.guard_session_switch("Unmount & Run Job", do_run, window, cx);
        }
    }

    pub fn update_settings_start_with_windows(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state_load_error.is_some() {
            self.push_toast(
                ToastKind::Error,
                "Edits are paused because state.json could not be loaded.",
                cx,
            );
            return;
        }
        if let Err(err) = startup::set_start_with_windows(enabled) {
            self.push_toast(ToastKind::Error, err.to_string(), cx);
            return;
        }
        if self
            .update_state(window, cx, |s| {
                s.settings.start_with_windows = enabled;
                Ok(())
            })
            .is_some()
        {
            self.push_toast(
                ToastKind::Success,
                if enabled {
                    "MEGA Pulse will start with Windows."
                } else {
                    "Removed MEGA Pulse from Windows startup."
                },
                cx,
            );
        }
    }

    pub fn update_settings_close_to_tray(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .update_state(window, cx, |s| {
                s.settings.close_to_tray = enabled;
                Ok(())
            })
            .is_some()
        {
            self.tray.set_enabled(enabled);
            self.push_toast(
                ToastKind::Success,
                if enabled {
                    "Close to System Tray enabled — tray icon is now active."
                } else {
                    "Close to System Tray disabled — tray icon removed."
                },
                cx,
            );
        }
    }

    pub fn start_update_download(
        &mut self,
        avail: AvailableUpdate,
        manual: bool,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.update_state, UpdateUiState::Downloading { .. }) {
            return;
        }
        let ver = avail.version.clone();
        self.update_state = UpdateUiState::Downloading {
            version: ver.clone(),
            progress: 0.0,
        };
        let tx = self.event_tx.clone();
        self.rt.spawn(async move {
            let tx_prog = tx.clone();
            let ver_prog = ver.clone();
            let res = updater::download_and_stage_update(&avail, move |p| {
                let _ = tx_prog.send(UiEvent::UpdateDownloadProgress {
                    version: ver_prog.clone(),
                    progress: p,
                });
            })
            .await
            .map_err(|e| e.to_string());
            let _ = tx.send(UiEvent::UpdateStaged { manual, result: res });
        });
        cx.notify();
    }

    pub fn update_settings_check_updates(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .update_state(window, cx, |s| {
                s.settings.check_updates_automatically = enabled;
                Ok(())
            })
            .is_some()
        {
            self.push_toast(
                ToastKind::Info,
                if enabled {
                    "Automatic update checks enabled."
                } else {
                    "Automatic update checks disabled (you can still check manually)."
                },
                cx,
            );
        }
    }

    pub fn update_settings_auto_download_updates(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .update_state(window, cx, |s| {
                s.settings.auto_download_updates = enabled;
                Ok(())
            })
            .is_some()
        {
            if enabled && self.state.settings.check_updates_automatically {
                if let UpdateUiState::Available(avail) = self.update_state.clone() {
                    self.start_update_download(avail, false, cx);
                }
            }
            self.push_toast(
                ToastKind::Info,
                if enabled {
                    "Auto-update enabled — verified updates will download in the background."
                } else {
                    "Auto-update disabled — updates will wait for your Download click."
                },
                cx,
            );
        }
    }

    pub fn update_collision_strategy(
        &mut self,
        strategy: CollisionStrategy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_state(window, cx, |s| {
            s.settings.collision_strategy = strategy;
            Ok(())
        });
    }

    pub fn update_auto_policy(
        &mut self,
        policy: AutoSelectPolicy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_state(window, cx, |s| {
            s.settings.auto_account_policy = policy;
            Ok(())
        });
    }
}
