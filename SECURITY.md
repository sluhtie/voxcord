# Security Policy

Because Voxcord runs alongside Discord Phoenix, installs a per-user certificate authority, and loads native code into Discord, protecting user accounts, auth tokens, plugin sandboxes, and the local system is a top priority.

See [docs/specs/security-and-testing.md](docs/specs/security-and-testing.md) for our complete threat model and security controls.

---

## Reporting a Vulnerability

Please **do not** report security vulnerabilities through public GitHub issues — especially if they involve:

- **Token or credential leakage** (through plugins, logs, IPC, or the settings panel)
- **Sandbox escapes** in `voxcord-js` (QuickJS) or capability bypasses
- **Local CA misuse** (e.g. ways to extract or abuse the per-machine CA key, or trust being installed beyond the current user)
- **Native integration flaws** (the macOS settings dylib, the Windows `voxcord_win_native.dll`, or scanner logic that could patch the wrong code)
- **Local privilege escalation or IPC / panel-server hijacking**

Instead, report vulnerabilities privately via **GitHub Private Vulnerability Reporting** (Security Advisories) in this repository.

---

## Sharing Diagnostic Information

When filing regular bug reports, never attach raw network captures, tokens, unredacted configuration files, or anything from `certs/` (especially `ca.key`) in Voxcord's data folder. Attach the output of `voxcord doctor` and only the relevant log lines, with any tokens removed.
