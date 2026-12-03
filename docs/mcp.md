# MCP reference (`what-is-this mcp`, `what-is-this-mcp`)

Source of truth: `crates/wit-mcp/src/server.rs` and `crates/wit-mcp/src/tools.rs`.
Verified against the code at v0.1.1.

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
exit `3` on an invalid config; the standalone binary reports argument, config, startup,
serve and transport errors with exit `1` (usage/`--help` exits `0`).
Transport is stdio: **stdout carries only JSON-RPC**; all diagnostics and
logs go to stderr. Malformed, missing or unknown tool parameters are rejected
before the handler runs and come back as a tool-level error result (`isError:
true`, message `failed to deserialize parameters: …`); unknown tools and
protocol violations remain JSON-RPC errors. `arguments` must be a JSON object
(or omitted/`null`, which is treated as `{}`): a non-object `arguments` value is
rejected by the transport as a JSON-RPC protocol error, before the tool handler
runs, while object arguments that fail the tool schema are tool-level
`isError` results. Tool-level failures (unknown provider, missing key, network
error, missing path, no usable context) surface as `isError` results
(`Err(String)`), never as crashes.

Every path-taking tool validates its selection before walking or resolving a
provider: at least one path, at most 1000 paths per call, at most 32,768 UTF-8
bytes per path (the same caps as the launch-request contract), no NUL bytes, and
each path must exist as a file, directory or symlink. A missing, empty,
oversized or nonexistent path is a tool error, and its text is escaped to one
line (control, newline and ANSI characters never reach the result raw). A
selection that consists only of directly selected symlinks has no usable context
and returns a `no usable context` tool error; symlinks found inside a selected
directory, or selected alongside a usable root, are listed with `skipped:
symlink`. Repeated spellings of the same root are collapsed after lexical
normalization (first occurrence wins; `.`, `..` and case variants on
Windows/macOS, whose default filesystems are case-insensitive). Relative paths
resolve against the server's working directory, exactly like the CLI.

A serve or transport failure of the `what-is-this mcp` subcommand maps to the
CLI's provider-error class (exit `4`); an invalid config still exits `3` before
serving. The standalone `what-is-this-mcp` binary prints `error: …` to stderr,
writes nothing to stdout and exits `1` for argument, config, startup, serve and
transport failures. Exit `4` is the CLI class for a failed server/provider
transport, not a claim that a provider call was made.

Blocking filesystem traversal, context assembly and keychain work share four
worker permits per MCP process. A cancelled call retains its permit until any
already-started blocking operation finishes; provider HTTP streams do not hold
these permits and are cancelled when their consumer is dropped.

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

The provider stream has a 30-minute total wall-clock cap (the same backstop as the
CLI `ask`), in addition to the shared transport's 120 s idle read timeout. On expiry
the tool returns `provider error: chat stream timed out after 30 minutes`; provider
and transport failures are always `isError` results, never JSON-RPC errors.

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

Output: one JSON object — the selection manifest (`roots`), per-file include/skip
reasons, the tree, byte/token totals and the truncation flag. `path` values and tree
entries are root-relative and unique across the selection (a multi-root selection
qualifies each with a short root label; never absolute). Never file contents:

```json
{"roots": [{"name": "src", "kind": "directory", "files": 12},
           {"name": "shared", "kind": "directory", "files": 3}],
 "files": [{"path": "src/.env", "bytes": 30, "included_bytes": 0, "status": {"skipped": "secret"}}],
 "tree": "…", "total_bytes": 1200, "estimated_tokens": 400, "truncated": false}
```

`roots` is the selection manifest: for each selected root, its display `name` (the
exact label prefixed to that root's `files[].path` entries), `kind` (`file` or
`directory`) and the number of walked files attributed to it. Names are the basename,
parent-qualified when basenames collide, with ` (2)`, ` (3)` on residual collisions;
a directly selected file uses its label alone. The names come from the same manifest
the prompt uses, so every preview path maps back to a root — two roots with the same
relative name stay distinguishable (`rootA/index.ts`, `rootB/index.ts`). A single-root
selection keeps the plain root-relative path. Only that manifest section is read;
file bodies never enter the payload.

Provider-independent: no context-window budget, only the byte caps.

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
  timeout, no transport total timeout; `wit_ask` adds a 30-minute total wall-clock
  backstop. A cross-origin redirect is refused, so keys and custom headers are
  never forwarded.
- `WIT_KEYRING_DISABLED` (truthy: `1`/`true`/`yes`/`on`) disables keychain access:
  a test/CI seam, never for production.

## Trust model

An MCP client that is allowed to start the server is trusted with the same filesystem
access as the user running it: the tools read any file or directory that user can read
(subject to the selection caps and the context skip rules), and `wit_list_models` may
rewrite the models cache. The path caps bound the size of one request, not its scope.
Do not connect an untrusted MCP client; run the server under an account scoped to the
directories it should see. Symlinks are not followed by default, so a link inside a
selected directory cannot widen the selection.

## Wave 5: opt-in relevance and cooperative cancellation

wit_ask accepts optional relevant (boolean, defaults to false). When true,
directly selected text files and paths matching question terms are prioritized
before applying existing caps. The response schema does not change.

Dropping a running tool future signals its blocking worker to stop at
the next cooperative checkpoint. OS calls already in progress may finish.
A cancelled walk or assembly never returns a partial bundle as success.


## Structured results (Wave 5)

Successful wit_ask and wit_context_preview responses include structuredContent
with the same object as the existing JSON text content block. The legacy
text block remains available. Provider/model listing arrays retain their
previous text-block format, and failures retain the tool-error contract.
Question size and estimated opening-window limits match the CLI.


## Content relevance, schemas and progress

wit_ask accepts content_relevant (boolean, default false), mutually exclusive
with relevant. It combines local path and bounded prefix token matches. No
embedding request is issued. Object-shaped ask and preview results advertise
outputSchema and retain both structuredContent and the original JSON text.

A caller can supply _meta.progressToken on tools/call. Preview reports start
and successful completion; ask also reports context prepared before
generation. These are milestones, not token or file counts. Notifications
contain only a token, progress/total and a generic phase description. A
failed request does not emit a success completion. No notification is sent
without a token.


## Opt-in local embeddings and tokenizer

wit_ask accepts embedding_provider (a configured local provider id,
mutually exclusive with relevant and content_relevant) and local_tokenizer
(boolean, default false). These share the CLI safety constraints. Preview
remains offline. No new tool-level response shape or cloud fallback.
See the CLI documentation for explicit trust and byte limits.
