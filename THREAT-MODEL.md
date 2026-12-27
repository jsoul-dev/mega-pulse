# Threat model: MEGA Pulse (`mega-pulse`)
<!-- threat-model-format: 1 -->

## System
**MEGA Pulse** (`mega-pulse`) is a Windows desktop GUI (Rust + GPUI) and headless CLI (`--run-all`, `--only-due`) operated locally by a single user to keep free MEGA.nz accounts active via periodic upload-and-delete heartbeats, browse/manage remote files, mount remote drives via WinFsp, track transfers, run scheduled maintenance jobs, export/import encrypted account vaults, and perform SHA-256-verified in-app updates. It invokes MEGA's official `MEGAclient.exe` (MEGAcmd) directly without shell interpolation (`CREATE_NO_WINDOW`), enforces fail-closed HTTPS file transfers (`https on`), stores secrets in Windows Credential Manager (service `mega-pulse`, migrating legacy `mega-keepalive`), optionally registers autostart in `HKCU\...\Run` and a current-user Windows Task Scheduler XML task, and persists non-secret metadata, transfers, scheduled jobs, settings, and run history in `%APPDATA%\mega-pulse\state.json`. Unit tests (`#[cfg(test)]`) do not ship in the release binary.

## Principals
- P1 Network / Remote MEGA Server / GitHub Releases: Any party on the network path or a compromised remote endpoint. Controls: HTTP/HTTPS responses, API error strings, remote Cloud Drive node metadata, and GitHub Release metadata/archives. Trusted for: nothing beyond TLS-authenticated responses and SHA-256-verified release archives.
- P2 Local Co-tenant / Unprivileged Process (assumed): Another local process or user able to access shared temp paths or inspect world-readable locations if `--state-path` or exported backups are stored in shared folders. Controls: pre-existing files/symlinks in shared directories, other local windows, CLI logs if redirected. Trusted for: nothing.
- P3 Local Operator: The signed-in Windows user running the GUI or Windows Task Scheduler job. Controls: CLI flags, credentials/TOTP/backup passphrases, file browser commands, scheduler jobs, settings, and `state.json`. Trusted for: administering their own MEGA accounts and Windows Credential Manager vault.

## Assets
- A1 MEGA account credentials (passwords, TOTP secrets, and backup passphrases): Compromise grants full access to the user's encrypted MEGA Cloud Drive.
- A2 Active MEGA session tokens (`sid`): Exposure in logs, exported logs, or `state.json` allows session hijacking until server-side expiry/logout.
- A3 User files stored on MEGA.nz & local executable integrity: Unintended automated deletion causes irreversible data loss; compromised update binary enables code execution.
- A4 Account state, settings, schedules & run history (`state.json`): Corruption or silent reset wipes configured accounts and audit history.

## Wanted
- W1 Leakage of passwords, TOTP secrets, backup passphrases, or active MEGA `sid` tokens to `state.json`, config-only backups, exported logs, stdout/stderr, or error strings (assumed). Where: S1, S2, S4, S5. Why: Directly exposes A1 or A2.
- W2 Unintended automated deletion or modification of user files on MEGA.nz, cross-account deletion, or unwarned WinFsp unmount on session switch (assumed). Where: S1, S4. Why: Permanent delete (`rm -f`) bypasses MEGA's Rubbish Bin (A3).
- W3 Downgrade from HTTPS to plaintext HTTP, unverified update installation, ZIP path traversal, or command/argument/script injection into `MEGAclient.exe`, `reg.exe`, `schtasks.exe`, or the PowerShell update swap helper (assumed). Where: S1, S3, S5. Why: Exposes A2 or compromises A3.
- W4 Symlink/temp-file clobbering, race-induced data loss, or silent overwrite of `state.json` during concurrent GUI + Task Scheduler execution (assumed). Where: S3, S5. Why: Corrupts A4 or overwrites local files.
- W5 Panic, DoS (oversized/malformed imports, extreme Argon2id params, oversized ZIPs), or secret exposure while parsing untrusted inputs (assumed). Where: S1, S2, S3, S4, S5. Why: Breaks reliability or leaks A1.

## Not wanted
- N1 Attacks requiring an already-compromised Windows user account with full access to Windows Credential Manager and `%APPDATA%`. Reason: Accepted risk (same privilege boundary as P3). Source: Desktop single-user operating model (assumed).

## Validation
- V1 Every finding must name the principal (`P1`–`P3`), exact `file:line`, control bypassed, and concrete input or network response reaching the sink.
- V2 Verify changes with `cargo test` and `cargo clippy --all-targets -- -D warnings`.

## Surfaces

### S1 MEGAcmd Subprocess, File Browser, WinFsp & Heartbeat Engine
- paths: `src/mega_client.rs`, `src/runner.rs`
- reached by: P1, P3
- input: MEGAcmd stdout/stderr/exit codes, local upload/download paths, WinFsp mount names, and account credentials retrieved from `SecretStore`.
- invariants:
  - I1 `MEGAclient.exe` is invoked directly via `tokio::process::Command` with `CREATE_NO_WINDOW`, bounded timeouts (60s/600s), fail-closed HTTPS (`enforce_https`), and strict path/mount-name validation (`validate_remote_path`, `validate_mount_name`) rejecting traversal and `-` flags. Enforced: `src/mega_client.rs` `run_mega_cmd_with_timeout`, `enforce_https`, `validate_remote_path`, `validate_mount_name`, `login_session`.
  - I2 External MEGAcmd error text redacts URLs and `sid=` query params and strips control/bidi characters; `export_public_link` reads stdout only on exit `0` and rejects `sid=`. Enforced: `src/mega_client.rs` `sanitize_untrusted_text`, `extract_mega_url`, `export_public_link`.
  - I3 Automated heartbeat permanent deletion (`rm -f`) only targets direct child files of the normalized maintenance folder matching strict `.mega-pulse-<alnum-_>.txt` (or legacy `.mega-keepalive-<alnum-_>.txt`) naming or the uploaded heartbeat filename. Enforced: `src/mega_client.rs` `is_heartbeat_filename`, `normalize_remote_folder`, `perform_authenticated_heartbeat`.
  - I4 Fresh-login heartbeat/quota sessions run `logout` before returning; single-account operations reusing an already-authenticated session enforce fail-closed HTTPS (`enforce_https`) and `SessionMode::ReuseActiveOnly` (never falling back to `logout` when a session switch was not confirmed), and local temp upload files use unique `create_new(true)` directories cleaned up on `Drop`. Enforced: `src/mega_client.rs` `run_account_heartbeat`, `run_account_heartbeat_on_active_session`, `fetch_quota_on_active_session`, `TempHeartbeatFile`; `src/runner.rs` `SessionMode`.
- sinks: `MEGAclient.exe` subprocess arguments, local download/temp files, `state.json` error fields, CLI stdout/stderr.

### S2 Credential Vault & TOTP Generator
- paths: `src/secrets.rs`, `src/totp.rs`
- reached by: P3
- input: Passwords, Base32 TOTP secrets, `otpauth://` URIs, and account UUIDs.
- invariants:
  - I5 Passwords and TOTP secrets are stored only in Windows Credential Manager (`mega-pulse`, migrating legacy `mega-keepalive`) keyed by validated `Uuid` and wrapped in `Zeroizing<String>`. Enforced: `src/secrets.rs` `OsKeyringStore`, `SecretStore`.
  - I6 Account credential deletion removes both password and TOTP entries across both current and legacy services without short-circuiting. Enforced: `src/secrets.rs` `OsKeyringStore::remove_entry`, `SecretStore::delete_all_for_account`.
  - I7 TOTP inputs enforce minimum 10-byte secret length, `step > 0`, and `digits == 6`, never echoing secret bytes in errors. Enforced: `src/totp.rs` `build_totp`.
- sinks: Windows Credential Manager (`keyring::Entry`), TOTP token generation.

### S3 Local State Store, Autostart, Task Scheduler, Single-Instance, System Tray & CLI Entrypoint
- paths: `src/state.rs`, `src/cli.rs`, `src/main.rs`, `src/startup.rs`, `src/task_scheduler.rs`, `src/single_instance.rs`, `src/tray.rs`
- reached by: P2, P3
- input: CLI arguments, `state.json`, startup registry toggle, Windows Task Scheduler toggle, and Win32 system tray messages.
- invariants:
  - I8 State writes and first-launch legacy state migrations acquire an advisory lock file (`.state.json.lock`), reload/check latest disk state, write to a unique `create_new(true)` temp file with `sync_all`, and atomically rename into place via `write_bytes_atomic`. Enforced: `src/state.rs` `StateStore::update`, `write_bytes_atomic`, `migrate_legacy_state_file`.
  - I9 Account IDs deserialize strictly as `Uuid` and duplicate account IDs are rejected on load. Enforced: `src/state.rs` `AccountRecord`, `AppState::validate`.
  - I10 `state.json` and sanitized log exports store no passwords, TOTP secrets, or MEGA session tokens. Enforced: `src/state.rs` `AccountRecord`, `RunLogEntry`, `AppState::export_sanitized_logs`.
  - I11 Autostart and Task Scheduler invoke only `%SystemRoot%\System32\reg.exe` and `%SystemRoot%\System32\schtasks.exe` (`CREATE_NO_WINDOW`, no shell interpolation) via a unique `create_new(true)` XML temp file (`LeastPrivilege`, XML-escaped `<Command>`) pointing strictly to `std::env::current_exe()`. Enforced: `src/startup.rs` `set_start_with_windows`; `src/task_scheduler.rs` `TempTaskXmlFile`, `build_task_xml`, `enable_scheduled_task`, `disable_scheduled_task`.
  - I16 Desktop GUI launches enforce a normalized per-user named mutex (`Local\MegaPulse_SingleInstance`) treating `ERROR_ACCESS_DENIED` as already running, with `EnumWindows` + PID executable verification before focusing (including tray-hidden windows; the tray host uses distinct title `MegaPulse_TrayHost`), while keeping headless `--run-all` CLI unblocked. Enforced: `src/single_instance.rs` `SingleInstanceGuard::try_acquire`, `focus_existing_verified_window`; `src/tray.rs` `TrayController`, `tray_wnd_proc`.
- sinks: Filesystem writes, `System32\reg.exe`, `System32\schtasks.exe`, Win32 named mutex, `Shell_NotifyIconW`.

### S4 GPUI Desktop Workspace & Event Loop
- paths: `src/ui/mod.rs`, `src/ui/theme.rs`, `src/ui/sidebar.rs`, `src/ui/dialogs.rs`, `src/ui/ops.rs`, `src/ui/remote_ops.rs`, `src/ui/dashboard.rs`, `src/ui/accounts.rs`, `src/ui/files.rs`, `src/ui/mount_bar.rs`, `src/ui/transfers.rs`, `src/ui/scheduler.rs`, `src/ui/settings_logs.rs`
- reached by: P3 (and renders sanitized remote strings from P1)
- input: User form fields (credentials, TOTP, backup passphrases, remote paths, mount names, job configs) and `AppState`.
- invariants:
  - I12 Startup `store.load()` failures fail closed (`state_load_error.is_some()`) and pause all state mutations via `update_state`. Enforced: `src/ui/mod.rs` `MegaManagerApp::new`, `src/ui/ops.rs` `MegaManagerApp::update_state`.
  - I13 Keyring writes during Add/Edit/Import roll back on failure. Enforced: `src/ui/dialogs.rs` `MegaManagerApp::commit_account_save`; `src/backup.rs` `import_backup_file`.
  - I14 Interactive secrets (passwords, TOTP, 2FA codes, backup passphrases) are wrapped in `Zeroizing<String>` and scrubbed from modal `InputState` entities in `.on_close`. Enforced: `src/ui/dialogs.rs` `open_account_dialog`, `open_mfa_dialog`, `open_export_backup_dialog`, `open_import_passphrase_dialog`.
  - I15 Session switches/logouts (including removing the active account) while a WinFsp mount is active prompt with confirmation (or abort headless/background runs, failing closed if mount status cannot be verified), remote mutations verify `current_whoami()` under `mega_op_lock`, and Explorer mount launches resolve `%SystemRoot%\explorer.exe` explicitly. Enforced: `src/ui/dialogs.rs` `guard_session_switch`, `open_delete_account_dialog`; `src/ui/remote_ops.rs` `verify_active_session_matches`; `src/ui/mount_bar.rs` `explorer_exe_path`, `resolve_openable_mount_path`; `src/runner.rs` `run_headless`.
- sinks: Windows Credential Manager, `StateStore::update`, GPUI UI state and clipboard.

### S5 Encrypted Vault Backup & In-App Auto-Updater
- paths: `src/backup.rs`, `src/updater.rs`
- reached by: P1, P2, P3
- input: Export/import backup files, passphrases, GitHub Releases JSON, `SHA256SUMS.txt`, and portable release `.zip` archives.
- invariants:
  - I17 Encrypted `.megapulse` backups enforce minimum 12-char passphrases, derive keys via Argon2id (64 MiB, bounded KDF params on import) into `Zeroizing<[u8; 32]>`, encrypt with AES-256-GCM + AAD, zeroize `ExportedAccount` secrets on `Drop`, read imports through a single bounded `take(4 MiB + 1)` handle, validate accounts & job intervals (`1..=8760`h) upfront, reject embedded secrets in config-only backups, and roll back Credential Manager writes on any failure or concurrent duplicate race. Enforced: `src/backup.rs` `ExportedAccount`, `derive_key`, `export_encrypted_vault`, `export_config_only`, `read_envelope`, `import_backup_file`.
  - I18 Auto-updates use HTTPS-only `reqwest` with bounded streaming reads for metadata and `SHA256SUMS.txt`, require `SHA256SUMS.txt` match, validate ZIP entries against path traversal and size caps, verify Windows PE `MZ` header and re-verify staged binary SHA-256 right before swapping, verify install-dir writability, and execute a pure-ASCII static PowerShell script receiving all paths via UTF-16 environment variables (`-LiteralPath` `.old` rollback). Enforced: `src/updater.rs` `http_client`, `read_bounded_bytes`, `download_and_stage_update`, `extract_exe_from_zip`, `verify_pe_header`, `launch_swap_helper`.
- sinks: Atomic backup files, Windows Credential Manager, `%TEMP%\megapulse-update-*`, self-swap PowerShell helper.

## Global invariants
- G1 Secrets (passwords, TOTP secrets, backup passphrases, MEGA `sid` tokens) never appear in `state.json`, config-only exports, exported logs, CLI stdout/stderr, or UI error banners.
- G2 Automated heartbeats never delete any user file outside the strict `.mega-pulse-*.txt` (or legacy `.mega-keepalive-*.txt`) pattern inside the configured maintenance folder.
