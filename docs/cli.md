# CLI reference (`what-is-this`)

Source of truth: `crates/wit-cli/src/cli.rs` and `crates/wit-cli/src/commands/`.
Verified against `--help` output and the code at v0.1.1.

Global option (every command): `--config <FILE>` — use this config file instead of
discovery. Precedence: `--config <FILE>` > `WIT_CONFIG_DIR` (`<dir>/config.toml`,
cache in `<dir>/cache`) > platform config/cache dirs
(Windows `%APPDATA%\LV24\WhatIsThis`, cache `%LOCALAPPDATA%\LV24\WhatIsThis`).
Stdout carries results only; diagnostics and warnings go to stderr.
Commands that print secrets never do — only key *state* (`keyring`, `env:NAME`,
`missing`, `none`, `keyring (unavailable)`).

## Exit codes

| Code | Meaning | Source |
|---|---|---|
| `0` | success | — |
| `2` | usage error (bad flags, missing args) | clap |
| `3` | config or selection/context input error, unknown provider, no usable config, missing or inaccessible selected path | `WitError::Config`, `WitError::Context`, `WitError::NoProvider` |
| `4` | secret/key or provider/network failure | `WitError::Secret`, `WitError::Provider` |
| `5` | no usable context (an empty or fully pruned directory, or a selection of only directly selected files that are all skipped) | `WitError::NoUsableContext` |
| `1` | anything else (I/O, JSON, unexpected) | — |

Verified: `ask` without `-q` exits `2`; `setup --preset bogus` exits `3`;
`providers models` against a dead endpoint exits `4`; `ask` over an only-secrets
selection or an empty directory exits `5`; a missing or inaccessible `ask` path
exits `3`.

## `setup` — provider setup wizard

```
what-is-this setup [--preset ID --provider ID --model MODEL --base-url URL
  --key-env VAR | --api-key-stdin] [--skip-verify] [--no-menu]
  [--allow-insecure-http]
```

- No flags: interactive TUI (preset list with `(local)` badges, provider-id prompt,
  base-URL prompt, key prompt for non-local presets, model picker from the live list).
  Leaving the key empty saves the provider without a key and asks for the model id
  manually, so a hosted setup can be completed and the key added later.
- Any flag switches to **non-interactive** mode, which requires `--preset` and
  `--provider` (exit `3` otherwise) plus `--model` (exit `3` when missing).
- `--base-url <URL>`: override the preset's base URL. Required for `custom`
  (its preset URL is empty; exit `3` when the result is blank).
- `--key-env <VAR>`: record `api_key = "env:VAR"` without touching the keychain.
- `--api-key-stdin`: read one line from stdin into the OS keychain.
  Conflicts with `--key-env` (clap usage error, exit `2`).
- `--skip-verify`: skip the model-list network check. Requires `--model`
  (clap usage error, exit `2` otherwise). Without it, the configured model is
  checked against the live list; a model missing from the list keeps the value
  with a stderr warning (registries may filter).
- `--no-menu`: skip refreshing the secret-free menu cache.
- `--allow-insecure-http`: record `allow_insecure_http = true` so a plain-`http`
  `base_url` to a non-loopback host validates. Non-interactive only (the
  interactive wizard never sets it); trusted private networks only — prefer
  HTTPS, and never use it for a provider reached over the public internet.
- Writes only the **user** layer (a project overlay is never promoted into it),
  sets `default_provider` only when the user layer leaves it empty, validates
  before saving, and rolls back when a project overlay makes the merged result
  invalid. A keychain failure is a stderr warning with an env-key hint, never fatal.
- Stdout is exactly two lines: `Saved provider "id" (model "m") to <path>` and
  `` Next: run `what-is-this doctor` to verify the setup ``.

Examples:

```sh
what-is-this setup
what-is-this setup --preset ollama --provider ollama --model qwen3:8b --skip-verify
export OPENAI_API_KEY=<your-key>
what-is-this setup --preset openai --provider openai --model gpt-4o --key-env OPENAI_API_KEY --skip-verify
echo <your-key> | what-is-this setup --preset openai --provider openai --model gpt-4o --api-key-stdin
```

## `config` — inspect and modify the user config

```
what-is-this config path
what-is-this config show
what-is-this config get <dotted-key>
what-is-this config set <dotted-key> <VALUE>
what-is-this config validate
what-is-this config edit
```

- `path`: print the user config file path. Never loads or validates — works on
  broken setups.
- `show`: print the resolved (merged: user file + project overlay + defaults)
  config as TOML. Does **not** validate (so a broken config can still be inspected);
  TOML parse errors still fail. When a project overlay is in effect, a sanitized
  `# project overlay: <path>` comment is printed first so the merged values can be
  traced.
- `get <key>`: print one dotted key (`context.max_files`, `providers.openai.model`).
  Scalars print unquoted (`500`, `qwen3:8b`); tables/arrays print as a TOML fragment.
  No validation; unknown keys exit `3`.
- `set <key> <VALUE>`: edit the user file preserving comments/formatting
  (`toml_edit`), parsing the value as a TOML scalar (integer, float, bool, quoted
  string) when it round-trips exactly, else a plain string. Validates before writing
  (exit `3` on failure), writes atomically, re-verifies the merged config when a
  project overlay is in effect (rolling back the user file on failure), and refreshes
  the menu cache (a cache failure warns on stderr instead of failing). With an overlay
  in effect, a `warn:` line notes that the overlay may shadow the edited key (exit
  stays `0`).
- `validate`: validate the merged config. Prints
  `config is valid: <path>`; exits `3` with a reason when invalid.
- `edit`: open the user file in `$VISUAL`/`$EDITOR` (`notepad.exe` on Windows).
  Best-effort; prints nothing on success. Exits `3` when no editor is configured.

**Project overlay boundary.** `.what-is-this.toml` may set `default_provider` (an
existing provider) and, for an existing provider, `label`, `model`, `context_window`
and `max_output_tokens`. It may not set `kind`, `base_url`, `headers` or `api_key`,
and it may not define new providers. Context values may only tighten:
`max_file_bytes`, `max_total_bytes`, `max_files` and `max_context_tokens` can be
lowered but not raised; `follow_symlinks` may only stay `false`; `skip_secret_files`
and `use_gitignore` may only stay `true`; `extra_ignore` adds entries. A repository
file cannot redirect a key or relax secret/symlink protections.

Examples:

```sh
what-is-this config path
what-is-this config show
what-is-this config get providers.ollama.model
what-is-this config set context.max_files 500
what-is-this config set ui.locale ru
what-is-this config validate
```

## `providers` — inspect providers and cached model lists

```
what-is-this providers list
what-is-this providers models <ID> [--refresh]
what-is-this providers test <ID> [--chat]
```

- `list`: fixed-width table `id  kind  label  model  key` (validates first, so a
  broken config exits `3`). Key column shows state only, never values. A keychain
  failure shows `keyring (unavailable)` and never fails the command.
- `models <ID> [--refresh]`: print one cached model id per line. Cache first; a live
  fetch on miss/expiry, `--refresh` forces it (fetches time out after 15 s). A forced
  fetch failure exits `4`; without `--refresh`, a stale cached entry may be returned
  instead.
- `test <ID> [--chat]`: without `--chat`, fetch the model list and print
  `ok: provider "id" reachable (N models)`. With `--chat`, send
  `Reply with exactly: OK` (`max_output_tokens = 8`) and print the answer.
  A cloud provider with no key exits `4`
  (`` no API key for provider "id"; store one with `what-is-this setup` ``);
  local (loopback base URL) providers proceed keyless.

Examples:

```sh
what-is-this providers list
what-is-this providers models ollama
what-is-this providers models openai --refresh
what-is-this providers test ollama
what-is-this providers test openai --chat
```

## `doctor` — configuration, key and reachability checks

```
what-is-this doctor [--network]
```

Prints `ok:`/`warn:`/`fail:` lines, in order:

1. Config file presence (parsing already proven by the load; missing file is `warn`,
   defaults apply).
2. Project overlay: `ok: project overlay active: <path>` when a `.what-is-this.toml`
   was merged, else `ok: no project overlay`.
3. At least one provider (`fail` + count when none).
4. Default provider resolution (`fail` when several providers and no default).
5. Per provider: key state — `ok` with source, `ok: local server, no key needed`
   for loopback base URLs, `fail` for a missing cloud key, `warn` when the keychain
   itself is unavailable.
6. Keychain reachability probe (`warn` when unavailable, with an env-key hint).
7. Shell menu state on Windows (`ok`/`warn` for installed, top-level, fallback and
   cache presence); `ok: shell menu not applicable on this platform` elsewhere.
   Informational only — it never changes the exit code.
8. With `--network`: per-provider model-list fetch (`fail: … unreachable` each).
   Providers already known keyless are skipped without a fetch (their `fail` from
   step 5 stands); local providers still attempt the fetch.

Exit `0` when usable. Check failures (no providers, no default, missing keys) exit
`3`; only `--network` fetch failures exit `4`. Usage:

```sh
what-is-this doctor
what-is-this doctor --network
```

## `ask` — one-shot question over selected paths

```
what-is-this ask -q <QUESTION> [--provider ID] [--model MODEL] [--json] [PATH]...
```

At least one `PATH` is required (clap usage error, exit `2` when missing). A
missing or inaccessible selected path, and other selection/context input errors,
exit `3`; a selection with no usable content still exits `5`. Provider resolution:
`--provider` or `default_provider`, else the single configured provider;
ambiguous/dangling exits `3`. A cloud provider with no key exits `4`; loopback
providers proceed keyless. Context is built with `walk` + `assemble` (secret-looking
and binary files skipped with reasons, budgets applied; `.gitignore` and `.ignore` are
honoured unless `use_gitignore = false`). An empty (or fully pruned) directory, or a
selection of only directly selected files that are all skipped, exits `5` without
touching the network. A directory that lists entries — even skipped ones — still
answers from its tree and skip reasons; a selection that is only truncated still
answers.

- Plain mode: streams answer deltas to stdout (flushed), then a final newline.
  When the assembled context has skipped or truncated items, exactly one stderr line
  is printed before streaming:
  `warn: context: N included, M truncated, K skipped (reason count, ...); use --json for per-file details`.
  Stdout stays answer-only; `--json` prints no warning and carries the per-file
  details. Errors after partial output go to stderr; the exit code still reflects the
  failure.
- Provider transport: 10 s connect timeout, 120 s idle read timeout (a stalled
  stream fails instead of hanging), no transport total timeout; the CLI aborts a
  collected stream after 30 minutes as an outer backstop. A cross-origin redirect is
  refused, so keys and custom headers are never forwarded; response and stream sizes
  stay capped.
- `--json`: prints exactly one JSON object, one line:

```jsonc
{
  "version": 1,
  "provider": "ollama",
  "model": "qwen3:8b",
  "answer": "…",
  "usage": {"input_tokens": 120, "output_tokens": 45},  // nulls when unreported
  "context": {
    "files": [{"path": "a.txt", "bytes": 3, "included_bytes": 3, "status": "included"}],
    "total_bytes": 1200,
    "estimated_tokens": 400,
    "truncated": false
  }
}
```

`context` is a summary only: per-file accounting with **root-relative** paths
(unique across the selection; a multi-root selection qualifies each with a short root
label, never absolute), byte/token totals and the truncation flag. The assembled
prompt text is never serialized.

Examples:

```sh
what-is-this ask -q "What does this project do?" .
what-is-this ask -q "Where is retry logic?" src/ --provider openai
what-is-this ask -q "Summarize" . --json > answer.json
```

## `open` — hand files to the desktop app

```
what-is-this open [--provider ID] [--settings] [--request-stdin] [PATH]...
```

- Chat mode (`open [PATH]...`): at least one `PATH` is required (clap usage
  error, exit `2` when missing). Missing paths exit `3`; stored paths are
  always absolute. `--provider <ID>` selects the provider for the chat.
- `--settings`: open the Settings view instead of starting a chat (no paths
  needed).
- `--request-stdin`: read a complete `LaunchRequest` JSON document (version 1,
  max 256 KiB) from stdin and hand it over verbatim. Conflicts with `PATH`,
  `--provider` and `--settings` (clap usage error, exit `2`); a malformed or
  invalid document exits `3`.
- The request is written to `%TEMP%\what-is-this\<id>.json` (secret-free,
  ≤ 256 KiB) and the GUI is spawned detached as
  `<gui> --request-file <path>` with no console window. Nothing is printed on
  success.
- GUI discovery: `WIT_GUI_PATH` > registry
  `HKCU\Software\LV24\WhatIsThis\GuiPath` > `WhatIsThis.exe` next to the CLI.
  When the GUI cannot be found or launched, the request file is removed and
  the command exits `3` with an install hint
  (`` install the desktop app (`what-is-this menu install`) ``). The GUI
  deletes the request file after reading it; a failed launch never leaves one
  behind.

Examples:

```sh
what-is-this open src/main.rs
what-is-this open --provider ollama src/ Cargo.toml
what-is-this open --settings
echo '{"version":1,"provider":null,"paths":[],"settings":true,"setup":false}' | what-is-this open --request-stdin
```

## `mcp` — serve the MCP server over stdio

```
what-is-this mcp
```

Loads the layered config, validates it (fail fast, exit `3`), then serves the four
tools over stdio until the client disconnects. Stdout carries only JSON-RPC;
diagnostics go to stderr. No update check or other stdout output runs in this mode.
The standalone `what-is-this-mcp [--config <FILE>]` binary serves the same tools
(usage on `--help`, printed to stderr, exit `0`).

## `update` — check, apply or roll back a release

```
what-is-this update [--check | --yes | --rollback] [--channel stable|beta]
```

- Plain `update` and `update --check` report only and never download:
  `current:`, `channel:`, then `update available: X (channel)` plus a hint to run
  `what-is-this update --yes`, or `up to date: X (channel)`. Exit `0` in both
  cases. A release newer than the running build that cannot be verified (no
  `release.json`, unsigned, tampered, missing the `cli` asset for this platform)
  is an error, not "up to date", even when an older valid release exists.
- `--yes` downloads the platform CLI archive, verifies the SHA-256 from the
  signed manifest, unpacks it and atomically replaces the binaries next to the
  running executable. stdout adds `downloaded:`, one `applied:` line per file
  and `update applied: X (restart running instances to use it)`. The replaced
  files stay as `<name>.previous`.
  The CLI applies this archive in-process; it does not spawn the desktop
  `wit-update-helper.exe`. A file held by a long-lived process (for example a
  running `what-is-this-mcp.exe`) can therefore fail the apply: the current
  build is restored and the command exits `1` (local I/O). On a desktop install
  use the app's update banner, which uses the detached helper and updates the
  GUI bundle.
- `--rollback` restores every `<name>.previous` file next to the running
  executable and keeps the backups for retries. It is local-only and does not
  contact GitHub or verify a manifest. It takes the same per-install `apply.lock`
  as `--yes`.
- `--channel` overrides `[update] channel`. `--check`, `--yes` and
  `--rollback` are mutually exclusive (clap usage error, exit `2`).
- Apply and rollback are serialised by `apply.lock` next to the installed
  binaries (not in the staging directory, so different `WIT_UPDATE_DIR` values
  still share it). A second updater while the lock is held fails fast with
  `update: another update is already being applied in <install dir>`; a lock
  older than 6 hours is treated as abandoned and taken over once.
- Exit codes: `3` for a missing/untrusted key, an invalid or tampered
  manifest, a checksum mismatch, a missing `cli` asset for this platform, an
  unknown channel, a release that requires a newer config schema
  (`min_config_version`) when applying, the per-install apply lock being held by
  another updater, or no `.previous` files to roll back to; `4` for GitHub
  transport failures (offline, rate limit, HTTP error); `1` for local I/O. A
  successful check that finds an update (without `--yes`) still exits `0`.
- This build embeds the release public key in `TRUSTED_RELEASE_KEYS`; checks
  and applies trust only manifests signed by an embedded key. See
  `docs/release-signing.md`.
- The background check runs before ordinary commands (`setup`, `config`,
  `providers`, `doctor`, `ask`) at most once per 24 h, with a 3 s timeout, a
  30 min backoff after a failure, a single-flight lock shared with the GUI, and
  state in `<updates>/last-check.json`. It only prints one stderr line per new
  version (`note: update X available; ...`), never changes stdout or the exit
  code, and never runs for `mcp`, `update`, `menu` or `open`. Disable it with
  truthy `WIT_NO_UPDATE` or `[update] check = false`; an explicit `update` still
  runs.

## Environment variables

Besides the global `--config <FILE>` flag (not an environment variable), the process
reads:

| Variable | Effect |
|---|---|
| `WIT_CONFIG_DIR` | Config root: `<dir>/config.toml`, cache in `<dir>/cache`. Empty/unset → platform discovery. |
| `WIT_KEYRING_DISABLED` | Truthy (`1`/`true`/`yes`/`on`, any case) disables OS-keychain access: reads resolve to "no key" / `keyring (unavailable)`, and `setup --api-key-stdin` refuses to store a key. **Test/CI seam, not a user feature** — never set in production. |
| `WIT_GUI_PATH` | GUI executable for `open`: overrides registry discovery (`HKCU\Software\LV24\WhatIsThis\GuiPath`) and the `WhatIsThis.exe`-next-to-the-CLI fallback. **Test/portable seam** — points at the installed desktop app in production. |
| `WIT_NO_UPDATE` | Truthy (`1`/`true`/`yes`/`on`) suppresses the daily notify-only update check; an explicit `update` still runs. |
| `WIT_UPDATE_DIR` | Staging directory for updates (default: `%LOCALAPPDATA%\LV24\WhatIsThis\updates` on Windows, `~/Library/Caches/by.lv24.what-is-this/updates` on macOS, `$XDG_CACHE_HOME/what-is-this/updates` elsewhere). Holds `last-check.json`, the check lock and only the applied artifact; the `apply.lock` lives next to the installed binaries. |
| `WIT_GITHUB_TOKEN` / `GITHUB_TOKEN` / `GH_TOKEN` | GitHub API token for update checks, in that order of precedence, then the `github/token` keychain entry. Never printed. |
| `WIT_UPDATE_REPO` / `WIT_UPDATE_API_BASE` | Override the release repository / API root. **Test and maintainer seams**; plain HTTP is accepted only for loopback hosts. |

## Offline context inspection (Wave 5)

Inspect the actual per-file accounting before making a provider request:

    what-is-this context preview ./src
    what-is-this context preview --provider ollama -q "parser" ./src
    what-is-this ask --relevant -q "Explain the parser" ./src

Preview emits exactly one JSON object with files, tree, total_bytes,
estimated_tokens and truncated. It does not resolve API keys or contact a
provider, even when a provider is selected to apply its context window.
The optional question ranks paths locally; the ask flag opts into the same
ranking. Default ask behavior remains unchanged. Ranking is a filename/path
heuristic, not semantic retrieval; all privacy filters and budgets still apply.


## Local server discovery (Wave 5)

    what-is-this providers discover

Returns a JSON array for the built-in loopback endpoints (Ollama 11434,
LM Studio 1234, vLLM 8000 and llama.cpp 8080). No configuration is loaded,
no keys are resolved and no provider is created. All four probes use a
two-second deadline, no proxies or redirects, and no chat requests. Status
reports whether the model-list endpoint responded with a compatible list;
it does not identify the server software or verify generation support.


## Versioned NDJSON streaming

    what-is-this ask --ndjson -q "Explain the parser" ./src

Stdout contains a version 1 start record with provider/model/context
metadata, ordered delta records containing answer text, and a done record
with usage after a successful stream. Every record is flushed. The final
record does not repeat the accumulated answer. Neither reasoning nor full
file bodies are serialized as metadata. As with plain streaming, a provider
can quote file contents in the generated answer.

A failed stream exits nonzero and writes its diagnostic to stderr; if
start/delta records were already emitted, they remain readable but there
is no done record. --ndjson and --json are mutually exclusive. Offline
context preview, local discovery and NDJSON skip the daily update notifier.
Questions are nonblank and limited to 64 KiB UTF-8; a known provider
window is checked against the complete estimated opening messages.


## Local content relevance and shell completions

    what-is-this ask --content-relevant -q "parser" ./src
    what-is-this context preview --content-relevant -q "parser" ./src
    what-is-this completions powershell
    what-is-this completions bash

Content relevance is opt-in, mutually exclusive with path-only ask
--relevant. It combines path matches with local token overlap in bounded
file prefixes, prioritizing directly selected files. Up to 256 candidates
and up to 128 KiB per candidate are inspected, with an 8 MiB aggregate cap. The preview never emits file
bodies; no embeddings or network service are used. Unscanned files retain
path-only scores.

The completion command emits a script for bash, elvish, fish, powershell,
or zsh from the CLI grammar. It does not load config or contact a provider
or update server. Review the generated script before adding it to your
shell profile; the command does not install it automatically.


## Interactive chat (in-memory)

    what-is-this chat --provider lm-studio ./src

Each UTF-8 input line is a question, with :reset clearing the transcript and
:quit exiting. The selected context remains a snapshot until the process
exits. Responses stream as plain text. Completed turns are retained up to
64 turns and 4 MiB of history, then oldest pairs are evicted. Each request
uses the existing estimated provider window and output reserve. One
provider client is reused for all turns. Failures exit nonzero; no hidden
retry, model fallback, transcript persistence or automatic update query.


## Explicit local semantic and tokenizer modes

    what-is-this ask --embedding-provider local-embedding -q "authentication" ./src
    what-is-this ask --provider llama-cpp --local-tokenizer -q "Explain this" ./src
    what-is-this chat --provider llama-cpp --local-tokenizer --compact-history ./src

Embedding mode sends the question and bounded prefixes from up to 32
non-direct candidate files to the explicitly selected configured embedding
provider. It requires a keyless/headerless OpenAI-compatible literal
loopback /v1 endpoint, secret filtering enabled and symlink following
disabled. No cloud embeddings, proxies, redirects or automatic fallback.
The selected embedding server is trusted with those excerpts; it can
retain them independently of this application. Default preview stays offline.

Local-tokenizer mode requires the selected chat provider to be keyless and
headerless on literal loopback /v1, one matching listed model, known
context window, and llama.cpp-compatible apply-template/tokenize endpoints.
It checks measured server tokens plus output reserve before generation,
and requests streaming usage. The initial file assembly still uses the
existing estimate. Changing model/template or hidden server framing can
change actual generation usage.

Compact history is optional in chat; complete recent turns stay intact,
older excerpts are marked, and the stored in-memory transcript is unchanged.
With no known context window it does not compact.
