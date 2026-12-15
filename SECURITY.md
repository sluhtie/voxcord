# Security Policy

Because Voxcord runs alongside or inside Discord Phoenix, protecting user accounts, auth tokens, plugin sandboxes, and offset integrity is a top priority.

See [docs/specs/security-and-testing.md](docs/specs/security-and-testing.md) for our complete threat model and security controls.

---

## Reporting a Vulnerability

Please **do not** report security vulnerabilities through public GitHub issues — especially if they involve:

- **Token or credential leakage** (through plugins, logs, diagnostic bundles, or IPC)
- **Sandbox escapes** in `voxcord-js` (QuickJS) or capability bypasses
- **Ed25519 signature bypasses** or RCE vectors via `offsets.json`
- **Local privilege escalation or IPC hijacking**

Instead, report vulnerabilities privately via **GitHub Private Vulnerability Reporting** (Security Advisories) in this repository.

---

## Sharing Diagnostic Logs

When filing regular bug reports, never attach raw network captures, tokens, or unredacted configuration files. Starting in Phase 1, always use the built-in redacted diagnostic export (`diagnostics.exportBundle`).
