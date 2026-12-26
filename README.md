<div align="center">

<img src="assets/logo/megapulse-app-icon.svg" alt="MEGA Pulse Logo" width="96" height="96" />

# MEGA Pulse

**Native Rust + GPUI Windows desktop manager, keepalive heartbeat daemon, direct remote file browser, and WinFsp drive mounter for MEGA.nz accounts.**

[![CI](https://github.com/jsoul-dev/mega-pulse/actions/workflows/ci.yml/badge.svg)](https://github.com/jsoul-dev/mega-pulse/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/jsoul-dev/mega-pulse?color=CF2432)](https://github.com/jsoul-dev/mega-pulse/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-1E6BE6.svg)](./LICENSE)
[![Platform: Windows x64](https://img.shields.io/badge/Platform-Windows%20x64-0B0D11.svg)](https://github.com/jsoul-dev/mega-pulse/releases)

</div>

---

## Why MEGA Pulse?

Free MEGA.nz accounts are flagged for inactivity data deletion after ~90 days without login or file activity. **MEGA Pulse** keeps all of your MEGA accounts fresh automatically using MEGA's official **MEGAcmd** SDK — while giving you a fast, GPU-accelerated native Windows workspace to browse remote files, mount drives locally with **WinFsp**, transfer files, and migrate encrypted account vaults across PCs without Electron/WebView overhead or an always-running MEGAsync daemon.

## Features

- **Keepalive Heartbeat Engine**: Logs in via official `MEGAclient.exe` over fail-closed HTTPS, checks storage quota, uploads a ~64 B timestamp heartbeat into `/mega-pulse`, verifies it, permanently deletes it (`rm -f`, bypassing Rubbish Bin), and logs out cleanly — never touching user files.
- **Multi-Account Dashboard & Reordering**: Aggregate storage pool, Fresh / Due Soon / Overdue health pills, drag-free `↑` / `↓` persisted ordering, per-account enable switches, custom maintenance folders, warning thresholds, and best-account auto-selection.
- **Direct Remote File Browser & WinFsp Mounts**: Browse folders, search, create folders, upload/download with configurable collision strategies (`Auto-rename`, `Replace`, `Skip`), rename, permanently delete (with confirmation), create/revoke public links, and mount/unmount MEGA folders as local Windows drives via WinFsp (with active-mount session-switch warnings).
- **1-Click Windows Task Scheduler**: Built-in toggle (`Monthly` / `Weekly` / `Daily`) registering a hardened current-user XML task (battery-safe, catches up missed runs on wake, waits for network, detects moved `.exe` paths or paused tasks, and offers 1-click **Run Task Now**).
- **Encrypted Vault Export & Import**: Move accounts safely to another PC via passphrase-encrypted `.megapulse` backups (**Argon2id 64 MiB + AES-256-GCM**) or password-free config-only JSON with safe merge import and full Credential Manager rollback.
- **Seamless Zero-UAC Auto-Updates**: Checks GitHub Releases over HTTPS, verifies mandatory `SHA256SUMS.txt` + PE header + ZIP path safety, and performs a 1-click restart-to-update swap (works for both portable ZIP and per-user installer).
- **Native Windows Craft**: Zero background Command Prompt flash (`windows_subsystem = "windows"`), single-instance GUI guard with verified window-focus handoff (keeping headless `--run-all` CLI unblocked), and full **Windows Credential Manager** secret isolation.

---

## Prerequisites

1. Install MEGA's official **MEGAcmd** from [mega.io/cmd](https://mega.io/cmd). MEGA Pulse automatically detects `MEGAclient.exe` in `%LOCALAPPDATA%\MEGAcmd\` (or `PATH`, or via `MEGA_CLIENT_PATH`).
2. *(Optional, for local drive mounting)* Keep **WinFsp** enabled in the MEGAcmd installer (or install from [winfsp.dev](https://winfsp.dev)).

---

## Installation

Download the latest build from [**GitHub Releases**](https://github.com/jsoul-dev/mega-pulse/releases/latest):

| Distribution | File | Best For |
| --- | --- | --- |
| **Windows Installer (Per-User, No UAC)** | `mega-pulse-vX.Y.Z-windows-x64-setup.exe` | Start Menu shortcut, Installed Apps uninstaller, seamless 1-click in-app auto-updates in `%LOCALAPPDATA%\Programs\MEGA Pulse` |
| **Portable ZIP** | `mega-pulse-vX.Y.Z-windows-x64-portable.zip` | Unzip anywhere writable and run `mega-pulse.exe` directly — supports 1-click in-app auto-updates too |

Verify downloads anytime with `SHA256SUMS.txt`:

```powershell
Get-FileHash .\mega-pulse-v1.0.0-windows-x64-portable.zip -Algorithm SHA256
```

### Upgrading from legacy `mega-keepalive`

MEGA Pulse automatically migrates `%APPDATA%\mega-keepalive\state.json` → `%APPDATA%\mega-pulse\state.json` and transparently migrates saved Windows Credential Manager entries (`mega-keepalive` → `mega-pulse`) on first launch. Your existing accounts keep working without re-entering passwords.

---

## Headless CLI Usage

MEGA Pulse includes a headless CLI mode used by Windows Task Scheduler (stdout/stderr attach automatically to your parent terminal when CLI flags are passed):

```powershell
# Refresh all enabled accounts sequentially (2s inter-account delay)
mega-pulse.exe --run-all

# Refresh only enabled accounts that are due (>= warning threshold or never refreshed)
mega-pulse.exe --run-all --only-due

# Use an isolated state file
mega-pulse.exe --run-all --state-path "C:\path\to\state.json"
```

Exit codes:
- `0` — all targeted accounts succeeded (or nothing was due)
- `1` — one or more accounts failed, were skipped for interactive 2FA, or an active WinFsp mount prevented safe logout
- `2` — no accounts configured yet

---

## Security Architecture

- **Zero plaintext secrets on disk**: Passwords and optional 2FA TOTP secrets are stored strictly in **Windows Credential Manager** (`mega-pulse`), wrapped in `Zeroizing<String>` in memory, and scrubbed from modal inputs on close.
- **Encrypted backups**: `.megapulse` vault files use **Argon2id (64 MiB, t=3, p=1)** + **AES-256-GCM** with random salts and nonces.
- **Hardened subprocesses**: Direct invocation (`CREATE_NO_WINDOW`, zero shell interpolation) of `MEGAclient.exe`, `%SystemRoot%\System32\reg.exe`, and `%SystemRoot%\System32\schtasks.exe`, with fail-closed HTTPS (`https on`) and strict path-traversal / flag-injection validation.
- **Verified updates**: Mandatory `SHA256SUMS.txt` verification + ZIP traversal defense + Windows PE `MZ` check before self-swapping.

See [THREAT-MODEL.md](./THREAT-MODEL.md) and [SECURITY.md](./SECURITY.md) for the complete security boundary documentation.

---

## Building from Source (Windows)

```powershell
git clone https://github.com/jsoul-dev/mega-pulse.git
cd mega-pulse
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```

Output binary: `target\release\mega-pulse.exe` (with `assets/app.ico` embedded via `build.rs`).

---

## License

Licensed under the [MIT License](./LICENSE). MEGA Pulse is an independent open-source project and is not affiliated with or endorsed by MEGA Limited.
