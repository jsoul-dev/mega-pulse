# Changelog

All notable changes to **MEGA Pulse** are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.0.8] - 2026-12-29

### Fixed
- **Automatic Update Status Pill**: Automatic startup and periodic background update checks now transition the Settings badge to **`Up to date`** once verified (without popping a toast on every launch or overriding an in-flight download / staged update).

## [1.0.7] - 2026-12-29

### Fixed
- **Exit Hang & Reopen Reliability**: Decoupled `tokio::runtime::Runtime` ownership from `MegaManagerApp` (passing only a `tokio::runtime::Handle` into the GPUI app) so dropping the window inside Win32 `WM_DESTROY` never blocks the UI thread indefinitely on parked background/DNS/update threads. Added explicit `cx.on_window_closed` quit handling, dropped `SingleInstanceGuard` before a bounded `400ms` runtime shutdown, and ensured `cx.open_window` failures exit cleanly instead of leaving a hidden zombie process.
- **System Tray Re-Entrancy Safety**: Switched the Win32 tray host's `GWLP_USERDATA` from `Box` to per-frame strong `Rc<TrayWindowState>` clones and guarded post-menu command dispatch on `force_quit`, preventing re-entrant `WM_NCDESTROY` use-after-free if shutdown occurs while the tray context menu is open.

## [1.0.6] - 2026-12-29

### Added
- **Silent Install-on-Exit for Auto-Updates**: When a SHA-256-verified update has already been staged in the background, exiting MEGA Pulse normally (via window close when Close-to-Tray is off, or **Quit MEGA Pulse** from the system tray) now applies the update automatically in the background without reopening — so the very next time you launch MEGA Pulse, you're already on the new version. Clicking **Restart & Install** continues to swap and relaunch immediately.
- **Startup Update Staging Cleanup**: Automatically removes stale `%TEMP%\megapulse-update-*` staging folders left behind by interrupted sessions while respecting exclusive `.lock` handles of concurrent instances and skipping Windows symlinks/NTFS junctions.

## [1.0.5] - 2026-12-27

### Security & Hardening
- **Fail-Closed Active-Session Reuse**: Replaced boolean session-reuse flags with explicit `SessionMode` (`ReuseActiveOnly` / `ReuseActiveOrLogin` / `FreshLogin`) so single-account quota checks, refreshes, and jobs reusing an active session never silently fall back to `logout` on a `whoami` mismatch and always enforce fail-closed HTTPS (`enforce_https`).
- **Active Mount & Explorer Safety**: Removing an account with active WinFsp mounts now warns explicitly (`Unmount & Remove Account`) and verifies the active session matches before logging out; WinFsp **Open** resolves `%SystemRoot%\explorer.exe` explicitly (supporting both drive letters and local mount folders); headless and background scheduler runs fail closed when mount status cannot be verified.
- **Updater & Persistence Races**: Surfaced `state.json` persistence errors during single-account active refreshes, paused startup update checks in fail-closed load mode, disabled **Check for Updates** while an update is already staged (`ReadyToRestart`), blocked concurrent downloads, and kept background auto-download errors silent.

### Fixed & Polished
- **Bottom-Right Toast Stack**: Added `.occlude()` to every toast card (fixing click-through onto buttons and modal scrims), distinct semantic severity icons, `24×24px` dismiss buttons with tooltip, sticky error toasts, hover-pause on timed toasts, `200ms` cubic ease-out fade-in, and a 3-toast height cap.
- **Clickable Switches & Update Toggles**: Restored full-row click targets on all `Switch` rows, disabled and dimmed **Auto-Update** when **Check for Updates Automatically** is off, normalized Settings titles to Title Case, and disabled the WinFsp `Read-only` switch when unconnected or already mounted.
- **WinFsp & File Browser Edge Cases**: Keyed `Folder Mounted` strictly on `is_connected && remote_path`, disambiguated colliding mount names (`_2`, `_3`), handled spaced local mount paths and header dividers in `fuse-show`, reset directory state when clicking the sidebar active session for a different account, and guarded `Load Files` / `Connect` / account chips during active refreshes.

### Refactored
- Extracted WinFsp mount controls & path validation into `src/ui/mount_bar.rs` and remote Cloud Drive / transfer actions into `src/ui/remote_ops.rs`.

## [1.0.4] - 2026-12-27

### Added
- **Serein-Style Update Preferences**: Added persisted **Check for updates automatically** (startup + 6-hour periodic checks) and **Auto-update** (background download & SHA-256 staging ready for 1-click restart) toggles in `Settings → Software Updates`.
- **Bottom-Right Toast Stack**: Replaced top-right stock notifications with a custom bottom-right auto-dismissing toast stack that never obscures top header buttons.
- **WinFsp Drive Open Button**: Active mounted WinFsp drives in `Files & Mount` now display their assigned Windows drive letter (e.g. `Z:`) and include a 1-click **Open** button for File Explorer.

### Fixed
- **WinFsp Mount Parsing & UX**: Fixed `fuse-show` parsing so MEGAcmd cache/help footer lines never appear as phantom `Local`/`Use` mounts, stripped noisy Disclaimer walls and ASCII storage-warning boxes from mount/error toasts, simplified default mount names from `mega_Main` to `Main`, and disabled `Mount Current Folder` as `Folder Mounted` when already mounted.
- **Active MEGAcmd Session Preservation**: Checking quota, running a single-account `Refresh Now`, or running a scheduled job on the currently logged-in account now reuses the live session directly without logging out or unmounting WinFsp drives; failed account switches and deleting the active account now cleanly sync/logout MEGAcmd.
- **Files & Mount Auto-Load**: Opening `Files & Mount` (or clicking the sidebar `MEGAcmd Active Session` card) automatically loads the already-logged-in account's directory instead of showing an empty folder until manual reload.
- **UI & Updater Polish**: Fixed `Switch::label` text overlap in Export Accounts, Edit Account, and Files Read-only toggles; renamed the sidebar footer to **MEGAcmd Active Session**; restricted updater `Start-Process` relaunch strictly to `.exe` targets.

## [1.0.3] - 2026-12-27

### Fixed
- **In-App Auto-Updater Swap Reliability**: Fixed a Windows `CreateProcessW` flag conflict (`CREATE_NO_WINDOW | DETACHED_PROCESS`) that caused `powershell.exe` to exit silently without swapping `mega-pulse.exe`, replaced PowerShell 5.1-incompatible `Split-Path -LiteralPath` with `[System.IO.Path]::GetDirectoryName`, added a Serein-style pre-quit `helper-ready` / `commit` handshake (so MEGA Pulse never quits blindly if the helper fails and restarts sub-second once ready), and synced `DisplayVersion` in Windows Installed Apps on self-update.

## [1.0.2] - 2026-12-27

### Changed
- **Brand Naming (`MEGA Pulse`)**: Standardized all user-facing display strings across the window title, sidebar, tray tooltip/menu, dialogs, settings, CLI help, NSIS installer, and documentation to **MEGA Pulse**.
- **Default Maintenance Folder & Heartbeat**: Switched default remote maintenance folder and heartbeat prefix from `mega-keepalive` / `.mega-keepalive-` to **`mega-pulse`** / **`.mega-pulse-`**, with automatic one-time migration of existing default folders and backward-compatible cleanup of any leftover `.mega-keepalive-*.txt` orphans.

## [1.0.1] - 2026-12-27

### Added
- **Close to System Tray** (`Settings → System & Startup`): Spawns a native Windows system tray icon (with embedded Pulse Cloud icon, left-click restore, and right-click Open / Refresh / Quit menu) when enabled, hides to tray on window close while keeping the tray icon visible on reopen, and removes the tray icon immediately when disabled.
- **Single-Instance Tray Restore**: Launching `mega-pulse.exe` while hidden in the tray now restores and focuses the running window.

### Fixed & Hardened
- **Dashboard & Sidebar Layout**: Equalized heights on the `Combined MEGA Storage` and `Inactivity Health` cards (`flex().flex_row()` + `justify_between()`), added narrow-window header wrapping, and fixed the sidebar `MEGAcmd Session` footer collapsing to `...` (now displays both account label and email with tooltip).
- **Tray, Updater & Backup Hardening**:
  - Eliminated re-entrant `&mut` aliasing risk and exit ghost-icon races in the Win32 tray host (`Cell` interior mutability, `WM_NCDESTROY` reclamation, synchronous `NIM_DELETE` on exit).
  - Replaced interpolated updater PowerShell strings with a pure-ASCII static script reading UTF-16 environment variables (`-LiteralPath` `.old` rollback, bounded HTTP reads, pre-swap SHA-256 re-verification, and throttled download progress).
  - Hardened encrypted/config-only backup imports (zeroized `ExportedAccount` on `Drop`, bounded single-handle reads, upfront job interval validation, concurrent duplicate keyring rollback, inline wrong-passphrase retry, and `backup_busy` indicator).
  - Fixed Windows Release workflow to install NSIS (`makensis`) automatically on `windows-2025` runners and hardened release tag validation via `env:` blocks.

## [1.0.0] - 2026-12-27

### Added
- **Native Rust + GPUI Desktop Workspace**: Apple-inspired layered dark UI with auto-hiding overlay scrollbars, WCAG AA contrast, zero console popup on launch (`windows_subsystem = "windows"`), and the custom **Pulse Cloud** icon embedded in Explorer, Taskbar, Titlebar, and Sidebar.
- **Multi-Account Keepalive Engine**: Powered by MEGA's official **MEGAcmd** (`MEGAclient.exe`) with fail-closed HTTPS enforcement, strict `.mega-keepalive-*.txt` cleanup boundaries, permanent delete (`rm -f`), Windows Credential Manager storage, and automatic TOTP or interactive 2FA prompts.
- **Direct Remote File Browser & WinFsp Drive Mounts**: Browse, search, create folders, upload/download with configurable collision strategies (`Auto-rename`, `Replace`, `Skip`), rename, permanently delete, create/revoke public links, and mount/unmount local drives via WinFsp with active-mount session-switch warnings.
- **1-Click Windows Task Scheduler Integration**: Hardened XML-based registration (`StartWhenAvailable`, battery-safe, network-aware, locale-independent XML/CSV queries, moved-path and externally-disabled task detection, and 1-click Repair / Run Task Now).
- **Encrypted Vault Backup & Migration**: Passphrase-protected `.megapulse` backups encrypted with **Argon2id (64 MiB) + AES-256-GCM**, optional password-free config-only JSON export, and safe merge import with full Credential Manager rollback.
- **Seamless Zero-UAC Auto-Updater**: Checks GitHub Releases over HTTPS, verifies mandatory `SHA256SUMS.txt` + PE binary header + ZIP path-traversal safety, and performs a 1-click restart-to-update self-swap with automatic `.old` rollback.
- **Single-Instance GUI Guard**: Per-user Windows named mutex with verified `EnumWindows` PID-image focus handoff while keeping headless `--run-all` CLI runs unblocked.
- **Distribution**: Portable Windows x64 `.zip`, per-user NSIS Windows installer (`setup.exe`), and `SHA256SUMS.txt` published via GitHub Actions.
- **Lossless Auto-Migration**: Automatically migrates legacy `%APPDATA%\mega-keepalive\state.json` and Windows Credential Manager secrets on first launch.

[1.0.8]: https://github.com/jsoul-dev/mega-pulse/compare/v1.0.7...v1.0.8
[1.0.7]: https://github.com/jsoul-dev/mega-pulse/compare/v1.0.6...v1.0.7
[1.0.6]: https://github.com/jsoul-dev/mega-pulse/compare/v1.0.5...v1.0.6
[1.0.5]: https://github.com/jsoul-dev/mega-pulse/compare/v1.0.4...v1.0.5
[1.0.4]: https://github.com/jsoul-dev/mega-pulse/compare/v1.0.3...v1.0.4
[1.0.3]: https://github.com/jsoul-dev/mega-pulse/compare/v1.0.2...v1.0.3
[1.0.2]: https://github.com/jsoul-dev/mega-pulse/compare/v1.0.1...v1.0.2
[1.0.1]: https://github.com/jsoul-dev/mega-pulse/compare/v1.0.0...v1.0.1
[1.0.0]: https://github.com/jsoul-dev/mega-pulse/releases/tag/v1.0.0
