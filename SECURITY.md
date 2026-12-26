# Security Policy

## Supported Versions

| Version | Supported |
| --- | --- |
| `1.x` | Yes |

## Security Architecture Highlights

- **Credentials**: Passwords and optional 2FA TOTP secrets are stored exclusively in **Windows Credential Manager** (service `mega-pulse`), wrapped in `Zeroizing<String>` in memory, and scrubbed from GPUI modal inputs on close.
- **Encrypted Backups**: `.megapulse` vault exports use **Argon2id (64 MiB, t=3, p=1)** + **AES-256-GCM** with random 16-byte salts and 12-byte nonces. Plaintext credentials never touch disk.
- **Transport & Subprocesses**: MEGAcmd (`MEGAclient.exe`), `System32\reg.exe`, and `System32\schtasks.exe` are invoked directly (`CREATE_NO_WINDOW`, zero shell interpolation). HTTPS transfers (`https on`) are enforced fail-closed.
- **Updates**: In-app updates require HTTPS (`api.github.com/repos/jsoul-dev/mega-pulse`), mandatory `SHA256SUMS.txt` verification, ZIP path-traversal validation, and PE `MZ` header verification before swapping.
- **Full Threat Model**: See [THREAT-MODEL.md](./THREAT-MODEL.md) for all principals, assets, surfaces, and security invariants.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.
Instead, use **GitHub Private Vulnerability Reporting** on `https://github.com/jsoul-dev/mega-pulse/security/advisories/new` with:

1. Affected file/component and version
2. Reproduction steps or proof-of-concept
3. Impact assessment and suggested remediation (if any)

We aim to acknowledge reports within 72 hours and ship a verified fix promptly.
