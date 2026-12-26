# Product

<!-- impeccable:product-schema 1 -->

## Platform

adaptive

## Stack

Rust (2021 edition, `x86_64-pc-windows-msvc`) + **GPUI** (`gpui 0.2.2`, `gpui-component 0.5.1`) native GPU-accelerated desktop GUI + native file dialogs (`rfd`) + official **MEGAcmd** (`MEGAclient.exe`) subprocess driver + **WinFsp** local FUSE mounts + Windows Credential Manager (`keyring`) + Argon2id/AES-256-GCM encrypted vault backup + Serein-style SHA-256-verified self-updater + per-user NSIS Windows installer + `clap` headless CLI.

## Users

Windows users managing one or more free MEGA.nz accounts who want one fast, lightweight native app to prevent MEGA's ~90-day inactivity deletion policy, browse/manage files and mount drives via WinFsp, migrate accounts securely across PCs, and stay up to date automatically without MEGAsync or Electron bloat.

## Product Purpose

**MEGA Pulse** (`mega-pulse`) combines reliable multi-account keepalive automation with direct cloud file management, encrypted account migration, and seamless updates in a single standalone Windows executable.

## Brand Commitments

- **Name**: **MEGA Pulse** (repo & binary: `mega-pulse` / `mega-pulse.exe`).
- **Mark**: **Pulse Cloud** (`assets/logo/megapulse-symbol-color.svg`, `assets/logo/megapulse-app-icon.svg`, `assets/app.ico`) — a geometric cloud monolith sliced cleanly across its equator by a negative-space heartbeat wave.
- **Voice**: Direct, calm, operational — errors state what happened and how to recover.
- **Identity constraint**: Apple-inspired dark layered charcoal/vibrancy palette (`#0B0D11` canvas, `#161A23` / `#1C212C` elevated cards, crisp `1px` `#252B38` borders, WCAG AA `#8492A8` muted ink), MEGA crimson (`#CF2432`) reserved for the brand mark and destructive confirmations, Apple system blue (`#1E6BE6`) primary actions, emerald/amber/red status pills paired with explicit text labels, and auto-hiding overlay scrollbars with generous `38px` right gutter padding.
