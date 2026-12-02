# MCP reference (`what-is-this mcp`, `what-is-this-mcp`)

Source of truth: `crates/wit-mcp/src/server.rs` and `crates/wit-mcp/src/tools.rs`.
Verified against the code at v0.1.0.

Two entry points serve the same four tools:

- `what-is-this mcp` — subcommand of the CLI (accepts the global `--config <FILE>`).
- `what-is-this-mcp [--config <FILE>]` — standalone binary; `--config=<FILE>` also
  accepted; `--help`/`-h` prints `usage: what-is-this-mcp [--config <FILE>]` to
  stderr and exits `0`; any other argument exits `1`.

Both load the layered config (`--config` > `WIT_CONFIG_DIR` > platform dirs; a project
overlay is merged on top of the chosen base file) and validate it before serving. The
project overlay may only tighten context budgets and override an existing provider's
label, model, context window and max output tokens; it cannot add or re-point providers
or relax secret/symlink rules (see `docs/cli.md`). The `mcp` subcommand fails fast with
exit `3` on an invalid config; the standalone binary reports argument, config and startup
errors with exit `1` (usage/`--help` exits `0`).
Transport is stdio: **stdout carries only JSON-RPC**; all diagnostics and
logs go to stderr. Malformed or missing tool parameters are rejected before the
handler runs and come back as a tool-level error result (`isError: true`, message
`failed to deserialize parameters: …`); unknown tools and protocol violations remain
JSON-RPC errors. Tool-level failures (unknown provider, missing key, network error,
missing path, no usable context) surface as `isError` results (`Err(String)`), never as
crashes.

Config validation happens once at startup; there is no config or key mutation through
MCP in v1. Keys are resolved in memory only to call the provider; tools expose key
*presence* (`has_key`), never values.

## Tools

### `wit_ask` — answer a question over the selected paths

Input:

```json
{"paths": ["src", "Cargo.toml"], "question": "What does this do?",
 "provider": "ollama", "model": "qwen3:8b"}
```

- `paths` (required): files or directories, same selection semantics as `ask`.
- `question` (required).
- `provider` (optional): provider id; defaults to the configured default provider
  (or the single configured provider).
- `model` (optional): defaults to the provider's configured model.

Output: one JSON string as the single text content of the result:

```json
{"answer": "…", "provider": "ollama", "model": "qwen3:8b",
 "usage": {"input_tokens": 120, "output_tokens": 45},
 "context": {"files": [{"path": "src/main.rs", "bytes": 400, "included_bytes": 400, "status": "included"}],
             "total_bytes": 1200, "estimated_tokens": 400, "truncated": false}}
```

`context` is a **summary**, never the assembled file contents: per-file accounting
(`path` is a root-relative path with `/` separators, unique across the selection; a
multi-root selection qualifies each path with a short root label, never absolute;
`bytes`, `included_bytes`, `status`), byte/token totals and the truncation flag.
`status` is `"included"`,
`"truncated"`, or `{"skipped": "<reason>"}` with reasons `binary`, `too_large`,
`secret`, `ignored`, `symlink`, `unreadable`, `budget`, `too_many_files`.
`usage` token fields are `null` when the provider does not report them.
Key behavior mirrors `ask`: unknown provider → error; cloud provider without a key
→ error naming `` what-is-this setup ``; loopback (local) providers proceed keyless;
a broken keychain degrades to "no key".

### `wit_list_providers` — list configured providers and key state

Input: none (`{}`).

Output: a JSON array, sorted by provider id:

```json
[{"id": "ollama", "kind": "openai_compat", "label": "Ollama",
  "default_model": "qwen3:8b", "has_key": false, "local": true}]
```

- `kind`: `openai_compat`, `anthropic` or `gemini`.
- `default_model`: the provider's configured model.
- `has_key`: presence only — never a value. A broken keychain reports `false`,
  never an error.
- `local`: `true` for loopback base URLs (`localhost`, `127.0.0.1`, `::1`;
  plain `http` is only valid for those hosts).

### `wit_list_models` — list model ids for one provider

Input:

```json
{"provider": "ollama", "refresh": false}
```

- `provider` (required): provider id.
- `refresh` (optional, default `false`): ignore the cache and refetch.

Output: a JSON array of model-id strings: `["qwen3:8b", "llama3.1:8b"]`.

Cache first (`models-cache.json`, 24 h TTL), live fetch on miss/expiry or `refresh`.
A broken keychain does not hard-fail the listing — the fetch proceeds without a key.
With `refresh: true` a fetch failure is a tool error; without it, a stale cache entry
may be returned. **This is the only tool with a filesystem side
effect**: on a successful network fetch the provider's cache entry is rewritten
(best-effort; a write failure still returns the fresh models).

### `wit_context_preview` — preview the context without asking

Input:

```json
{"paths": ["src", "Cargo.toml"]}
```

Output: one JSON object — per-file include/skip reasons plus the tree, byte/token
totals and the truncation flag. `path` values and tree entries are root-relative and
unique across the selection (a multi-root selection qualifies each with a short root
label; never absolute). Never file contents:

```json
{"files": [{"path": ".env", "bytes": 30, "included_bytes": 0, "status": {"skipped": "secret"}}],
 "tree": "…", "total_bytes": 1200, "estimated_tokens": 400, "truncated": false}
```

Provider-independent: no context-window budget, only the byte caps.

Implementation note: the path-attribution contract is fixed; the full preview
manifest/root list and MCP path caps are wired in the MCP integration wave (wave 2).

## Client configuration

Config discovery is the same as the CLI: either pass the config explicitly or let
the server use `WIT_CONFIG_DIR`/platform dirs plus the project overlay of the
server's working directory. The standalone binary accepts only `--config <FILE>`.

Claude Code:

```json
{"mcpServers":{"what-is-this":{"command":"C:\\path\\to\\what-is-this.exe","args":["mcp"]}}}
```

Claude Desktop (`claude_desktop_config.json`): same `mcpServers` object.

OpenCode (`opencode.json`):

```json
{"mcp":{"what-is-this":{"type":"local","command":["C:\\path\\to\\what-is-this.exe","mcp"]}}}
```

Codex (`config.toml`):

```toml
[mcp_servers.what-is-this]
command = "C:\\path\\to\\what-is-this.exe"
args = ["mcp"]
```

On macOS/Linux use the forward-slash binary path. For the standalone server,
replace `args` with `["--config", "C:\\path\\to\\config.toml"]` and the command
with `what-is-this-mcp`. The server must be able to read the config file, the model
cache and (for `keyring` keys) the OS keychain as the user it runs as; env-key
providers need their variables in the server process environment.

## Notes

- Read-only, except the `wit_list_models` cache rewrite on successful fetch.
  Only `menu-cache.json` (written by CLI `setup`/`config set`, schema version 1)
  and `models-cache.json` are ever written; no config, key or history writes.
- Provider calls use the shared transport: 10 s connect timeout, 120 s idle read
  timeout, no total timeout for long streams; a cross-origin redirect is refused,
  so keys and custom headers are never forwarded.
- `WIT_KEYRING_DISABLED` (truthy: `1`/`true`/`yes`/`on`) disables keychain access:
  a test/CI seam, never for production.
