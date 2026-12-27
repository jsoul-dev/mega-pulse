use crate::mega_client::{self, RefreshError, RemoteEntry};
use crate::runner::{
    apply_run_result, load_account_credentials, refresh_single_account_with_mode, run_batch,
    run_job_action, SessionMode,
};
use crate::secrets::SecretStore;
use crate::startup;
use crate::state::{
    AccountRecord, AppState, AutoSelectPolicy, CollisionStrategy, RunOutcome, ScheduledJob,
    StateStore, TransferDirection, TransferRecord, TransferStatus,
};
use crate::ui::{EventCallbacks, MegaManagerApp, NavSection, ToastKind, UiEvent, UpdateUiState};
use crate::updater::{self, AvailableUpdate};
use chrono::{Duration, Utc};
use gpui::*;
use std::future::Future;
use std::path::PathBuf;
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

/// Verifies under `mega_op_lock` that MEGAcmd's currently active session matches `expected_email`.
/// Prevents cross-account destructive operations if another task switched sessions.
pub async fn verify_active_session_matches(expected_email: &str) -> Result<(), RefreshError> {
    match mega_client::current_whoami().await? {
        Some(active) if active.eq_ignore_ascii_case(expected_email.trim()) => Ok(()),
        Some(other) => Err(RefreshError::Other(format!(
            "Active MEGAcmd session switched to '{other}'. Reload '{expected_email}' in Files before retrying."
        ))),
        None => Err(RefreshError::Other(format!(
            "MEGAcmd session is no longer logged in for '{expected_email}'. Click Reload to reconnect."
        ))),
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

    pub fn open_files_for_account(
        &mut self,
        account_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.nav = NavSection::Files;
        self.load_remote_directory(account_id, "/".to_string(), window, cx);
    }

    /// Automatically loads the current directory when the user opens Files & Mount
    /// while MEGAcmd is already logged in (e.g. an existing session detected at startup),
    /// so the file list never falsely shows "This folder is empty." before first load.
    pub fn ensure_active_session_loaded(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.browser_loading || self.is_busy {
            return;
        }
        let Some(active_id) = self.active_session_account else {
            return;
        };
        if self.browser_loaded_for.is_none() {
            self.browser_account_id = Some(active_id);
        }
        if self.browser_account_id != Some(active_id) {
            return;
        }
        let already_loaded = self
            .browser_loaded_for
            .as_ref()
            .is_some_and(|(id, p)| *id == active_id && p == &self.browser_path);
        if !already_loaded {
            self.load_remote_directory(active_id, self.browser_path.clone(), window, cx);
        }
    }

    pub fn load_remote_directory(
        &mut self,
        account_id: Uuid,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(account) = self.state.find_account(account_id).cloned() else {
            return;
        };
        let switching =
            self.active_session_account.is_some() && self.active_session_account != Some(account_id);

        let do_load = move |app: &mut MegaManagerApp, _window: &mut Window, cx: &mut Context<MegaManagerApp>| {
            app.browser_request_seq = app.browser_request_seq.wrapping_add(1);
            let req_seq = app.browser_request_seq;
            app.browser_loading = true;
            app.browser_error = None;
            app.browser_account_id = Some(account_id);
            let secrets = Arc::clone(&app.secrets);
            let lock = Arc::clone(&app.mega_op_lock);
            let tx = app.event_tx.clone();
            let account = account.clone();
            let target_path = path.clone();

            app.rt.spawn(async move {
                let _guard = lock.lock().await;
                let need_login = !mega_client::is_active_session_for(&account.email).await;
                if need_login {
                    let (pw, totp_code) = match load_account_credentials(&account, secrets.as_ref()) {
                        Ok(c) => c,
                        Err(msg) => {
                            let _ = tx.send(UiEvent::RemoteOpError {
                                request_seq: Some(req_seq),
                                message: msg,
                            });
                            return;
                        }
                    };
                    if let Err(err) = mega_client::login_session(
                        &account.email,
                        &pw,
                        totp_code.as_deref().map(String::as_str),
                    )
                    .await
                    {
                        // login_session logs out any prior session before attempting login,
                        // so clear active-session UI state so the sidebar never shows stale status.
                        let _ = tx.send(UiEvent::ActiveSessionChanged(None));
                        let _ = tx.send(UiEvent::FuseMountsUpdated(Vec::new()));
                        let _ = tx.send(UiEvent::RemoteOpError {
                            request_seq: Some(req_seq),
                            message: err.to_string(),
                        });
                        return;
                    }
                } else if let Err(err) = mega_client::ensure_https_enabled().await {
                    let _ = tx.send(UiEvent::RemoteOpError {
                        request_seq: Some(req_seq),
                        message: err.to_string(),
                    });
                    return;
                }

                match mega_client::list_remote_dir(&target_path).await {
                    Ok(entries) => {
                        let mounts = mega_client::list_fuse_mounts().await.unwrap_or_default();
                        let _ = tx.send(UiEvent::RemoteDirLoaded {
                            request_seq: req_seq,
                            account_id,
                            path: target_path,
                            entries,
                            mounts,
                        });
                    }
                    Err(err) => {
                        let _ = tx.send(UiEvent::RemoteOpError {
                            request_seq: Some(req_seq),
                            message: err.to_string(),
                        });
                    }
                }
            });
            cx.notify();
        };

        if switching {
            self.guard_session_switch("Unmount & Switch Account", do_load, window, cx);
        } else {
            do_load(self, window, cx);
        }
    }

    /// Canonical remote mutation helper for File Browser actions (mkdir, rename, delete, share, unshare).
    /// Always verifies under `mega_op_lock` that MEGAcmd's active session matches `account_id`
    /// before executing, preventing cross-account permanent deletion.
    pub fn spawn_remote_mutation<F, Fut>(
        &mut self,
        account_id: Uuid,
        reload_dir: String,
        cx: &mut Context<Self>,
        op: F,
    ) where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<UiEvent, RefreshError>> + Send + 'static,
    {
        if self.file_op_busy {
            return;
        }
        let Some(account) = self.state.find_account(account_id).cloned() else {
            return;
        };
        self.file_op_busy = true;
        self.browser_request_seq = self.browser_request_seq.wrapping_add(1);
        let req_seq = self.browser_request_seq;
        let lock = Arc::clone(&self.mega_op_lock);
        let tx = self.event_tx.clone();

        self.rt.spawn(async move {
            let _guard = lock.lock().await;
            if let Err(err) = verify_active_session_matches(&account.email).await {
                let _ = tx.send(UiEvent::RemoteOpError {
                    request_seq: Some(req_seq),
                    message: err.to_string(),
                });
                return;
            }
            match op().await {
                Ok(success_ev) => {
                    let _ = tx.send(success_ev);
                    if let Ok(entries) = mega_client::list_remote_dir(&reload_dir).await {
                        let mounts = mega_client::list_fuse_mounts().await.unwrap_or_default();
                        let _ = tx.send(UiEvent::RemoteDirLoaded {
                            request_seq: req_seq,
                            account_id,
                            path: reload_dir,
                            entries,
                            mounts,
                        });
                    }
                }
                Err(err) => {
                    let _ = tx.send(UiEvent::RemoteOpError {
                        request_seq: Some(req_seq),
                        message: err.to_string(),
                    });
                }
            }
        });
        cx.notify();
    }

    pub fn queue_upload_files(
        &mut self,
        account_id: Uuid,
        remote_dir: String,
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
        let Some(account) = self.state.find_account(account_id).cloned() else {
            return;
        };
        let switching =
            self.active_session_account.is_some() && self.active_session_account != Some(account_id);
        let strategy = self.state.settings.collision_strategy;

        let launch_picker = move |app: &mut MegaManagerApp, _window: &mut Window, _cx: &mut Context<MegaManagerApp>| {
            let store = app.store.clone();
            let secrets = Arc::clone(&app.secrets);
            let lock = Arc::clone(&app.mega_op_lock);
            let tx = app.event_tx.clone();
            let account = account.clone();
            let remote_dir = remote_dir.clone();
            let req_seq = app.browser_request_seq.wrapping_add(1);
            app.browser_request_seq = req_seq;

            app.rt.spawn(async move {
                let Some(files) = rfd::AsyncFileDialog::new()
                    .set_title("Select Files to Upload to MEGA")
                    .pick_files()
                    .await
                else {
                    return;
                };

                let _guard = lock.lock().await;
                if let Err(err) = ensure_logged_in_for(&account, secrets.as_ref(), &tx).await {
                    let _ = tx.send(UiEvent::ToastError(err));
                    return;
                }

                for handle in files {
                    let local_path = handle.path().to_path_buf();
                    let file_name = local_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("file")
                        .to_string();
                    let size_bytes = std::fs::metadata(&local_path).map(|m| m.len()).unwrap_or(0);
                    let remote_dest = if remote_dir == "/" {
                        format!("/{file_name}")
                    } else {
                        format!("{}/{file_name}", remote_dir.trim_end_matches('/'))
                    };

                    run_and_record_transfer(
                        &store,
                        &tx,
                        &account,
                        TransferDirection::Upload,
                        local_path.to_string_lossy().into_owned(),
                        remote_dest,
                        file_name,
                        size_bytes,
                        mega_client::upload_local_file(&local_path, &remote_dir, strategy),
                    )
                    .await;
                }

                if let Ok(entries) = mega_client::list_remote_dir(&remote_dir).await {
                    let mounts = mega_client::list_fuse_mounts().await.unwrap_or_default();
                    let _ = tx.send(UiEvent::RemoteDirLoaded {
                        request_seq: req_seq,
                        account_id,
                        path: remote_dir,
                        entries,
                        mounts,
                    });
                }
            });
        };

        if switching {
            self.guard_session_switch("Unmount & Upload", launch_picker, window, cx);
        } else {
            launch_picker(self, window, cx);
        }
    }

    pub fn download_remote_entry(
        &mut self,
        account_id: Uuid,
        entry: RemoteEntry,
        _window: &mut Window,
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
        let Some(account) = self.state.find_account(account_id).cloned() else {
            return;
        };
        let dl_dir = PathBuf::from(&self.state.settings.default_download_dir);
        let strategy = self.state.settings.collision_strategy;
        let store = self.store.clone();
        let lock = Arc::clone(&self.mega_op_lock);
        let tx = self.event_tx.clone();

        self.rt.spawn(async move {
            let _guard = lock.lock().await;
            if let Err(err) = verify_active_session_matches(&account.email).await {
                let _ = tx.send(UiEvent::ToastError(err.to_string()));
                return;
            }
            let local_dest = dl_dir.join(&entry.name).to_string_lossy().into_owned();
            run_and_record_transfer(
                &store,
                &tx,
                &account,
                TransferDirection::Download,
                local_dest,
                entry.path.clone(),
                entry.name.clone(),
                entry.size_bytes,
                mega_client::download_remote_file(&entry.path, &dl_dir, strategy),
            )
            .await;
        });
    }

    pub fn retry_transfer(
        &mut self,
        transfer: TransferRecord,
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
        let Some(account) = self.state.find_account(transfer.account_id).cloned() else {
            return;
        };
        let switching = self.active_session_account.is_some()
            && self.active_session_account != Some(account.id);
        let strategy = self.state.settings.collision_strategy;

        let do_retry = move |app: &mut MegaManagerApp, _window: &mut Window, _cx: &mut Context<MegaManagerApp>| {
            let store = app.store.clone();
            let secrets = Arc::clone(&app.secrets);
            let lock = Arc::clone(&app.mega_op_lock);
            let tx = app.event_tx.clone();
            let account = account.clone();
            let transfer = transfer.clone();

            app.rt.spawn(async move {
                let _guard = lock.lock().await;
                if let Err(err) = ensure_logged_in_for(&account, secrets.as_ref(), &tx).await {
                    let _ = tx.send(UiEvent::ToastError(err));
                    return;
                }

                match transfer.direction {
                    TransferDirection::Upload => {
                        let parent = transfer
                            .remote_path
                            .rsplit_once('/')
                            .map(|(p, _)| if p.is_empty() { "/" } else { p })
                            .unwrap_or("/")
                            .to_string();
                        let lp = PathBuf::from(&transfer.local_path);
                        run_and_record_transfer(
                            &store,
                            &tx,
                            &account,
                            TransferDirection::Upload,
                            transfer.local_path.clone(),
                            transfer.remote_path.clone(),
                            transfer.file_name.clone(),
                            transfer.size_bytes,
                            mega_client::upload_local_file(&lp, &parent, strategy),
                        )
                        .await;
                    }
                    TransferDirection::Download => {
                        let parent = PathBuf::from(&transfer.local_path)
                            .parent()
                            .map(PathBuf::from)
                            .unwrap_or_else(|| PathBuf::from(crate::state::default_downloads_path()));
                        run_and_record_transfer(
                            &store,
                            &tx,
                            &account,
                            TransferDirection::Download,
                            transfer.local_path.clone(),
                            transfer.remote_path.clone(),
                            transfer.file_name.clone(),
                            transfer.size_bytes,
                            mega_client::download_remote_file(
                                &transfer.remote_path,
                                &parent,
                                strategy,
                            ),
                        )
                        .await;
                    }
                }
            });
        };

        if switching {
            self.guard_session_switch("Unmount & Retry Transfer", do_retry, window, cx);
        } else {
            do_retry(self, window, cx);
        }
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

async fn ensure_logged_in_for(
    account: &AccountRecord,
    secrets: &dyn SecretStore,
    tx: &tokio::sync::mpsc::UnboundedSender<UiEvent>,
) -> Result<(), String> {
    let need_login = !mega_client::is_active_session_for(&account.email).await;
    if need_login {
        let (pw, totp_code) = load_account_credentials(account, secrets)?;
        if let Err(err) =
            mega_client::login_session(&account.email, &pw, totp_code.as_deref().map(String::as_str))
                .await
        {
            let _ = tx.send(UiEvent::ActiveSessionChanged(None));
            let _ = tx.send(UiEvent::FuseMountsUpdated(Vec::new()));
            return Err(err.to_string());
        }
        let _ = tx.send(UiEvent::ActiveSessionChanged(Some(account.id)));
    } else {
        mega_client::ensure_https_enabled()
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_and_record_transfer<Fut>(
    store: &StateStore,
    tx: &tokio::sync::mpsc::UnboundedSender<UiEvent>,
    account: &AccountRecord,
    direction: TransferDirection,
    local_path: String,
    remote_path: String,
    file_name: String,
    size_bytes: u64,
    exec: Fut,
) where
    Fut: Future<Output = Result<mega_client::TransferExecResult, RefreshError>>,
{
    let transfer_id = Uuid::new_v4();
    let rec = TransferRecord {
        id: transfer_id,
        account_id: account.id,
        account_email: account.email.clone(),
        direction,
        status: TransferStatus::Running,
        local_path,
        remote_path,
        file_name: file_name.clone(),
        size_bytes,
        created_at: Utc::now(),
        completed_at: None,
        error: None,
    };
    let _ = spawn_store_update(store, tx, move |s| {
        s.push_transfer(rec);
        Ok(())
    })
    .await;

    match exec.await {
        Ok(outcome) => {
            let final_target = outcome.target_path.clone();
            let skipped = outcome.skipped;
            let _ = spawn_store_update(store, tx, move |s| {
                if let Some(t) = s.transfers.iter_mut().find(|x| x.id == transfer_id) {
                    t.status = TransferStatus::Completed;
                    t.completed_at = Some(Utc::now());
                    match direction {
                        TransferDirection::Upload => t.remote_path = final_target,
                        TransferDirection::Download => t.local_path = final_target,
                    }
                    if skipped {
                        t.error = Some("Skipped because destination already exists.".to_string());
                    }
                }
                Ok(())
            })
            .await;
            let verb = if skipped {
                "Skipped existing"
            } else {
                match direction {
                    TransferDirection::Upload => "Uploaded",
                    TransferDirection::Download => "Downloaded",
                }
            };
            let _ = tx.send(UiEvent::ToastSuccess(format!("{verb} {file_name}")));
        }
        Err(err) => {
            let msg = err.to_string();
            let msg_for_store = msg.clone();
            let _ = spawn_store_update(store, tx, move |s| {
                if let Some(t) = s.transfers.iter_mut().find(|x| x.id == transfer_id) {
                    t.status = TransferStatus::Failed;
                    t.completed_at = Some(Utc::now());
                    t.error = Some(msg_for_store);
                }
                Ok(())
            })
            .await;
            let _ = tx.send(UiEvent::ToastError(format!(
                "{} failed ({file_name}): {msg}",
                direction.label()
            )));
        }
    }
}
