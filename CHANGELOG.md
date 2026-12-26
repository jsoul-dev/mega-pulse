# Changelog

All notable changes to **MegaPulse** are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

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
