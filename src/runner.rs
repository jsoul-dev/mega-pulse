use crate::mega_client::{
    fetch_quota_on_active_session, is_active_session_for, run_account_heartbeat,
    run_account_heartbeat_on_active_session, run_quota_check, sanitize_untrusted_text,
    RefreshError, RefreshStep,
};
use crate::secrets::SecretStore;
use crate::state::{
    format_bytes, AccountRecord, AppState, JobActionType, RunLogEntry, RunOutcome, StateStore,
};
use crate::totp;
use chrono::Utc;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};
use uuid::Uuid;
use zeroize::Zeroizing;

pub const INTER_ACCOUNT_DELAY: Duration = Duration::from_secs(2);

pub type MfaPromptFuture = Pin<Box<dyn Future<Output = Option<Zeroizing<String>>> + Send>>;

pub trait RefreshCallbacks: Send {
    fn on_step(&mut self, account_id: Uuid, step: RefreshStep);
    fn request_mfa_code(&mut self, account_id: Uuid, email: &str) -> MfaPromptFuture;
}

#[derive(Debug, Clone)]
pub struct AccountRunResult {
    pub account_id: Uuid,
    pub email: String,
    pub outcome: RunOutcome,
    pub message: String,
    pub duration_ms: u64,
    pub quota_used_bytes: Option<u64>,
    pub quota_total_bytes: Option<u64>,
}

impl AccountRunResult {
    fn outcome_only(
        account: &AccountRecord,
        outcome: RunOutcome,
        message: impl Into<String>,
        started: Instant,
    ) -> Self {
        Self {
            account_id: account.id,
            email: account.email.clone(),
            outcome,
            message: message.into(),
            duration_ms: started.elapsed().as_millis() as u64,
            quota_used_bytes: None,
            quota_total_bytes: None,
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct BatchSummary {
    pub succeeded: usize,
    pub skipped_2fa: usize,
    pub failed: usize,
    pub persist_errors: usize,
}

impl BatchSummary {
    pub fn has_issues(self) -> bool {
        self.failed > 0 || self.skipped_2fa > 0 || self.persist_errors > 0
    }
}

pub fn load_account_credentials(
    account: &AccountRecord,
    secrets: &dyn SecretStore,
) -> Result<(Zeroizing<String>, Option<Zeroizing<String>>), String> {
    let password = match secrets.get_password(account.id) {
        Ok(Some(pw)) if !pw.is_empty() => pw,
        Ok(_) => return Err(RefreshError::MissingPassword.to_string()),
        Err(_) => {
            return Err(
                "Could not read password from Windows Credential Manager. Edit the account to re-save credentials."
                    .to_string(),
            );
        }
    };

    let auto_totp = match secrets.get_totp_secret(account.id) {
        Ok(Some(secret)) if !secret.trim().is_empty() => match totp::generate_totp_code(&secret) {
            Ok(code) => Some(code),
            Err(err) => return Err(RefreshError::TotpError(err.to_string()).to_string()),
        },
        Ok(_) => None,
        Err(_) => {
            return Err(
                "Could not read TOTP secret from Windows Credential Manager. Edit the account to re-save or clear it."
                    .to_string(),
            );
        }
    };

    Ok((password, auto_totp))
}

/// Controls how a single-account operation interacts with an active MEGAcmd session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionMode {
    /// Always log in cleanly and log out after finishing (standard batch / headless behavior).
    FreshLogin,
    /// Must run strictly on the already-authenticated MEGAcmd session for `account.email`.
    /// Never calls `logout` or `login_session`; fails closed if the session changed or logged out
    /// so active WinFsp mounts are never unmounted without explicit confirmation.
    ReuseActiveOnly,
    /// Reuse the live session when it matches `account.email`; otherwise perform a fresh login.
    /// Only safe when the caller has already verified there are no active WinFsp mounts.
    ReuseActiveOrLogin,
}

/// Runs a scheduled job action according to `session_mode`.
/// Returns `(result, session_cleared)` where `session_cleared` is `true` only when a
/// MEGAcmd `logout`/`login_session` was actually attempted.
pub async fn run_job_action(
    account: &AccountRecord,
    action: JobActionType,
    secrets: &dyn SecretStore,
    callbacks: &mut dyn RefreshCallbacks,
    session_mode: SessionMode,
) -> (AccountRunResult, bool) {
    match action {
        JobActionType::TouchMaintenanceFile => {
            refresh_single_account_with_mode(account, secrets, callbacks, session_mode).await
        }
        JobActionType::RefreshQuota | JobActionType::HealthCheck => {
            let started = Instant::now();
            let active_matches = session_mode != SessionMode::FreshLogin
                && is_active_session_for(&account.email).await;

            if session_mode == SessionMode::ReuseActiveOnly && !active_matches {
                return (
                    AccountRunResult::outcome_only(
                        account,
                        RunOutcome::Failed,
                        format!(
                            "Active MEGAcmd session is no longer logged in as '{}'. Reconnect in Files or unmount drives before retrying.",
                            account.email
                        ),
                        started,
                    ),
                    false,
                );
            }

            callbacks.on_step(account.id, RefreshStep::FetchingQuota);
            let (quota_res, session_cleared) = if active_matches {
                (fetch_quota_on_active_session().await, false)
            } else {
                let (password, auto_totp) = match load_account_credentials(account, secrets) {
                    Ok(creds) => creds,
                    Err(msg) => {
                        return (
                            AccountRunResult::outcome_only(
                                account,
                                RunOutcome::Failed,
                                msg,
                                started,
                            ),
                            false,
                        );
                    }
                };
                (
                    run_quota_check(
                        &account.email,
                        &password,
                        auto_totp.as_deref().map(String::as_str),
                    )
                    .await,
                    true,
                )
            };

            let res = match quota_res {
                Ok((used, total)) => AccountRunResult {
                    account_id: account.id,
                    email: account.email.clone(),
                    outcome: RunOutcome::Success,
                    message: format!(
                        "{} OK · {} / {}",
                        action.label(),
                        format_bytes(used),
                        format_bytes(total)
                    ),
                    duration_ms: started.elapsed().as_millis() as u64,
                    quota_used_bytes: Some(used),
                    quota_total_bytes: Some(total),
                },
                Err(RefreshError::MfaRequired) => AccountRunResult::outcome_only(
                    account,
                    RunOutcome::Skipped2Fa,
                    "2FA required; save a TOTP secret in Edit Account for unattended quota/health checks.",
                    started,
                ),
                Err(err) => AccountRunResult::outcome_only(
                    account,
                    RunOutcome::Failed,
                    err.to_string(),
                    started,
                ),
            };
            (res, session_cleared)
        }
    }
}

pub async fn refresh_single_account(
    account: &AccountRecord,
    secrets: &dyn SecretStore,
    callbacks: &mut dyn RefreshCallbacks,
) -> AccountRunResult {
    refresh_single_account_with_mode(account, secrets, callbacks, SessionMode::FreshLogin)
        .await
        .0
}

/// Refreshes a single account's keepalive heartbeat according to `session_mode`.
/// Returns `(result, session_cleared)` where `session_cleared` is `true` only when a
/// MEGAcmd `logout`/`login_session` was actually attempted.
pub async fn refresh_single_account_with_mode(
    account: &AccountRecord,
    secrets: &dyn SecretStore,
    callbacks: &mut dyn RefreshCallbacks,
    session_mode: SessionMode,
) -> (AccountRunResult, bool) {
    let started = Instant::now();
    let folder = account.effective_folder();

    let active_matches =
        session_mode != SessionMode::FreshLogin && is_active_session_for(&account.email).await;

    if session_mode == SessionMode::ReuseActiveOnly && !active_matches {
        return (
            AccountRunResult::outcome_only(
                account,
                RunOutcome::Failed,
                format!(
                    "Active MEGAcmd session is no longer logged in as '{}'. Reconnect in Files or unmount drives before retrying.",
                    account.email
                ),
                started,
            ),
            false,
        );
    }

    let (final_result, session_cleared) = if active_matches {
        let res = run_account_heartbeat_on_active_session(folder, |step| {
            callbacks.on_step(account.id, step);
        })
        .await;
        (res, false)
    } else {
        let (password, auto_totp) = match load_account_credentials(account, secrets) {
            Ok(creds) => creds,
            Err(msg) => {
                return (
                    AccountRunResult::outcome_only(account, RunOutcome::Failed, msg, started),
                    false,
                );
            }
        };

        let first_attempt = run_account_heartbeat(
            &account.email,
            &password,
            auto_totp.as_deref().map(String::as_str),
            folder,
            |step| {
                callbacks.on_step(account.id, step);
            },
        )
        .await;

        let res = match first_attempt {
            Ok(success) => Ok(success),
            Err(RefreshError::MfaRequired) => {
                callbacks.on_step(account.id, RefreshStep::WaitingForMfa);
                let prompted = callbacks.request_mfa_code(account.id, &account.email).await;
                match prompted {
                    Some(code) => {
                        let trimmed = Zeroizing::new(code.trim().to_string());
                        if trimmed.is_empty() {
                            return (
                                AccountRunResult::outcome_only(
                                    account,
                                    RunOutcome::Skipped2Fa,
                                    "2FA code was empty; refresh skipped. Retry and enter a 6-digit code.",
                                    started,
                                ),
                                true,
                            );
                        }
                        run_account_heartbeat(
                            &account.email,
                            &password,
                            Some(trimmed.as_str()),
                            folder,
                            |step| {
                                callbacks.on_step(account.id, step);
                            },
                        )
                        .await
                    }
                    None => {
                        return (
                            AccountRunResult::outcome_only(
                                account,
                                RunOutcome::Skipped2Fa,
                                "2FA required; save a TOTP secret in Edit Account or enter a code in the desktop app.",
                                started,
                            ),
                            true,
                        );
                    }
                }
            }
            Err(other) => Err(other),
        };
        (res, true)
    };

    let outcome = match final_result {
        Ok(success) => {
            let orphan_note = if success.cleaned_orphans > 0 {
                format!(" (cleaned {} leftover)", success.cleaned_orphans)
            } else {
                String::new()
            };
            let message = format!(
                "Uploaded & deleted {} · {} / {}{}",
                success.uploaded_filename,
                format_bytes(success.quota_used_bytes),
                format_bytes(success.quota_total_bytes),
                orphan_note
            );
            AccountRunResult {
                account_id: account.id,
                email: account.email.clone(),
                outcome: RunOutcome::Success,
                message,
                duration_ms: success.duration_ms,
                quota_used_bytes: Some(success.quota_used_bytes),
                quota_total_bytes: Some(success.quota_total_bytes),
            }
        }
        Err(err) => {
            AccountRunResult::outcome_only(account, RunOutcome::Failed, err.to_string(), started)
        }
    };
    (outcome, session_cleared)
}

pub fn apply_run_result(state: &mut AppState, result: &AccountRunResult) {
    if let Some(acc) = state.find_account_mut(result.account_id) {
        match result.outcome {
            RunOutcome::Success => {
                acc.last_refreshed_at = Some(Utc::now());
                acc.last_error = None;
                if let (Some(used), Some(total)) =
                    (result.quota_used_bytes, result.quota_total_bytes)
                {
                    acc.quota_used_bytes = Some(used);
                    acc.quota_total_bytes = Some(total);
                }
            }
            RunOutcome::Failed | RunOutcome::Skipped2Fa => {
                acc.last_error = Some(result.message.clone());
            }
        }
    }

    state.push_history(RunLogEntry::new(
        result.account_id,
        &result.email,
        result.outcome,
        &result.message,
        result.duration_ms,
    ));
}

pub async fn run_batch<FStart, FDone>(
    targets: &[AccountRecord],
    store: &StateStore,
    secrets: &dyn SecretStore,
    callbacks: &mut dyn RefreshCallbacks,
    mut on_start: FStart,
    mut on_finished: FDone,
) -> BatchSummary
where
    FStart: FnMut(usize, usize, &AccountRecord),
    FDone: FnMut(&AccountRunResult, Result<AppState, anyhow::Error>),
{
    let mut summary = BatchSummary::default();
    let total = targets.len();

    for (idx, account) in targets.iter().enumerate() {
        if idx > 0 {
            tokio::time::sleep(INTER_ACCOUNT_DELAY).await;
        }
        on_start(idx, total, account);

        let result = refresh_single_account(account, secrets, callbacks).await;
        match result.outcome {
            RunOutcome::Success => summary.succeeded += 1,
            RunOutcome::Skipped2Fa => summary.skipped_2fa += 1,
            RunOutcome::Failed => summary.failed += 1,
        }

        let persisted = store.update(|state| {
            apply_run_result(state, &result);
            Ok(())
        });

        let fresh_state = match persisted {
            Ok((state, ())) => Ok(state),
            Err(err) => {
                summary.persist_errors += 1;
                Err(err)
            }
        };
        on_finished(&result, fresh_state);
    }

    summary
}

pub struct HeadlessCallbacks;

impl RefreshCallbacks for HeadlessCallbacks {
    fn on_step(&mut self, _account_id: Uuid, step: RefreshStep) {
        println!("    -> {}", step.label());
    }

    fn request_mfa_code(&mut self, _account_id: Uuid, _email: &str) -> MfaPromptFuture {
        Box::pin(async { None })
    }
}

pub async fn run_headless(only_due: bool, store: &StateStore, secrets: &dyn SecretStore) -> i32 {
    let state = match store.load() {
        Ok(s) => s,
        Err(err) => {
            eprintln!(
                "error: failed to load state ({}): {}",
                store.path().display(),
                sanitize_untrusted_text(&err.to_string())
            );
            return 1;
        }
    };

    if state.accounts.is_empty() {
        eprintln!(
            "No MEGA accounts configured in {}. Open the desktop UI to add an account first.",
            store.path().display()
        );
        return 2;
    }

    let now = Utc::now();
    let targets: Vec<AccountRecord> = state
        .accounts
        .iter()
        .filter(|acc| acc.is_enabled && (!only_due || acc.is_due(now)))
        .cloned()
        .collect();

    if targets.is_empty() {
        println!(
            "All {} account(s) are fresh or disabled. Nothing due.",
            state.accounts.len()
        );
        return 0;
    }

    // Refuse to silently log out MEGAcmd and unmount active WinFsp drives (fail closed when logged in).
    if crate::mega_client::current_whoami()
        .await
        .ok()
        .flatten()
        .is_some()
    {
        match crate::mega_client::list_fuse_mounts().await {
            Ok(mounts) => {
                let active_count = mounts.iter().filter(|m| m.is_enabled).count();
                if active_count > 0 {
                    eprintln!(
                        "error: {active_count} active WinFsp mount(s) detected. Unmount them before running --run-all so pending writes are not discarded."
                    );
                    return 1;
                }
            }
            Err(err) => {
                eprintln!(
                    "error: could not verify active WinFsp mounts before --run-all ({}). Aborting to protect pending mount writes.",
                    sanitize_untrusted_text(&err.to_string())
                );
                return 1;
            }
        }
    }

    println!(
        "Starting MEGA keepalive refresh for {} account(s)…",
        targets.len()
    );

    let mut callbacks = HeadlessCallbacks;
    let summary = run_batch(
        &targets,
        store,
        secrets,
        &mut callbacks,
        |idx, total, acc| {
            println!(
                "[{}/{}] {} ({})",
                idx + 1,
                total,
                sanitize_untrusted_text(acc.display_name()),
                sanitize_untrusted_text(&acc.email)
            );
        },
        |result, persisted| {
            let safe_msg = sanitize_untrusted_text(&result.message);
            match result.outcome {
                RunOutcome::Success => {
                    println!("  [OK] {safe_msg} ({} ms)", result.duration_ms);
                }
                RunOutcome::Skipped2Fa => {
                    eprintln!("  [2FA SKIP] {safe_msg}");
                }
                RunOutcome::Failed => {
                    eprintln!("  [FAIL] {safe_msg}");
                }
            }
            if let Err(err) = persisted {
                eprintln!(
                    "  warning: failed to persist state: {}",
                    sanitize_untrusted_text(&err.to_string())
                );
            }
        },
    )
    .await;

    println!(
        "Summary: {} succeeded, {} skipped (2FA), {} failed.",
        summary.succeeded, summary.skipped_2fa, summary.failed
    );

    if summary.has_issues() {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AccountRecord;

    #[test]
    fn apply_run_result_updates_account_and_history_on_success() {
        let mut state = AppState::default();
        let acc = AccountRecord::new("user@example.com".into(), "Archive".into(), false);
        let id = acc.id;
        state.accounts.push(acc);

        let ok = AccountRunResult {
            account_id: id,
            email: "user@example.com".into(),
            outcome: RunOutcome::Success,
            message: "Uploaded & deleted".into(),
            duration_ms: 1200,
            quota_used_bytes: Some(1024),
            quota_total_bytes: Some(2048),
        };
        apply_run_result(&mut state, &ok);

        let updated = state.find_account(id).unwrap();
        assert!(updated.last_refreshed_at.is_some());
        assert!(updated.last_error.is_none());
        assert_eq!(updated.quota_used_bytes, Some(1024));
        assert_eq!(updated.quota_total_bytes, Some(2048));
        assert_eq!(state.history.len(), 1);
        assert_eq!(state.history[0].outcome, RunOutcome::Success);

        let prev_refresh = updated.last_refreshed_at;
        let fail = AccountRunResult {
            account_id: id,
            email: "user@example.com".into(),
            outcome: RunOutcome::Failed,
            message: "Rate limited".into(),
            duration_ms: 400,
            quota_used_bytes: None,
            quota_total_bytes: None,
        };
        apply_run_result(&mut state, &fail);

        let after_fail = state.find_account(id).unwrap();
        assert_eq!(after_fail.last_refreshed_at, prev_refresh);
        assert_eq!(after_fail.last_error.as_deref(), Some("Rate limited"));
        assert_eq!(state.history.len(), 2);
        assert_eq!(state.history[0].outcome, RunOutcome::Failed);
    }
}
