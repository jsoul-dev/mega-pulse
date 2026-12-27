use crate::mega_client::{self, RefreshError, RemoteEntry};
use crate::runner::load_account_credentials;
use crate::secrets::SecretStore;
use crate::state::{
    AccountRecord, StateStore, TransferDirection, TransferRecord, TransferStatus,
};
use crate::ui::ops::spawn_store_update;
use crate::ui::{MegaManagerApp, NavSection, ToastKind, UiEvent};
use chrono::Utc;
use gpui::*;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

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

impl MegaManagerApp {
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
    pub fn ensure_active_session_loaded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

        let do_load = move |app: &mut MegaManagerApp,
                            _window: &mut Window,
                            cx: &mut Context<MegaManagerApp>| {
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
                    let (pw, totp_code) = match load_account_credentials(&account, secrets.as_ref())
                    {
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

        let launch_picker = move |app: &mut MegaManagerApp,
                                  _window: &mut Window,
                                  _cx: &mut Context<MegaManagerApp>| {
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
        let switching =
            self.active_session_account.is_some() && self.active_session_account != Some(account.id);
        let strategy = self.state.settings.collision_strategy;

        let do_retry = move |app: &mut MegaManagerApp,
                             _window: &mut Window,
                             _cx: &mut Context<MegaManagerApp>| {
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
                            .unwrap_or_else(|| {
                                PathBuf::from(crate::state::default_downloads_path())
                            });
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
