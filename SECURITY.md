# Security policy

What Is This? is pre-1.0 software and has no public release or tag yet. The
current development line is the pre-release `0.1.x` line; security fixes target
the latest build of that line only.

## Supported versions

| Version                                | Supported          |
| -------------------------------------- | ------------------ |
| `0.1.x` (current pre-release line)     | :white_check_mark: |
| any other build                        | :x:                |

There is no tagged public release yet, so the supported version is the current
`0.1.x` pre-release build from the default branch. Please reproduce a report
against that build before sending it.

## Reporting a vulnerability

Do not open a public issue, discussion or pull request that contains
vulnerability details, reproduction steps, secrets or personal data.

Report privately through GitHub Security Advisories:

1. Open the repository on GitHub.
2. Go to **Security** -> **Advisories** -> **Report a vulnerability**.
3. Describe the problem and submit the draft advisory.

Private vulnerability reporting is the only reporting channel and must be
enabled in the repository's security settings before the repository is made
public, so external reporters can use the advisory form. There is no personal
email address for security reports.

A useful report contains:

- the affected version, commit and platform (Windows version and architecture);
- the component (CLI, MCP server, desktop GUI, Windows Explorer menu, updater);
- configuration needed to reproduce it (redacted);
- step-by-step reproduction and the observed result;
- impact: what an attacker gains (secret disclosure, file access, code
  execution, denial of service, update bypass);
- a proof of concept if one exists.

### Secrets in reports

Never include API keys, tokens, keychain contents, `.env` contents, full
configuration files or personal data in issues, discussions, logs, screenshots
or advisories. Replace them with placeholders such as `sk-REDACTED`.

The application is expected to redact keys in errors, logs and MCP output. If a
real key or token appears in any output, treat that as a vulnerability and
report it privately rather than pasting it into a public thread.

## Scope

In scope:

- the `what-is-this` CLI and the `what-is-this-mcp` MCP server;
- the desktop GUI (Tauri application, webview capabilities and CSP);
- the Windows Explorer context menu (`wit-menu` COM component and its cache);
- the shared crates: configuration, project overlay, provider transport,
  context assembly, request files, secrets/keychain handling;
- the updater and release verification (signed manifest, SHA-256 checks,
  staging/apply/rollback);
- CI and release supply-chain controls in this repository.

Examples of in-scope issues: a repository file redirecting a provider request
or its key, secrets reaching logs/output, authentication headers following a
redirect, reading files outside the selected paths, disabling secret-file
skipping, path traversal in request or menu files, a webview capability escape,
and acceptance of an unsigned or tampered update.

Out of scope:

- vulnerabilities in third-party model providers or their services;
- issues that require administrator/root rights, physical access or a
  compromised operating system;
- model output and prompt-injection content as such: file contents and model
  responses are treated as untrusted input, and preventing injection is not
  claimed. Reports that the product mishandles untrusted content (for example,
  secret exfiltration or a path escape) are in scope;
- unsupported versions;
- known dependency advisories without a concrete exploit path in this product
  (Dependabot and `cargo deny` track those).

## Response expectations

- We acknowledge a private report within 3 business days.
- We triage severity and confirm scope within 7 business days.
- We aim to ship a fix or mitigation as soon as practical, prioritizing high
  and critical issues; pre-1.0 releases may require a coordinated upgrade.
- We keep you informed while the fix is developed and will coordinate public
  disclosure with you. Please do not disclose the issue publicly until a fixed
  release or an agreed disclosure date is available.
- We publish a GitHub security advisory for confirmed issues and credit the
  reporter unless anonymity is requested.
