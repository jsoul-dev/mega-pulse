# Contributing to MEGA Pulse

Thank you for helping improve **MEGA Pulse**!

## Development Prerequisites (Windows)

- **Rust stable** (2021 edition, `x86_64-pc-windows-msvc` — tested on `rustc 1.98+`)
- **Windows 10/11 SDK** (`rc.exe` for embedding `assets/app.ico` via `build.rs`)
- **Official MEGAcmd** from [mega.io/cmd](https://mega.io/cmd) *(with WinFsp enabled if testing local drive mounts)*

## Local Verification Gate

Before opening a pull request, run:

```powershell
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```

## Security & Code Rules

- **Never** log, print, or persist passwords, TOTP secrets, or MEGA `sid` tokens to `state.json`, stdout/stderr, or exported logs.
- **Never** bypass MEGAcmd's official authentication or add CAPTCHA/proof-of-work solvers.
- Read [THREAT-MODEL.md](./THREAT-MODEL.md) and [DESIGN.md](./DESIGN.md) before making security-sensitive or UI changes.
- Follow [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `refactor:`, `docs:`, `test:`, `chore:`).
