# v0.1.3 candidate ? release acceptance

Status: unpublished source candidate. Existing tag v0.1.2 is not moved.
No Authenticode signature or release publication is implied by this document.

## Changes since v0.1.2

- Desktop MCP client with explicit enablement, managed pinned npm presets, bounded legacy and stateless HTTP transports, manual tool calls and model-native tool approval/result review.
- Restricted public-client OAuth with PKCE, explicit origin/issuer approval, bound local keychain credentials, refresh and local logout.
- Managed offline multilingual Whisper Small CPU INT8 on Windows x64, using a hash-locked isolated Python environment and a pinned, verified model; external loopback Voice API remains supported.
- Local read-aloud, cancellation, stale-result protection and draft-only transcript insertion.
- Separate Cargo and NSIS staging; no executable placeholders can overwrite built tools.
- Real six-file release payload update/rollback test; clean-runner installer acceptance; embedded manifest trust-root gate before publication.

## Evidence

The preceding commit 36b0bae passed GitHub Windows and Ubuntu CI, including
Rust, frontend and dependency checks. Earlier development acceptance
confirmed real SDK v1.32.2 legacy and v2.4.0 stateless JSON/SSE,
a real managed Whisper WebView2 synthetic WebM/Opus flow, and six-file
0.1.1-to-development-0.1.2 update/rollback. These are historical evidence;
they do not establish that the version-bumped candidate has passed CI.

Release CI must build from the exact candidate commit, verify clean-runner
installation/removal, sign the manifest with the configured release key
and verify it against the embedded trust root before publication.

The manual NSIS installer is a separate release attachment with SHA-256
in checksums.txt. It is not an updater archive and is deliberately not
introduced as a new manifest kind, because older clients reject unknown
kinds. The installer is not Authenticode-signed; the signed updater
manifest authenticates the CLI/GUI zip assets, not the separate EXE.

## Remaining acceptance limits

- A genuine external OAuth resource/issuer pair and preregistered public client ID are required to verify browser login against a real provider. Synthetic protocol and keychain coverage is not that test.
- Physical microphone, real microphone permission flow and audible local TTS need interactive user acceptance. Synthetic audio verifies the processing path, not acoustic quality.
- Managed voice needs trusted uv on PATH, Windows x64 and CPU inference; no GPU backend or automatic uv install.
- OAuth is an explicit restricted subset; dynamic registration, CIMD, remote revocation, IPv6 and non-443 endpoints are not implemented.
- Native Anthropic/Gemini live tool-call endpoints, Brave API and a running SearXNG instance have not been exercised.
- No new tag, signing-key change, publication, or installation on the user's working host is authorized by this acceptance document.

The first hosted installer smoke (36b0bae) passed the layout, x64 PE and Explorer registration checks, but failed the installed GUI digest check. Tauri bundle-type patching is disabled for the single NSIS distribution because the app uses its own signed ZIP updater. The exact six-file digest check is retained; clean install and removal must pass on a subsequent runner.
