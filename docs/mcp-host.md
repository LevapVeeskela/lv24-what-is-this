# MCP host (next release, stage 1)

The Desktop integrations page is an MCP client. It is independent of the
existing wit-mcp server used by external assistants.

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

Core now implements an opt-in OpenAI-compatible, non-streaming tool round
and a one-turn MCP coordinator. Ordinary streaming chat is unchanged.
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
not supported by this stage. A real model compatibility check remains
necessary.

Validation: four protocol tests passed, and the opt-in Node.js fixture
passed a full model-wire mock + real stdio MCP process cycle: no execution
before approval, stale configuration refused, exactly one tool execution,
result held back until separate approval, final answer after release.
Clippy passed.

Remaining: bind this coordinator to the Desktop chat request lifecycle,
tool selection, approval/review cards and cancellation; verify real
tool-capable models; add Streamable HTTP, integrated file/web tools,
voice input/output, and release integration.

## Stage 3: Desktop agent chat

For OpenAI-compatible providers, use the MCP tools toggle above the
composer. Enable trusted servers in MCP integrations, explicitly probe
each server, and select the desired tools (up to 32 from four servers).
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

Windows validation: 130 frontend tests passed, including approval/review,
request replacement and cancellation. Typecheck, lint, build and Rust
Clippy passed. Native WebView2 used an isolated config, real Node stdio
fixture and deterministic OpenAI-style HTTP fixture: exactly one tool
execution, zero execution before approval, no disclosure until review,
two model requests, final answer. Layout passed at 640/760/900/1200 px.
Screenshots:

- [Approval](screenshots/agent-approval.png)
- [Result review](screenshots/agent-review.png)
- [Final answer](screenshots/agent-answer.png)

Reproduce with the debug GUI binary: set WIT_TEST_AGENT_ONLY=1 and run
node scripts/capture_desktop_docs.mjs on Windows. Uses synthetic data
only. This does not prove real LLM tool-call capability.

Remaining: real model compatibility, real filesystem/search checks,
Streamable HTTP, additional provider adapters, voice STT/TTS and
multilingual release README refresh.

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

The Brave web-search preset is still unverified against a live service:
BRAVE_API_KEY was absent. No key was requested, copied or fabricated.

## Stage 5: voice UI

Opt-in loopback STT and local read-aloud are implemented in Desktop; see
[voice setup and validation](voice.md). Actual Whisper and physical
microphone/voice playback checks remain outstanding. The filesystem package
was installed in a temporary test prefix, not shipped or globally installed.
The search preset requires the user's service/key and remains unverified.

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

Validation: two Core search tests plus real shipped binary stdio MCP
integration test against a synthetic local SearXNG JSON response passed.
No live upstream search results were retrieved; Docker/SearXNG was not
available as a running local service. Brave still requires its API key.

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

Windows opt-in tests used fresh temporary configuration roots:
Filesystem install + discovery (16 tools), Diagram install + discovery
(14 tools), and Brave install + entry-point validation all passed.
Brave was not started or queried without a key. Tests do not establish
a successful public search or a complete package security assessment.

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

Seven protocol tests passed, covering the OpenAI loop, native wire
fixtures, signature preservation, optional Gemini IDs, denial and
call limits. Two live/stdio opt-in tests were not part of this run.
Rust Clippy passed. Actual Anthropic and Gemini production endpoints
have not been exercised; credentials and live model compatibility
are not assumed from fixture success.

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
