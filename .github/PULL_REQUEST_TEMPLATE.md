## Summary
- What changed and why?

## Verification
- [ ] `cargo test` passes
- [ ] `cargo clippy --all-targets -- -D warnings` passes with 0 warnings
- [ ] Checked `THREAT-MODEL.md` / `DESIGN.md` if security boundaries or UI changed
- [ ] Confirmed zero passwords, TOTP secrets, or `sid` tokens are logged or persisted in plaintext
