# Desktop MCP host (unreleased)

The Desktop integrations page is an MCP client. It is independent of the
existing wit-mcp server used by external assistants.

Document status: the sections below are a staged historical record. Each test
count and validation belongs to the stage named in its heading; later stages
supersede earlier scope and "Remaining" statements where they say so. Live checks not listed as recorded remain unverified.

The default cards are available without installing or launching anything:

| ID | Executable/package | Default arguments |
|---|---|---|
| lv24-brain | brain on PATH | mcp --read-only |
| lv24-diagram | installed lv24-diagram npm package via node | mcp |
| filesystem | installed @modelcontextprotocol/server-filesystem | explicit absolute non-root directories required |
| web-search | installed @brave/brave-search-mcp-server | BRAVE_API_KEY environment reference required |
| web-search-searxng | bundled what-is-this-mcp | --searxng http://127.0.0.1:8088/search |

Enable the relevant trusted software and save, then Connect & list tools.
A manual call requires the exact JSON object and an explicit approval.
The result is displayed as text; it is not forwarded to a model yet.
Annotations such as readOnlyHint are server claims, not security boundaries.

Configuration is mcp.json next to user config.toml (Windows:
%APPDATA%/LV24/WhatIsThis/mcp.json; WIT_CONFIG_DIR also supported).
It is independent of per-project overlays and can be edited as JSON in the
page or in an editor. Example for an explicitly enabled local Brain:

    {
      "version": 1,
      "servers": {
        "lv24-brain": {
          "enabled": true,
          "command": "",
          "args": ["mcp", "--read-only"],
          "env": [],
          "cwd": null
        }
      }
    }

An empty command activates local discovery only for known presets.
Custom stdio servers require an absolute executable path; on Windows
use an .exe and separate arguments. For Node.js scripts, configure
node.exe and the absolute script path. No automatic npm installation.
Environment names are explicit references, not inline key values.
Choose Brain --projects and --config when narrower memory scope is needed.

The child process runs with the user's OS rights: this is not a sandbox.
Registry bounds: 32 servers, 128 KiB config; 1 MiB JSON-RPC frame,
128 tools, eight pages, 20 s operation deadline and 64 KiB call arguments.
Unknown sampling/elicitation requests are refused. Manual approval checks
the saved server configuration again before execution. This does not pin
the executable bytes or guarantee the behavior of trusted subprocesses.
External editing is detected on save, not a cross-process atomic lock.

Verified locally: mock stdio handshake, pagination, unknown method
rejection, explicit echo call, unavailable tool refusal; real installed
Brain advertised 12 read-only tools and Diagram advertised 14 tools.
No real memory, diagram, filesystem or web-search action was performed.

## Stage 2: model-native tool protocol

Stage 2 scope: Core implemented an opt-in OpenAI-compatible, non-streaming
tool round and a one-turn MCP coordinator. Ordinary streaming chat was
unchanged. Stage 9 later added Anthropic Messages and Gemini declarations to
the same coordinator; the OpenAI-compatible path described here is historical.
The catalogue must be explicitly selected (up to 32 tools); generated
function aliases bind to exact server/tool identities. One proposal at
a time; at most four proposals, then a final answer without tools.

The application must explicitly authorize the exact proposed arguments.
The coordinator rechecks the registry and current advertised tool metadata
before the call, then stores the result in a distinct review state. The
result is not sent to the model until explicitly released. A denied or
withheld result produces an honest tool-result message; a failed or
interrupted execution is terminal, never automatically retried.
A model/transport error cannot authorize an action. MCP is still not a
process sandbox. Approval does not establish that a server is trustworthy.

Bounds: 128 KiB catalogue, 64 KiB arguments and reviewed result, 1 MiB
model response, 4 MiB request, 180-second model round deadline. This is a
byte budget, not model-specific token accounting. Reasoning-model special
message formats, parallel calls, and Anthropic/Gemini tool adapters are
not supported by this stage. Stage 9 adds the Anthropic/Gemini declarations;
real-model compatibility beyond the single pair in Stage 4 remains
unverified.

Stage 2 validation: four protocol tests passed, and the opt-in Node.js fixture
passed a full model-wire mock + real stdio MCP process cycle: no execution
before approval, stale configuration refused, exactly one tool execution,
result held back until separate approval, final answer after release.
Clippy passed.

Stage 2 boundary at the time: bind the coordinator to the Desktop chat
lifecycle (Stage 3), verify real tool-capable models (one pair in Stage 4),
add Streamable HTTP (Stage 6), file/web tools (Stages 4, 7 and 8), voice
(Stage 5) and release integration. Release integration is still outstanding:
these features are on the development branch, not in published v0.1.2.

## Stage 3: Desktop agent chat

At Stage 3 the MCP tools toggle applied to OpenAI-compatible providers only;
Stage 9 extends the same coordinator and Desktop flow to Anthropic Messages
and Gemini. Use the MCP tools toggle above the composer. Enable trusted
servers in MCP integrations, explicitly probe each server, and select the
desired tools (up to 32 from four servers).
The selected descriptions and schemas are disclosed to the model when
the question is submitted. Agent mode also permits questions without
selected files. Ordinary file chat is unchanged.

The model proposes one call at a time. The approval card shows the exact
server, tool and JSON arguments. Execute once or deny. Execution rechecks
the registry and current advertised tool metadata. A separate review card
shows the bounded result; explicitly forward it to the same model, or
withhold it. No result is sent merely by approving execution. Decisions
are single-use, scoped to the request, call ID and phase, expire after
five minutes, and are cleared by cancellation. Stopping a turn cannot
undo tool side effects that have already occurred. Do not blindly retry
agent turns; retry/regenerate are disabled for them. The user may submit
a new question. Only the final assistant answer enters regular history.

Agent rounds are currently non-streaming and use the provider default
reasoning effort. Tool capability is not inferred from an arbitrary model
name; incompatible servers return a visible error. Model-side input
budgets for tool schemas and results are byte-bounded rather than exact
token counts. The MCP subprocess is not a sandbox.

Stage 3 Windows measurement: 130 frontend tests passed, including
approval/review, request replacement and cancellation. Typecheck, lint,
build and Rust Clippy passed. This count is the Stage 3 run, not a current
total; the Stage 5 voice UI measurement is separate. Native WebView2
used an isolated config, real Node stdio
fixture and deterministic OpenAI-style HTTP fixture: exactly one tool
execution, zero execution before approval, no disclosure until review,
two model requests, final answer. Layout passed at 640/760/900/1200 px.
Screenshots:

- [Approval](screenshots/agent-approval.png)
- [Result review](screenshots/agent-review.png)
- [Final answer](screenshots/agent-answer.png)

Reproduce with the debug GUI binary: set WIT_TEST_AGENT_ONLY=1 and run
node scripts/capture_desktop_docs.mjs on Windows. Uses synthetic data
only. This does not prove real LLM tool-call capability; Stage 4 later
verifies one model/tool pair, and Stage 9 verifies provider wire fixtures,
not production endpoints.

Stage 3 boundary at the time: real model compatibility, real
filesystem/search checks, Streamable HTTP, additional provider adapters,
voice STT/TTS and multilingual release README refresh. Later evidence:
filesystem was verified in Stage 4, Streamable HTTP in Stage 6, keyless
search in Stage 7 (synthetic upstream), providers in Stage 9 (fixtures),
and voice in Stage 5 plus the actual Whisper smoke in voice.md. General
model compatibility, live search and production Anthropic/Gemini endpoints
remain unverified.

## Stage 4: real model + real filesystem server

Opt-in integration test live_filesystem_and_model_tool_call uses an
explicitly installed filesystem MCP package and a loopback inference
endpoint. On Windows, @modelcontextprotocol/server-filesystem 2.4.1
advertised 16 tools. A synthetic file inside a temporary allowed root
was read; a sibling file outside that root returned isError=true.
Qwen3-1.7B Q4_K_M (existing GGUF, llama.cpp build 9294, GPU offload,
4096 context, reasoning off) independently generated the correct
read_text_file call with the exact path. The real result contained a
fresh nonce, and the next model response reproduced that nonce. Test
wall time 9.18 s; final 37-token generation 279 tok/s (not a sustained
benchmark). The owned llama.cpp process was stopped after the test.
No real user data was used. This proves one model/tool pair, not all
OpenAI-compatible models or filesystem server security properties.

To reproduce: install @modelcontextprotocol/server-filesystem@2.4.1
in an isolated directory with Node 24+, set WIT_LIVE_FS_SCRIPT to its
absolute dist/index.js path, WIT_LIVE_LLM_URL to a loopback /v1 endpoint
and WIT_LIVE_LLM_MODEL to the loaded model ID. Run:
    cargo test -p wit-core --lib live_filesystem_and_model_tool_call -- --ignored --nocapture

The Brave web-search preset remains unverified against a live service:
No BRAVE_API_KEY was available for the recorded live search checks. No
key was requested, copied or fabricated.

## Stage 5: voice UI

Opt-in loopback STT and local read-aloud are implemented in Desktop; see
[voice setup and validation](voice.md). At Stage 5 the UI used a deterministic
local STT fixture; a later separate opt-in run transcribed a synthetic WAV
with the actual Whisper service (see "Actual Whisper smoke" in voice.md).
Physical microphone permission and installed-voice playback are still
unverified. The filesystem package was installed in a temporary test prefix,
not globally installed. Live search (Brave and SearXNG upstream)
remains unverified.

## Stage 6: Streamable HTTP (handshake revisions)

Choose Streamable HTTP in the server card, set the endpoint, optionally
name an environment variable containing a bearer token, enable and save.
The server is never contacted just by opening the manager. For example:

    {
      "version": 1,
      "servers": {
        "remote-search": {
          "enabled": true,
          "http": {
            "url": "https://example.org/mcp",
            "bearer_env": "MY_MCP_TOKEN"
          }
        }
      }
    }

Use the actual trusted server URL, not the example. This transport
requires HTTPS or literal loopback HTTP. URL credentials, query strings,
fragments and mixed stdio fields are rejected. Token values remain in
the environment and are not serialized into configuration or model
messages. No proxy, redirects, automatic reconnect or POST retries.
The remote server sees the approved tool arguments; its results remain
subject to the same review gate before disclosure to the model.

Supports handshake-era MCP 2025-03-26, 2025-06-18 and 2025-11-25.
POST supports JSON and SSE response bodies, optional negotiated
session IDs, protocol headers and best-effort session DELETE on normal
completion/error. Limits remain 1 MiB and 20 s per operation. There is
no separate GET SSE subscription, resumability, OAuth flow or support
for server-initiated sampling/elicitation. Abrupt cancellation/timeout
can leave the remote session to expire on the server. The modern
2026-07-28 stateless lifecycle is not implemented in this stage.

Reference: https://modelcontextprotocol.io/specification/2025-06-18/basic/transports

Tests: JSON discovery, SSE result, session and protocol headers, explicit
call and termination; malformed configuration, response ID, unsolicited
request and redirect rejection. Existing stdio and agent contracts are
unchanged. Tests use loopback fixtures, not an arbitrary production
remote server.

## Stage 7: native keyless search MCP

A fifth preset, web-search-searxng, is available in new default registries.
It uses the shipped what-is-this-mcp executable in dedicated search mode,
without loading project files or inference-provider keys. Existing custom
registries are preserved; add the following entry to servers if needed:

    "web-search-searxng": {
      "enabled": false,
      "command": "",
      "args": ["--searxng", "http://127.0.0.1:8088/search"],
      "env": [],
      "cwd": null
    }

Configure a trusted SearXNG instance with search.formats including json
(see https://docs.searxng.org/dev/search_api.html). Adjust the second
argument to its actual /search URL and enable. The default URL is a
configuration example, not a running service. If the bundled executable
cannot be found, set command to its absolute path. No npm/Python MCP
package or paid search API key is required for this adapter; the SearXNG
service itself must be set up separately and may have upstream limits.

The web_search tool sends an approved query to that configured service
and returns up to ten title/URL/snippet results. It does not fetch result
pages. Treat snippets as untrusted data. The normal review gate applies.
HTTPS or loopback HTTP only, no credentials in URL, proxy or redirects,
1 MiB upstream response, 12-second timeout, 1024-byte query, bounded
UTF-8 text and deduplicated HTTP(S) result URLs. No automatic retries.

Stage 7 validation: two Core search tests plus a real compiled-binary stdio
MCP integration test against a synthetic local SearXNG JSON response passed.
No live upstream search results were retrieved; Docker/SearXNG was not
available as a running local service. This remains the status: no later
stage recorded a live SearXNG upstream query. Brave still requires its API
key.

## Stage 8: managed package onboarding

On a missing, disabled standard npm preset, choose Install package,
review the exact package/version and confirm. Node.js 24+ and npm are
required. The app installs a fixed dependency tree from its bundled
lock into <config_dir>/integrations/<preset>-<version>, using npm ci
with lifecycle scripts disabled, an isolated npm configuration and
no global install. Only three IDs are accepted:

| Preset | Direct package |
|---|---|
| filesystem | @modelcontextprotocol/server-filesystem@2.4.1 |
| lv24-diagram | lv24-diagram@0.2.1 |
| web-search | @brave/brave-search-mcp-server@2.2.0 |

Lock entries are structurally checked for npm registry URLs and
integrity records. This is reproducibility, not a security audit of
package contents. No automatic activation, discovery, API calls or
execution of server tools follows installation. The Node runtime and
packages still require trust. Installation requires network access.
The installed prefix is preferred to global discovery. An invalid
existing prefix is not overwritten. To remove a managed installation,
disable the preset and remove its specific versioned directory manually.

Restore missing presets adds only absent standard entries (disabled)
and never rewrites an existing server's settings. Save any edits first.
Brain still requires its external executable; SearXNG requires a
separately running JSON-enabled instance. Filesystem still requires
specific non-root allowed paths, and Brave needs BRAVE_API_KEY.

Stage 8 Windows opt-in measurement used fresh temporary configuration
roots: Filesystem install + discovery (16 tools), Diagram install +
discovery (14 tools), and Brave install + entry-point validation all
passed. Brave was not started or queried without a key. No later stage
recorded a Brave live search. These tests do not establish a successful
public search or a complete package security assessment.

## Stage 9: native multi-provider tool calls

The agent coordinator now supports OpenAI-compatible, Anthropic Messages
and Gemini generateContent providers. All share the same explicit
execution and result disclosure gates. Native tool declarations and
assistant response blocks are retained for the same turn, including
Anthropic signed thinking blocks and Gemini thoughtSignature metadata;
reasoning is not rendered as an answer. Tool results use the original
provider-specific ID (when supplied). Unknown, parallel or incomplete
calls are refused. After four proposals the native provider is asked
for an answer with further tool calls disabled. Ordinary streaming
chat and provider authentication are unchanged. These agent rounds
remain non-streaming; not every model supports tool calling.

Stage 9 measurement: seven protocol tests passed, covering the OpenAI loop,
native wire fixtures, signature preservation, optional Gemini IDs, denial
and call limits. Two opt-in live/stdio tests were not part of this stage's
run; earlier separate results (Stage 4 and voice.md) are not Stage 9
evidence. Rust Clippy passed. Actual Anthropic and Gemini production
endpoints have not been exercised in any recorded stage; credentials and
live model compatibility are not assumed from fixture success.

## Live Streamable HTTP interoperability (SDK 1.32.2)

The opt-in live_sdk_streamable_http test starts a real installed
@modelcontextprotocol/sdk server on an ephemeral loopback port, using
its StreamableHTTPServerTransport rather than handcrafted JSON-RPC
responses. It verifies refusal without authorization, a synthetic
Bearer environment reference, handshake and session headers, tool
discovery, metadata revalidation and a single SSE tool result. No
account credentials, external endpoint or user data are used. The
owned Node process is terminated after the test.

For reproduction, set WIT_LIVE_MCP_SDK to the absolute directory of a
trusted installed @modelcontextprotocol/sdk (tested with 1.32.2), and
WIT_LIVE_MCP_HTTP_BEARER to the synthetic fixture value
wit-synthetic-http-fixture in the test process only. Run:

    cargo test -p wit-core --lib live_sdk_streamable_http -- --ignored --nocapture

Windows: LIVE_HTTP_SDK=PASS (0.44 s test execution). This checks a real
handshake-era SDK implementation, not production OAuth, remote service
availability or the 2026-07-28 stateless protocol.

## Release validation checklist

Run the required workspace gate from AGENTS.md on the actual candidate
commit (Windows and the documented Linux headless subset), including
dependency/license checks and frozen frontend installation. Verify the
compiled desktop assets and native application, not just a development
server. Preserve separate evidence for agent approval/result review,
voice draft insertion, and production resource loading. Verify
multilingual README links and screenshot provenance.

Record opt-in integration evidence separately: real local model +
filesystem, real SDK HTTP MCP, managed package installation, and the
actual synthetic-WAV Whisper test. Previous measurements are historical,
not a substitute for a current regression run.

Unverified or unsupported scope must stay explicit: actual internet
search through a configured Brave or SearXNG service; production
Anthropic/Gemini tool calling; physical microphone and installed voice
playback through WebView2; autonomous voice-engine installation; full MCP
2026 compatibility (including MRTR, modern stdio and
extensions) and OAuth. Do not represent fixture-only tests
as live external service results. Manual hardware checks require user
participation; publishing requires the agreed release gate and user
authorization.

## Production desktop verification

The Windows optimized application was rebuilt from 01e1e3a using current
release CLI/MCP/menu/updater binaries and pnpm tauri build --no-bundle.
The native capture harness now accepts WIT_TEST_PRODUCTION=1 with an
explicit executable and separate screenshot directory. It refuses
physical Explorer drag mode, does not launch a Vite dev server, and
requires the Tauri origin and actual hashed entry/Markdown assets.
Ordinary chat, lazy MCP Manager and VoiceInput chunks, agent approval
and result review, and synthetic voice input passed on the release
executable (PRODUCTION_ALL=0). The manager had five disabled default
presets, and its horizontal layout passed at 640, 760, 900 and 1200 px.
Normal chat and RU/ZH-CN layouts passed at five widths, and agent and
voice layouts at four widths. This is a release executable smoke, not
an installed NSIS bundle, physical microphone test, live web search,
or production cloud tool-calling verification.

Reproduce after building release resources and the optimized executable:
    cargo build --release -p wit-cli -p wit-mcp -p wit-menu -p wit-update
    pnpm --filter what-is-this-desktop tauri build --no-bundle
    $env:WIT_TEST_PRODUCTION='1'
    node scripts/capture_desktop_docs.mjs target/release/WhatIsThis.exe <isolated-output-dir>

Run the same command again with WIT_TEST_AGENT_ONLY=1, then separately
with WIT_TEST_VOICE_ONLY=1, clearing the other mode variable between
runs. Screenshots use synthetic fixture data. The published
[MCP Manager capture](screenshots/mcp-manager-production.png) masks only
the local configuration path in the fixture DOM; the actual config is
not changed. The capture uses an emulated 1200 x 1400 CSS viewport.

Search hardening: six additional SearXNG regression tests passed (eight
total): 403 and generic error responses, exact/oversized 1 MiB body,
UTF-8 boundaries, unsafe/credential-bearing result URLs and normalized
URL deduplication. Core Clippy passed. These are loopback fixtures.

## Explicit modern HTTP tools (2026-07-28 subset)

In an HTTP server card, select the protocol lifecycle explicitly. Existing
configuration without a protocol field continues to use the legacy
handshake; modern selection is persisted as:

    "http": {
      "url": "https://example.org/mcp",
      "protocol": "stateless_2026"
    }

The URL is illustrative, not a tested endpoint. Switching protocols in
the card disables the server until it is explicitly enabled and saved.
The optional bearer_env reference and existing endpoint validation remain
unchanged. No credential values are stored.

The modern path sends server/discover, checks supportedVersions and the
tools capability, and sends version/client metadata plus Mcp-Method on
each POST and Mcp-Name on calls. It accepts complete JSON or request-scoped
SSE results, refuses session headers, and sends neither initialize nor
notifications/initialized nor session DELETE. It surfaces failures
without automatic downgrade or retry. Existing catalogue and argument
bounds, explicit tool execution, and result review remain in place.

At the initial stateless stage, this was a deliberately limited subset,
not a claim of complete 2026-07-28 compliance. Tools whose input schema contains x-mcp-header anywhere or
whose names are outside the supported ASCII syntax are excluded.
MRTR input-required results and task handles are not supported. Modern
stdio, subscriptions, parameter header mirroring, extensions, OAuth
and live interoperability with a modern SDK remained future work at that stage.

Validation: 11 MCP tests passed, 3 opt-in tests excluded in that run.
Four new fixtures cover backwards-compatible configuration, modern
discovery and SSE, absence of legacy lifecycle traffic, excluded tools,
MRTR refusal and session-header refusal. The Desktop selector has a
regression test verifying explicit opt-in and disable-on-change. The
separate historical [transport audit](mcp-2026-audit.md) was reviewed.
Official specification:
https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http

## Modern parameter header routing (SEP-2243)

Supersedes the initial parameter-header exclusion above. Valid string,
integer and boolean annotations at exact nested properties paths are
accepted. Malformed, misplaced, duplicate or excessively large
annotations exclude the tool from discovery; absent or null values omit
the corresponding header. Present incompatible values or integers
outside the JavaScript safe range fail before tools/call. Values are
mirrored from the approved JSON body, never a model-supplied header map.
Unsafe text, surrounding whitespace and sentinel collisions use the
specified Base64 sentinel, including Mcp-Name. Local caps: 32 annotations,
128-byte header suffix, 8192 bytes per encoded value, and 16 KiB total
mirrored parameter headers. Header values are marked sensitive; a gateway
can still observe them. Authorization headers cannot be overridden.
No replay after HTTP 400 HeaderMismatch. Legacy mode ignores annotations.

Manual tool calls now revalidate complete tool metadata as well as
server config, like agent calls. This changes the private Desktop IPC
contract, not the public MCP wire protocol. Schema changes between
approval and execution require rediscovery and new approval.

Tests cover nested paths, null/missing values, UTF-8, newline/sentinel
encoding, invalid annotations, value type/range limits, schema drift,
a successful header-routed call and rejection without retry. Modern SDK
live interoperability, MRTR, tasks, OAuth and modern stdio remain
unverified or unsupported. See [OAuth planning audit](mcp-oauth-audit.md);
OAuth is not implemented by this change.

Specification:
https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http


## Explicit desktop MCP OAuth

For an enabled HTTPS HTTP server, select OAuth discovery, approve a foreign metadata origin if required, select the exact issuer and supply a pre-registered public client ID and requested scopes. Preparing configuration does not authorize or enable it: save, explicitly enable and save, then sign in. The system browser is opened by the backend for the validated authorization URL; the frontend does not receive tokens or PKCE verifier. The one-shot loopback callback checks state and exact issuer. Cancel, local status and local logout are explicit actions.

Discovery accepts bounded Bearer challenges and protected-resource metadata; absent metadata permits the bounded well-known fallbacks. New origins require explicit approval. The network layer rejects private/mixed DNS answers, pins approved public IPv4 HTTPS addresses, disallows redirects and does not automatically retry tool calls. The external browser has its own DNS and redirect handling. Authorization/token endpoints are restricted to the issuer origin. S256, issuer identification, positive token lifetime and public client authentication are required. Credentials are bound to server ID, resource, issuer, client, token endpoint and scopes; configuration changes invalidate the local credential. The app serializes MCP operations and credential mutations; out-of-process configuration edits are not a cross-process transaction.

Both legacy and stateless HTTP support the same explicit OAuth context; environment bearer and OAuth cannot coexist. Missing credentials fail closed. An HTTP 401 never automatically replays a tool call. Tokens use the system keychain; logout is local deletion, not server-side revocation.

Coverage includes metadata rejection, discovery, callback, refresh rotation, local HTTP token exchange, 401 no-replay, UI confirmation and cancellation, and an opt-in synthetic Windows Keychain roundtrip. Live provider and production desktop browser E2E remain unverified. Dynamic registration, CIMD, IPv6/non-443 endpoints, cross-origin issuer endpoints and remote revocation remain outside this subset.

## Wave 6: explicit modern stdio client (development)

The local server registry now supports an optional top-level
`stdio_protocol: "stateless_2026"` field. Omitting it preserves the legacy
handshake and legacy serialized form. HTTP configuration must not be mixed
with this field. In the Desktop manager select stdio and the modern
protocol explicitly; the protocol change disables the server and clears
its discovered tool selection until it is saved and explicitly enabled.

The local client launches the selected trusted executable using the
existing restricted environment and absolute path policy. It sends
server/discover, tools/list and tools/call with per-request metadata;
it never sends initialize, session headers or HTTP parameter headers
in this mode. It rejects server-initiated JSON-RPC requests instead of
responding. Only complete results are delivered to callers; MRTR and
task envelopes are distinguished, bounded and refused without a retry
or capability claim. Legacy clients continue using their existing
handshake and notification behavior.

For modern stdio the client reserves shutdown time within the existing
20-second operation bound. It attempts a cancellation notification
when a sent request reaches its deadline, closes stdin and waits briefly
for the owned subprocess before forced termination. A hard parent
abort, partial pipe write or process failure may prevent delivery of
the notification; no automatic replay is attempted. Cancellation
is not a rollback of remote side effects.

The published TypeScript SDK 2.4.0 stdio fixture passed discovery and a
real echo invocation, with legacy mode refused by the modern-only
fixture. The existing SDK HTTP JSON and SSE tests also passed. This
does not mean that the bundled wit-mcp server itself speaks modern
stdio yet. MRTR continuation approval, sampling/elicitation/roots,
Tasks lifecycle, subscriptions and other extensions remain separate
implementation work.

See the [Wave 6 spec](superpowers/specs/2026-12-03-mcp-wave6.md),
[stdio binding](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio)
and [MRTR](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/mrtr).

## Wave 6: modern stdio server (development)

The pinned Rust SDK rmcp 3.12.0 already implements the inline lifecycle,
discovery, per-request metadata, modern results and cancellation. Reuse
that implementation rather than introducing a second JSON-RPC parser.
The standalone server now accepts `what-is-this-mcp --modern --config <FILE>`;
the equivalent CLI entry is `what-is-this --config <FILE> mcp --modern`.
Both strict-mode entries advertise only 2026-07-28, reject initialize,
and cap incoming newline-delimited messages at 1 MiB. The default
remains the SDK's existing dual-era negotiation, including legacy
initialize. The dedicated `--searxng` mode remains unchanged.

The same generated tool router, four tools, input/output schemas and
business logic serve both eras. Tool calls with unsolicited MRTR
requestState or inputResponses are rejected before dispatch. Tasks are
not advertised. Progress uses the actual request token and cancellation
is propagated to the in-flight tool and provider stream. The SDK drops
responses to cancelled requests; an already queued notification may
race with cancellation. No cancellation guarantees reversal of completed
side effects or immediate interruption of a blocking filesystem syscall.

Five new non-opt-in subprocess tests cover schema parity, metadata,
unsupported versions, rejection of unsolicited continuations/tasks,
strict initialize rejection, oversize line recovery, EOF shutdown,
actual local provider-stream cancellation (no late result), and the
real wit-core client talking to the bundled server. No external
credentials or physical user files are involved. This is the complete
result tools subset, not full MCP 2026 compliance.

## Wave 6: manual state-only MRTR (development)

Eligible manual tool calls in the Desktop MCP Manager now accept a bounded
`input_required` result containing only an opaque `requestState`. This is
limited to explicit modern stdio executables without environment secret
references and literal-loopback modern HTTP without bearer or OAuth.
Automatic preset resolution, credential-bearing/remote servers and agent
calls remain complete-only. Client capabilities remain empty.

The UI presents the same server, tool and original arguments, with explicit
Approve and continue / Discard actions (EN/RU/ZH). Only a random one-use
ticket and round number cross IPC; the server state is kept in Rust memory,
not exposed to the WebView or model. Each approved round reconnects to the
same configuration, repeats discovery and exact tool metadata comparison,
uses a fresh JSON-RPC ID and echoes the state verbatim with the original
method and arguments. No inputResponses or automatic retry. A maximum of
four calls in 120 seconds is allowed, subject to the existing per-call
deadline. Pending state is dropped on expiry, manual refresh/new call,
registry save/restore or explicit discard. A lost reply or failure does not
permit reuse of a consumed ticket. Discard is not remote undo/cancel.

Coverage: four regular local HTTP/core tests, a real Node subprocess
modern stdio test, and three frontend approval/discard/multiple-round
regressions. The actual SDK interoperability and old complete-only tests
remain in the CI gate. Elicitation forms and URL mode, roots, sampling,
Tasks lifecycle, subscriptions, authenticated MRTR and production native
WebView MRTR acceptance remain future work.

## Wave 6: manual Tasks lifecycle (development)

The Desktop MCP Manager offers a per-call opt-in to deferred task execution
for explicitly configured modern literal-loopback HTTP endpoints without
bearer or OAuth. The server must advertise the empty settings object for
`io.modelcontextprotocol/tasks` in discovery. Ordinary probes, agent calls
and MRTR calls do not advertise the extension. The initial approved tool
call is never repeated. A synchronous complete result remains valid.

If the server returns a task handle, Rust owns its ID, creation identity,
transport and exact saved server configuration. The WebView receives only
a random local ticket and sanitized status/result DTO. Each poll uses
`tasks/get`, fresh JSON-RPC ID and per-request Tasks capability, with
`Mcp-Name` derived from the bound task ID. The backend rechecks the current
configuration, enforces the server's polling interval (minimum one second),
a 20-second request deadline, at most 120 polls and a five-minute local
tracking lifetime. Server TTL can shorten the local window, measured from
receipt; the server remains authoritative for its own creation-based TTL.
Only a terminal completed result is exposed; tool-level isError remains
part of that result. An invalid response or communication failure stops
tracking, not re-execution. The server task ID and raw status/error messages
are not included in the tracking DTO.

The UI polls while working, pauses for unsupported input requests, and
allows an explicit `tasks/cancel` request or local stop-tracking action.
Cancellation acknowledgement is not evidence of actual termination.
Expiry, refresh, configuration edits or leaving the manager can detach
local tracking without stopping remote work. No background server retry,
subscription, task input update, durable storage/restart recovery, stdio or
remote authenticated Tasks support is claimed. These are separate increments.

Four core HTTP contract tests and three UI tests cover extension negotiation,
routing headers, polling limits, terminal result/error/cancel handling,
configuration drift, input isolation, and user approval/cancellation UX.
The tests use isolated mock HTTP endpoints and Tauri IPC mocks. Actual
published SDK Tasks interoperability and native WebView E2E are not yet
verified. See the [Tasks extension specification](https://tasks.extensions.modelcontextprotocol.io/specification/2026-07-28/tasks).

## Wave 6: bounded form elicitation for Tasks (development)

An additional per-call opt-in enables form elicitation during a local
HTTP task. The client advertises `elicitation: {form:{}}` only for that
approved task path. URL mode, sampling, roots and automatic answers are
not enabled. MRTR before task creation remains complete/state-only via
its separate manual flow; initial form requests on the Tasks path are
refused, not retried.

The shared Rust FormBatch policy accepts up to four flat forms with up to
12 properties each. Supported field types are string (including simple
enum and length constraints), finite number, integer and boolean.
Required fields, bounds, types and exact IDs are checked; unknown schema
keywords, nested structures, format constraints, array/oneOf/anyOf enums
and URL requests are refused. This is a deliberate subset of the form
mode specification, not general JSON Schema support. Obvious credential
field names and descriptions are rejected heuristically; this cannot
establish that every server request is harmless. No default or personal
data is filled automatically. The UI identifies the server and tool,
shows the request and schema, requires an explicit accept/decline/cancel
for each form, and warns against providing secrets. Content is edited
as a reviewed JSON object in this developer-oriented first UI.

A valid form answer is sent only as `tasks/update` with the bound task ID,
correct routing headers and the server-issued outstanding request IDs.
The backend validates the exact original schema before network I/O.
Local validation failure preserves the task and permits correction; a
network error or uncertain acknowledgement never authorizes replay. The
InputLedger retains bounded hashes of answered requests, not response
content. It consumes each ID before sending and rejects changed meaning
for already seen IDs. Repeated old snapshots after ACK are skipped while
polling continues; a mixed snapshot exposes only new outstanding forms.
Tracking remains capped at 32 lifetime input IDs, 120 polls and five
minutes. Nothing is persisted. Agent and ordinary complete-only calls
remain unchanged.

Tests: six shared policy/ledger tests, five Tasks HTTP contract tests
(including eventual consistency after update), and a Desktop IPC test
covering explicit opt-in, correction after local validation failure, and
submission. No external SDK Tasks or native WebView form acceptance yet.

References: [Elicitation](https://modelcontextprotocol.io/specification/2026-07-28/client/elicitation),
[MRTR](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/mrtr),
[Tasks update](https://tasks.extensions.modelcontextprotocol.io/specification/2026-07-28/tasks#task-update-requests).
