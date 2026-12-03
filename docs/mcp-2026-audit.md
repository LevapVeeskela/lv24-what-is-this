# MCP 2026 transport: legacy lifecycle audit

Status: historical audit of baseline 70eefe4 / planning input, not a spec. Evidence is the current tree
(`crates/wit-core/src/mcp_http.rs`, `crates/wit-core/src/mcp_host.rs`,
`docs/mcp-host.md`, `README*.md`). Anything the repo does not state about a
modern (2026) lifecycle is listed as an open question and must be resolved
against the external specification before implementation. This document makes
no claims about modern protocol requirements.

## 1. Current transport model

| Fact | Evidence |
|---|---|
| Transport is a per-server config choice: `Server.http: Option<HttpConfig>`; absence means stdio. | `mcp_host.rs:29-46`, `mcp_host.rs:515-518` |
| HTTP and stdio fields are mutually exclusive; mixing is rejected at validation. | `mcp_http.rs:15-20` (`deny_unknown_fields`), `mcp_host.rs:123-132` |
| One HTTP peer = one operation: `initialize` → `tools/list` → optional `tools/call` → best-effort `DELETE`. No connection/session reuse across operations. | `mcp_host.rs:513-559`, `mcp_host.rs:612-673`, `mcp_http.rs:210-219` |
| Both discovery and execution re-validate advertised tool metadata inside the new operation. | `mcp_host.rs:641-666` |
| Catalogue "installed" for HTTP is offline: endpoint valid + bearer env variable exists. | `mcp_host.rs:369-382` |
| Documented gaps already acknowledged: no GET SSE subscription, resumability, OAuth, server-initiated sampling/elicitation, proxy, redirects or retries; 2026-07-28 stateless lifecycle explicitly not implemented. | `docs/mcp-host.md:196-238`, `README.md:212` (and RU/ZH mirrors) |

## 2. Legacy lifecycle assumptions baked into code

Grouped by where a modern transport would diverge. Each row is an assumption
the current code enforces, not a spec statement.

### 2.1 Handshake and revision

| # | Assumption | Evidence |
|---|---|---|
| L1 | Client always opens with `initialize`, sending `protocolVersion: "2025-06-18"` and empty client capabilities. | `mcp_host.rs:527-528` |
| L2 | Server must answer `initialize` with a `protocolVersion` from a fixed list (`2025-06-18`, `2025-03-26`, `2024-11-05`, `2025-11-25`) and a `tools` capability object, else the peer is unusable. | `mcp_host.rs:529-536` |
| L3 | HTTP revision allowlist is narrower than the stdio one: `2025-03-26`, `2025-06-18`, `2025-11-25` only; a `2024-11-05` server accepted by L2 then fails with "unsupported Streamable HTTP protocol revision". | `mcp_http.rs:89-95` vs `mcp_host.rs:532` |
| L4 | `notifications/initialized` must be sent before any tool call and, over HTTP, must be answered with exactly HTTP 202, else error. | `mcp_host.rs:537-544`, `mcp_http.rs:142-148` |
| L5 | Every post-handshake HTTP request carries `MCP-Protocol-Version` equal to the negotiated server revision. | `mcp_http.rs:93-106` |
| L6 | Requests are accepted only as JSON or SSE bodies; any other content type (including an empty 200) is an error. | `mcp_http.rs:153-180`, `mcp_http.rs:176` |

### 2.2 Session identity

| # | Assumption | Evidence |
|---|---|---|
| L7 | A session ID is captured only from the `initialize` response header `Mcp-Session-Id`. | `mcp_http.rs:127-139` |
| L8 | Session ID format is policed: non-empty, ≤256 bytes, printable ASCII `0x21..=0x7e`. | `mcp_http.rs:128-133` |
| L9 | After initialization, a returned `Mcp-Session-Id` must equal the captured one, else "session changed". A response that omits the header is accepted. | `mcp_http.rs:134-139` |
| L10 | `DELETE <endpoint>` with the session header on close, best-effort, 1 s timeout, never retried; skipped when no session was captured. | `mcp_http.rs:210-219` |
| L11 | On timeout the whole future is dropped, so `close()`/`DELETE` never runs; a remote session may be left to expire server-side. | `mcp_host.rs:616-624`, `mcp_host.rs:653-672`, `docs/mcp-host.md:229-230` |

### 2.3 Message and framing rules

| # | Assumption | Evidence |
|---|---|---|
| L12 | Every request is a single POST; no GET stream, no `Last-Event-ID`, no resumability, no POST retry. | `mcp_http.rs:1-2`, `mcp_http.rs:109-120`, `docs/mcp-host.md:226-230` |
| L13 | `Accept` is fixed to `application/json, text/event-stream`; request `Content-Type` is `application/json`. | `mcp_http.rs:96-108`, `mcp_http.rs:114-117` |
| L14 | A server-initiated request (message with `method` and `id`) is a hard error over HTTP; notifications without `id` are ignored inside a stream. Over stdio the same request gets a `-32601` reply instead. | `mcp_http.rs:225-229`, `mcp_http.rs:198-206`, `mcp_host.rs:483-489` |
| L15 | Response IDs must be numeric (`as_u64`) and equal the request ID; string IDs and mismatches are errors. | `mcp_http.rs:231-233`, `mcp_host.rs:490-492` |
| L16 | For a request, the JSON body must contain a matching response; a notification-only body is "missing response". | `mcp_http.rs:163-177` |
| L17 | SSE stream: at most 64 events, at most 1 MiB total, first matching response wins, stream end without a response is an error. | `mcp_http.rs:181-208` |
| L18 | Any non-2xx HTTP status aborts with a generic status string; no `Retry-After`, no auth challenge, no body parsing. | `mcp_http.rs:121-126` |
| L19 | Errors are opaque `WitError::Config("MCP: ...")` strings; callers cannot distinguish lifecycle from transport failure. | `mcp_host.rs:25-27` |

### 2.4 Configuration and bounds

| # | Assumption | Evidence |
|---|---|---|
| L20 | Endpoint must be `https`, or `http` with a literal loopback IP (hostname `localhost` is rejected); no userinfo, query or fragment; ≤2048 chars, no control characters. | `mcp_http.rs:22-42` |
| L21 | Auth is a bearer token by environment-variable **name** only; value never serialized, header marked sensitive, applied to every request including `DELETE`. | `mcp_http.rs:43-45`, `mcp_http.rs:59-73`, `mcp_http.rs:96-103` |
| L22 | Client is built with no proxy, no redirects, 5 s connect timeout, 20 s total request timeout. | `mcp_http.rs:74-80` |
| L23 | Registry-wide caps applied to both transports: 128 KiB config, 32 servers, 1 MiB frame, 128 tools, 8 pages, 20 s operation deadline, 64 KiB call arguments. | `mcp_host.rs:20-24`, `mcp_host.rs:106-122`, `mcp_host.rs:650` |
| L24 | Unknown config keys are rejected (`deny_unknown_fields` on `Server`, `Registry`, `HttpConfig`), so a new transport needs an explicit schema addition, not a free-form key. | `mcp_host.rs:29-52`, `mcp_http.rs:14-20` |
| L25 | Five default presets are stdio/discovery only; adding a transport must not enable anything implicitly. | `mcp_host.rs:63-88` |

### 2.5 Tool-level rules that are transport-independent

| # | Assumption | Evidence |
|---|---|---|
| L26 | `tools/list` pagination: ≤8 pages, cursors ≤4096 chars, deduplicated; tools ≤128, unique names, `inputSchema.type == "object"`. | `mcp_host.rs:560-610` |
| L27 | `readOnlyHint` is recorded as a server claim, not a security boundary. | `mcp_host.rs:594-599`, `docs/mcp-host.md:23` |
| L28 | Call path rejects a non-object or oversized argument payload, and re-checks the tool still exists with identical metadata before executing. | `mcp_host.rs:648-666` |

## 3. Test surface that encodes these assumptions

| Test | What it pins | Evidence |
|---|---|---|
| `configuration_refuses_mixed_transport_and_unsafe_urls` | URL policy, http/loopback rules, mixed stdio+http refusal | `mcp_http.rs:304-324` |
| `session_json_discovery_and_sse_call` | Fixture handshake, session header echo, protocol header, SSE result, keepalive/progress tolerance, **exactly 2 DELETE calls** (one per operation) | `mcp_http.rs:325-368` |
| `redirect_and_unsolicited_request_fail_closed` | 307 not followed, unsolicited server request rejected, mismatched response ID rejected | `mcp_http.rs:485-513` |
| `live_sdk_streamable_http` (ignored, opt-in) | Real SDK 1.32.2 handshake + session + SSE call, bearer refusal path | `mcp_http.rs:369-483` |
| `stdio_fixture_negotiation_pagination_and_manual_call` (ignored) | stdio `-32601` for server requests, pagination, manual call | `mcp_host.rs:721-786` |
| `default_catalog_is_visible_but_not_executable_without_enable` | Nothing runs by default | `mcp_host.rs:678-686` |

Note: the DELETE count and the 202 notification assertion are fixture-pinned
behaviour, not externally sourced requirements.

## 4. Open questions — parent must confirm against the specification

Do not implement until each is answered with a citation.

1. Does the modern lifecycle require `initialize` / `notifications/initialized`
   at all, or only when negotiated? If optional, how is the decision expressed
   server-side (header, status, capability, error)?
2. Is `Mcp-Session-Id` absent by design in the modern transport? If sessions are
   optional, which of L7–L11 survive (header echo, format policing, DELETE)?
3. Which protocol revisions must the client advertise and accept? Should the
   HTTP allowlist (L3) be unified with the stdio list, and must `2024-11-05`
   remain HTTP-unsupported?
4. What is the required status code for notifications, if any? (L4 pins 202.)
5. Are `MCP-Protocol-Version` and `Accept: application/json, text/event-stream`
   still required, still optional, or replaced?
6. Is SSE still an allowed response body, and is resumability/GET streaming in
   scope? (Current scope: no.)
7. Is a server-initiated request still forbidden, and what is the expected
   client reaction — error, `-32601`, or ignore?
8. Does OAuth become mandatory for remote servers? If yes, the current
   bearer-env-only model (L21) is insufficient — needs a decision, not code.
9. What is the correct behaviour for a session that no longer exists on the
   server (state lost)? Retry policy is currently "never".
10. How is the modern transport selected in configuration — new `Server` field,
    new transport enum, or a revision flag? Any choice must keep L24 schema
    strictness and preserve existing `mcp.json` files.

## 5. Regression checklist for a new explicitly configured modern HTTP transport

Each item is a checkbox for the implementation PR. "Legacy" = existing
handshake mode; "Modern" = the new mode. Modern must be explicitly selected; legacy is the default for existing registries.

### 5.1 Configuration and scope
- [ ] Modern mode cannot be enabled without an explicit, validated config field; default `mcp.json` and all five presets stay disabled and unchanged.
- [ ] Existing handshake-era configs load and save with equivalent configuration semantics (round-trip test on a fixture `mcp.json`).
- [ ] Mixing modern HTTP fields with stdio fields or with legacy HTTP fields is rejected with a clear error (`deny_unknown_fields` preserved).
- [ ] Unknown keys still rejected; config still ≤128 KiB; ≤32 servers; server id rules unchanged.
- [ ] URL policy unchanged: https or literal loopback IP, no userinfo/query/fragment, ≤2048 chars, no control characters.
- [ ] Bearer stays an env **name**; missing variable fails before any network I/O; value never written to config, logs, errors or model messages.
- [ ] Catalogue "installed" check for the new mode performs no network request.
- [ ] Opening the integrations page or listing the catalogue contacts no server.

### 5.2 Lifecycle behaviour (assert only what the spec says)
- [ ] Lifecycle steps match the confirmed answers in §4, in order, with the documented optional/required status.
- [ ] If `initialize` remains required, a server that omits it (or returns an unsupported revision) fails closed with a distinguishable error.
- [ ] If `initialize` is optional/absent, the client does not send it, does not send `notifications/initialized`, and discovery still works.
- [ ] If sessions remain: header echoed, format policed, mismatch rejected, close semantics per spec; if sessions are gone: no `DELETE` is sent and no session header is required or invented.
- [ ] Missing/extra protocol headers behave per spec, and the error message names the rejected header.
- [ ] Non-2xx statuses fail closed; no redirect following, no proxy, no automatic retry (`3xx`, `401`, `403`, `404`, `500` cases).
- [ ] Timeout and cancellation leave no retry behind and produce a bounded, honest error; document whether the remote state can linger.
- [ ] No cross-operation state leaks: two consecutive `list_tools` calls are independent; a stale tool list cannot be reused for `tools/call`.

### 5.3 Message handling
- [ ] JSON body and (if still supported) SSE body are both accepted; any other content type fails closed.
- [ ] SSE: bounded event count and total bytes, non-matching notifications ignored, terminal missing response is an error, no `Last-Event-ID` sent.
- [ ] Server-initiated request reaction matches the confirmed spec decision; the mapping is explicit for both transports (HTTP error vs stdio `-32601`) and does not silently diverge.
- [ ] Response ID must match the request; wrong type (string vs number) is rejected with a specific message.
- [ ] Oversized request, oversized response, oversized stream and oversized argument payloads are rejected before allocation blow-up.
- [ ] Error text never contains the bearer value or a URL query string.

### 5.4 Tool contract preserved
- [ ] `tools/list` pagination, dedup, ≤8 pages, ≤128 tools, schema validation unchanged in both modes.
- [ ] `tools/call` re-validates advertised metadata in the same operation; unknown or mutated tools are refused before execution.
- [ ] Approval/result-review gates unchanged: no execution before explicit approval, no result forwarded without explicit release, one execution per approval.
- [ ] `readOnlyHint` still treated as a claim, and no transport-mode-specific trust upgrade exists.
- [ ] stdio transport behaviour and its existing tests are untouched and green.

### 5.5 Tests and evidence
- [ ] Unit: config validation matrix (valid/invalid URL, mixed transports, unknown field, missing bearer env, size caps).
- [ ] Unit/fixture: full modern lifecycle happy path against a loopback mock; asserts request order, headers, body types and close semantics decided in §4.
- [ ] Negative fixtures: unsupported revision, missing/invalid session header, unexpected response ID, server-initiated request, redirect, non-2xx, wrong content type, oversized body, stream without response, timeout.
- [ ] Isolation fixtures: modern mode never falls back to legacy, legacy never upgrades to modern, and a disabled server is never contacted.
- [x] Opt-in live test against a real SDK build that implements the confirmed modern revision (separate ignored test; no credentials; process killed and awaited).
- [ ] Existing `session_json_discovery_and_sse_call` DELETE-count and 202 assertions updated only if §4 changes them, with the reason recorded.
- [ ] `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` pass (AGENTS.md DoD).

### 5.6 Documentation honesty
- [ ] `docs/mcp-host.md`: new stage section stating only verified behaviour; §4 answers cited; previous "not implemented" statements removed or superseded explicitly.
- [ ] `README.md`, `README.ru.md`, `README.zh-CN.md` updated with identical commands and identical scope claims.
- [ ] Release checklist "unverified scope" list updated: remove the modern lifecycle line only when a real fixture/live run backs it; keep OAuth, live search, production endpoints as unverified unless separately evidenced.
- [ ] No doc claims a modern protocol rule that is not backed by the specification citation recorded in §4.

## 6. Known inconsistencies to resolve during implementation

1. HTTP revision allowlist vs stdio allowlist (`L3`) — a `2024-11-05` server passes `initialize` validation and then fails in `negotiate`.
2. Notification acknowledgement is enforced over HTTP (`202`) but fire-and-forget over stdio (`L4`) — same logical step, different contract.
3. Server-initiated requests: hard error over HTTP, `-32601` reply over stdio (`L14`) — confirm which is intended for the new mode.
4. Test `session_json_discovery_and_sse_call` asserts two `DELETE`s, which is a consequence of one-session-per-operation, not of the protocol (`§3`).
5. `docs/mcp-host.md:229-230` says a timed-out session may expire remotely while `HttpPeer::close` only runs on the non-timeout path (`L11`) — keep the wording if the new mode inherits this.

## 7. Out of scope

Desktop UI changes, MCP server (stdio `wit-mcp`) changes, OAuth implementation,
GET SSE subscriptions, resumability, and any behaviour not justified by a
specification citation. Changing `mcp.json` semantics for existing users is out
of scope; any schema change must be additive and backward compatible.

## Implementation follow-up

The initial modern HTTP subset is implemented after the audited baseline.
See [MCP host](mcp-host.md) for the supported scope and verified tests.
The old line numbers above refer to baseline 70eefe4. Unchecked items are
not claims of completion. The final specification, rather than this
historical audit, controls modern behavior:

- https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning
- https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http
- https://modelcontextprotocol.io/specification/2026-07-28/server/discover

Modern HTTP is explicitly selected, with legacy remaining the default.
Discovery and per-request metadata replace the handshake; session headers
are refused and no DELETE is sent. Complete results are supported;
MRTR, tasks, parameter-header tools and OAuth remain outside this subset.
No automatic protocol downgrade or replay is attempted. The existing
legacy fixture retains its original lifecycle and DELETE assertions.


## Subsequent OAuth integration

The historical OAuth gaps above have been narrowed by the explicit desktop OAuth subset described in [MCP host](mcp-host.md#explicit-desktop-mcp-oauth). This does not establish full modern SDK or live-provider interoperability.

## Published modern SDK interoperability (2026-12-03)

The published @modelcontextprotocol/server 2.4.0 package (core 2.4.0,
zod 4.3.6) is pinned with integrity hashes in
scripts/fixtures/mcp-modern-sdk/package-lock.json. The opt-in
live_modern_sdk_json_and_sse integration test uses actual createMcpHandler
instances in modern-only mode, one JSON endpoint and one SSE endpoint.
The fixture binds an ephemeral IPv4 loopback port and requires a fixed
synthetic bearer. The client refuses the unauthenticated endpoint, then
discovers, lists and calls a read-only echo tool with modern method/name
and version headers, without session IDs or legacy initialization.
Both response modes passed on Windows. The fixture is stopped and awaited.
This is interoperability for the implemented tools subset, not support
for MRTR, subscriptions, every extension, or a live OAuth provider.

Reproduction (copy the fixture to an isolated directory before npm ci):

    npm ci --ignore-scripts --no-audit --no-fund
    $env:WIT_LIVE_MODERN_MCP_SDK = "<absolute isolated fixture directory>"
    $env:WIT_LIVE_MODERN_NODE = (Get-Command node.exe).Source
    $env:WIT_LIVE_MODERN_MCP_BEARER = "wit-modern-sdk-fixture"
    cargo test -p wit-core --test live_modern_sdk -- --ignored --nocapture

Run cargo from the repository root. The value above is a synthetic fixture,
not an account credential. No SDK package is added to the production app.
