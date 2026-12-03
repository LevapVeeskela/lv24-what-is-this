# MCP OAuth capability audit

Read-only inventory of what this repository already provides for a future MCP
**authorization code + PKCE** flow, what is missing, and which security tests
should accompany the change.

- This is **not** a specification. External OAuth/MCP requirements are owned by
  the parent/spec author and are deliberately not asserted here.
- Scope: credential storage, browser/navigation surface, config and command
  surface, MCP HTTP client, MCP registry/UI. No user config, keychain content or
  secret value was read.
- Audited baseline: 2cc8928 (before header routing).

## Snapshot

| Capability | State | Where |
|---|---|---|
| OS keychain read/write/delete | Present, mockable | `crates/wit-core/src/secrets.rs` |
| Secret redaction in `Debug`/DTOs | Present | `secrets.rs`, `apps/desktop/src-tauri/src/commands/mod.rs` |
| Key-presence-only reporting (`has_key`) | Present | `commands/*`, `crates/wit-core/src/menu.rs` |
| Structured token record (access/refresh, expiry, scope, issuer) | **Absent** | — |
| Token rotation/refresh/revocation | **Absent** | — |
| External browser opener | **Absent** | no `opener`/`shell` plugin, no `window.open` |
| Loopback OAuth callback listener | **Absent in production** (test fixtures only) | `crates/wit-core/src/mcp_http.rs` tests |
| Custom URL scheme / deep link | **Absent** | `tauri-plugin-single-instance` only |
| OAuth discovery (`WWW-Authenticate`, metadata fetch) | **Absent** | `mcp_http.rs` |
| Static bearer injection for MCP HTTP | Present | `crates/wit-core/src/mcp_http.rs` |
| Static key injection for model providers | Present | `crates/wit-core/src/providers/http.rs` |
| Per-request token provider / 401 refresh | **Absent** | transport is per operation |
| Config fields for OAuth client/token | **Absent** | `deny_unknown_fields` schemas |
| MCP auth UI state | **Absent** (copy says OAuth unsupported) | `apps/desktop/src/i18n/locales/*.json` |
| Test seams (`WIT_KEYRING_DISABLED`, `wiremock`, opt-in live tests) | Present | workspace |

## 1. Credential storage

`crates/wit-core/src/secrets.rs`

- `SecretString` wraps a string, exposes it only through `expose()`, and has a
  redacted `Debug`.
- `SecretStore` trait: `get(account) -> Option<SecretString>`, `set`,
  `delete`. Implementations: `KeyringStore` (OS keychain, service
  `by.lv24.what-is-this`, account = provider id) and `MemoryStore` (tests).
- `KeyringStore` treats a missing entry as `Ok(None)` and `delete` of a missing
  entry as success. Other keyring failures become a `WitError::Secret`.
- `resolve_api_key` resolves the configured `ApiKeySource`; keyring sources
  never fall back to env, env sources never touch the keychain.
- Only one flat secret string per account is modelled. There is no expiry,
  scope, issuer, audience, token type or refresh-token field, and no typed OAuth token document or lifecycle API. The string store
  can carry serialized data, subject to its platform limits.
- `WIT_KEYRING_DISABLED` is the shared test/CI seam; every consumer must keep
  honouring it.

Provider key writes (`apps/desktop/src-tauri/src/commands/providers.rs`):

- `save_provider` validates and persists the config first, then writes/deletes
  the keychain entry only for an explicit `secret` input (`""` deletes).
- `remove_provider` intentionally leaves the keychain entry behind.
- A refused save never writes key material.

CLI writes (`crates/wit-cli/src/commands/{setup,common,doctor}.rs`): `setup`
stores keys via the same `KeyringStore`; `doctor` probes keychain availability
with a sentinel account; `providers list` reports the key *source* only.

## 2. Desktop browser, navigation and deep links

- `apps/desktop/src-tauri/Cargo.toml` has no `tauri-plugin-opener`,
  `tauri-plugin-shell` or `tauri-plugin-deep-link`. Frontend dependencies
  (`apps/desktop/package.json`) likewise contain no opener wrapper.
- `apps/desktop/src-tauri/src/lib.rs` installs a navigation guard
  (`allowed_navigation`) that permits only the bundled app origins and the
  exact Vite dev origin. Any external URL is refused, so there is currently no
  way for the app to open an authorization page in the system browser.
- `apps/desktop/src-tauri/capabilities/default.json` grants exactly one
  capability (`core:event:default`). No command exposes an "open URL" action.
- CSP (`tauri.conf.json`) limits `connect-src` to IPC and `img-src` to self/data;
  the webview cannot fetch an authorization server directly.
- Single-instance handling forwards `--request-file <path>` launch requests
  only (`request.rs`, `handle_request_file`). No URL-scheme registration exists,
  so a `myapp://callback` style return path is not available today.
- There is no production loopback HTTP listener in any crate; `TcpListener`
  appears only in tests (`crates/wit-mcp/tests/*`, `crates/wit-core/src/mcp_http.rs`
  tests, `crates/wit-mcp/src/tools.rs` tests).

Implication: a browser redirect return path must be designed from scratch and
chosen deliberately (system browser + ephemeral loopback listener, custom
scheme, or another mechanism), including its command/permission surface.

## 3. Config and command surface

Provider config (`crates/wit-core/src/config/model.rs`, `validate.rs`):

- `ProviderConfig.api_key` is an `ApiKeySource` enum serialized exactly as
  `none | keyring | env:NAME`. A raw key in config is rejected; error text never
  echoes the value.
- `RESERVED_HEADERS` blocks user `headers` named `authorization`, `x-api-key`,
  `x-goog-api-key`, `host`, `content-length`, `anthropic-version`.
- `Config` and all nested tables use `deny_unknown_fields`; root `version` must
  be `1`. Adding OAuth fields is therefore an explicit schema change, not an
  opaque extra key.
- Desktop commands are registered in `lib.rs`
  (`get_state`, `save_settings`, provider CRUD/`test`/`list_models`/`discover`,
  MCP get/save/install/restore/probe/call, chat/agent/voice/update).
- MCP registry commands use optimistic concurrency: `mcp_save`,
  `mcp_install`, `mcp_restore_defaults` require an `expected` registry and
  refuse when `mcp.json` changed on disk (`commands/mcp.rs`).

MCP registry (`crates/wit-core/src/mcp_host.rs`):

- `mcp.json` lives next to `config.toml` (`Registry::path`), capped at 128 KiB,
  32 servers, version `1`, `deny_unknown_fields`.
- `Server` = `enabled`, optional `http`, `command`, `args`, `env`, `cwd`.
  HTTP and stdio fields cannot be mixed. `env` holds **names only**.
- `HttpConfig` = `url`, `protocol` (`legacy` default / `stateless_2026`),
  optional `bearer_env`. There is no token, client-id, scope, issuer or
  callback field.
- Writes are atomic (temp file + rename) and rejects unsafe paths.

## 4. MCP HTTP transport

`crates/wit-core/src/mcp_http.rs`, driven by `mcp_host.rs` (`Peer::start`,
`list_tools`, `call_tool`):

- Entry points: `mcp_probe` (discovery) and `mcp_call` (explicit user action);
  the desktop never contacts a server just by opening the manager.
- `HttpPeer::new` validates the endpoint and resolves `bearer_env` **once per
  operation**. The token becomes a `HeaderValue` with `set_sensitive(true)`.
- Client hardening already in place: `no_proxy()`, redirect policy `none`,
  5 s connect timeout, 20 s total request timeout, 1 MiB frame cap, bounded
  SSE/JSON handling, session-ID shape checks, no automatic retry, no GET SSE,
  no downgrade between protocol modes.
- Non-2xx responses fail immediately with `HTTP MCP status <code>`; the
  `WWW-Authenticate` header is not inspected and there is no challenge →
  authorization branch.
- `Authorization` is a single static value for the lifetime of one
  `HttpPeer`; there is no per-request token source, no 401 retry, no refresh,
  and no credential-scoped error classification.
- Module documentation and `docs/mcp-host.md`/`README*` explicitly list OAuth as
  unsupported; UI copy (`mcp.httpNotice`, `mcp.protocolModernNotice`) repeats
  that in en/ru/zh-CN.

## 5. Gaps for authorization code + PKCE

Ordered by the layer that must change first; none of these is a spec claim.

1. **Return path**: no browser opener, no external navigation, no deep-link
   scheme, no production loopback listener. A deliberate redirect mechanism and
   its Tauri permission/command surface are missing.
2. **OAuth state/correlation store**: no one-time state/verifier storage, no
   expiry, no single-use enforcement, no binding to the exact server id and
   endpoint.
3. **PKCE primitives**: no OAuth module; workspace already has `sha2`,
   `base64`, `rand_core` (OS RNG), but no verifier generation, S256 helper or
   test vectors.
4. **Discovery/challenge handling**: no parsing of `WWW-Authenticate`, no
   protected-resource/authorization-server metadata fetch, no validation of
   issuer/scope before starting a flow.
5. **Token model**: `ApiKeySource` and `SecretStore` only support one flat
   string per provider id. Access token, refresh token, expiry, scopes, issuer
   and endpoint binding need a versioned, backward-compatible representation.
6. **Token-key namespacing**: keychain accounts are provider ids; MCP servers
   are registry ids. There is no scheme to prevent token A from being used for
   server B, or a stale token after `mcp.json` re-points the URL.
7. **Refresh-on-401**: transport has no retry by design. A refresh path must
   decide whether re-issuing the same tool call is allowed, must not replay
   side-effecting calls implicitly, and must be single-flight across concurrent
   probes/calls.
8. **Token lifecycle commands/UI**: no login/logout/status/revoke surface, no
   expiry display, no way to clear a token except overwriting/deleting a
   provider secret. `remove_provider` already leaves keychain data behind.
9. **Transport policy reuse**: OAuth endpoints will need their own HTTP policy
   (redirects, timeouts, proxy, size caps). Today's MCP client refuses redirects
   and uses a fixed 20 s total timeout, which may not fit interactive endpoints;
   this must be chosen consciously, not inherited by accident.
10. **Error/log hygiene**: token, code and verifier must never reach stderr,
    UI errors or `Debug`. `sanitize_error` and redacted `Debug` exist, but no
    OAuth-specific redaction path or tests exist yet.
11. **Documentation/copy**: README (en/ru/zh), `docs/mcp-host.md`,
    `docs/mcp-2026-audit.md`, release checklist and three locale files all state
    OAuth is unsupported; they must be updated in the same release.
12. **CLI parity**: `what-is-this mcp` is stdio-only; no CLI flow exists for
    remote OAuth. Scope must be stated explicitly (desktop-only vs CLI too).

## 6. Suggested security tests

Unit/integration tests that fit the existing style (`#[test]`,
`#[tokio::test]`, `wiremock`, loopback fixtures, `MemoryStore`,
`WIT_KEYRING_DISABLED`). Exact protocol conformance is parent-owned; these are
invariants worth locking down.

**Callback listener / redirect**

1. Listener binds `127.0.0.1` only, on an ephemeral port; assert it is not
   reachable on other interfaces and is closed after one callback or timeout.
2. Unexpected method/path/host or duplicate security-sensitive query parameters → request rejected,
   no token exchange, listener still terminates cleanly.
3. Missing, empty, replayed or mismatched `state` → fail closed, no token
   exchange, no secret written.
4. Callback HTML escapes all reflected parameters (no script injection through
   `error`, `error_description` or `state`).
5. Second callback for the same flow is refused after the first completes.

**PKCE / flow start**

6. Verifier meets the chosen entropy/length policy; challenge is derived
   deterministically; include at least one fixed test vector owned by the spec.
7. Two consecutive flows use different verifiers/states and do not share
   storage entries.
8. Authorization URL is built only from validated HTTPS endpoints; non-loopback
   `http`, userinfo, query, fragment or a foreign host are refused.
9. Starting a flow stores nothing in `mcp.json`/`config.toml`; only ephemeral
   state plus, after success, keychain material.

**Token exchange / storage**

10. Exchange response is size- and time-bounded; malformed JSON, missing fields,
    wrong `token_type` or an oversized body produce a typed error with no secret
    in the message.
11. Tokens are written only to the keychain store; assert config, `mcp.json`,
    menu cache, logs and DTOs contain no token (grep-style assertions on
    serialized output and sanitized errors).
12. `WIT_KEYRING_DISABLED=1` makes the flow fail closed or use the injected
    test store; no real keychain access in tests.
13. Stored token is scoped to one server identity/endpoint; a token for server
    A is never attached to server B, including after registry rename/re-point.
14. Expired token is not sent; refresh happens before the request, and a failed
    refresh clears/keeps state per the chosen policy without looping.
15. Concurrent `mcp_probe`/`mcp_call` with an expired token triggers at most one
    refresh; tool calls with side effects are not replayed implicitly.
16. Local logout deletes the stored token (remote revocation is separate) and the UI reports
    unauthenticated; a subsequent call fails with an auth error, not a panic.

**Transport invariants to keep under test**

17. OAuth flow never weakens existing URL rules: HTTPS or literal loopback HTTP,
    no URL credentials/query/fragment, no mixed stdio+HTTP config.
18. Redirect handling for token/authorization endpoints is explicit; a
    cross-origin redirect cannot forward credentials (extend the
    `same_origin`/`Policy::none` tests).
19. All OAuth errors pass through `sanitize_error`; `Debug` output of any token
    type is redacted, matching the `SecretString`/`MemoryStore` tests.
20. Navigation guard still refuses arbitrary external URLs; if a browser opener
    is added, it accepts only a validated authorization URL and never a raw
    model- or server-supplied string.

## 7. Invariants to preserve

- Webview never receives secrets; only presence/status booleans.
- Keychain is the only persistent secret store; config stays secret-free.
- Endpoint validation, `no_proxy`, origin-confined redirects, frame/time caps
  and "explicit user action only" MCP semantics remain.
- `deny_unknown_fields` + registry/config versioning: any new auth block is an
  explicit, validated schema change with backward-compatible defaults.
- `WIT_KEYRING_DISABLED` remains a working test seam for every new path.
- MCP stdout stays protocol-only; diagnostics stay on stderr.

## 8. Decisions needed from the spec owner

Not requirements, just unresolved choices this inventory exposes:

1. Redirect mechanism: system browser + ephemeral loopback listener, custom
   URL scheme, or something else; desktop-only or CLI too.
2. Token representation and keychain key scheme (per server id, per
   issuer+endpoint, registry fingerprint) and migration for existing
   `bearer_env` users.
3. Refresh policy: proactive vs on-401, whether a failed tool call may be
   re-issued, and how side-effecting calls are protected.
4. Discovery source and trust policy (which endpoints may be contacted, how
   issuer/scope are validated), and whether `stateless_2026` and legacy
   transports share one auth path.
5. UX for login/logout/expiry/revocation, plus copy updates across en/ru/zh-CN
   and the documentation set.

## Parent-reviewed implementation decisions (planning only)

The first OAuth increment will use an explicit, user-approved system
browser flow, a one-time ephemeral loopback callback, authorization code
and S256 PKCE. No embedded login webview or arbitrary browser-open IPC.
The existing environment bearer option remains available and mutually
exclusive with the future OAuth configuration. The first implementation
should support pre-registered public clients; CIMD support is a separate
interoperability step. DCR is deprecated in the 2026 revision.

Before browser launch, validate protected-resource metadata and the
authorization server's metadata (RFC 8414 and OIDC discovery), resource
identity, issuer, endpoints and PKCE support. Treat discovered endpoints
as untrusted: explicitly confirm new origins, refuse unsafe schemes,
credential-bearing URLs, unintended private destinations and redirects.
Bind the one-time state and verifier to server identity, exact resource,
issuer, redirect URI and configuration generation. Validate the returned
issuer according to RFC 9207 before exchanging the code, including error
responses. Request the minimum scopes, include the resource parameter in
both authorization and token requests, and never forward a token to a
different resource. Store only a bounded redacted token record via a
namespaced OS keychain account, not in config or frontend DTOs.
Refresh before new calls, not by replaying an ambiguous tool execution.
Local sign-out and remote revocation must be distinguished. No
authorization request, browser callback, token exchange or storage
implementation was added in this header-routing increment.

Normative references:
https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization
https://www.rfc-editor.org/rfc/rfc9207
https://www.rfc-editor.org/rfc/rfc8707
https://www.rfc-editor.org/rfc/rfc7636

## Implementation checkpoint (not an enabled OAuth feature)

The core now contains PKCE/state primitives, metadata validation, a bounded
HTTPS discovery fetcher with explicit origin approval and pinned public IPv4
addresses, authorization URL and callback parsing, and a one-shot IPv4
loopback listener. These modules are not wired into MCP operations or the UI.
The discovery policy currently rejects non-443 HTTPS endpoints and does not
support IPv6 transport; metadata requires a pre-registered public client,
S256 and issuer identification. Full discovery orchestration, challenge
handling, browser launch, configuration and
UI integration remain outstanding. No live external OAuth interoperability
or production E2E has been established. Existing bearer and unauthenticated
MCP flows are unchanged.

## Token exchange checkpoint (not yet connected to the MCP host)

The core now implements bound authorization code exchange, validated Bearer
token responses, expiry, scope checks and a dedicated keychain token manager.
Authorization grants and keychain account identifiers bind server ID, issuer,
resource, client ID and token endpoint. The manager serializes credential
transitions within one application process. Refresh consumes the old local
record before transmission: ambiguous failure or cancellation requires
reauthorization rather than reuse of a potentially rotated refresh token.
Local sign-out is not remote revocation. The shared HTTP client disables
redirects, proxies and retries and pins approved public IPv4 addresses.

The first increment requires an explicit positive expires_in value, limits
the response and stored record to 16 KiB, and rejects server-added scopes.
The actual OS keychain may impose smaller record limits. The injected
MemoryStore and synthetic token responses are tested; live OAuth exchange,
OS credential persistence and cross-process coordination are not verified.
The host must still check configuration generation and explicitly obtain
origin approval, keep one manager per app process, and never replay tools/call.


## Implementation checkpoint: desktop integration

The earlier missing-integration findings describe historical checkpoints. Explicit discovery, browser login, keychain lifecycle and both HTTP transports are now connected to the desktop manager and agent execution. See [MCP host](mcp-host.md#explicit-desktop-mcp-oauth) for the current restricted subset and remaining live-provider limitations.
