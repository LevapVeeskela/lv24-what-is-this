# MCP host (next release, stage 1)

The Desktop integrations page is an MCP client. It is independent of the
existing wit-mcp server used by external assistants.

The four default cards are available without installing or launching anything:

| ID | Executable/package | Default arguments |
|---|---|---|
| lv24-brain | brain on PATH | mcp --read-only |
| lv24-diagram | installed lv24-diagram npm package via node | mcp |
| filesystem | installed @modelcontextprotocol/server-filesystem | explicit absolute non-root directories required |
| web-search | installed @brave/brave-search-mcp-server | BRAVE_API_KEY environment reference required |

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
