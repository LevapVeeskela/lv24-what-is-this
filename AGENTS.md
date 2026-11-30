# AGENTS.md — What Is This?

This repo is open source under `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`).

## Spec first

- The spec in `docs/superpowers/specs/` is the authority. If code and spec disagree, the spec wins — update the code, not the interpretation.
- New features start from a spec section. Do not implement anything the spec does not describe.

## Secrets

- Never commit secrets, API keys, tokens or personal data — not in code, config, logs or tests.
- API keys live in the OS keychain or `env:NAME` references. Tests use fakes, mocks or local fixtures.

## Definition of done

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
pnpm install --frozen-lockfile
pnpm --filter what-is-this-desktop lint
pnpm --filter what-is-this-desktop typecheck
pnpm --filter what-is-this-desktop test
pnpm --filter what-is-this-desktop build
```

All must pass. No `unsafe` code (`unsafe_code = "deny"` — the single exception
is `wit-menu`, the Windows COM DLL, with a scoped `allow` and a comment).

The desktop crate (`what-is-this-desktop`) is Windows-only: CI runs the full
workspace on Windows and `--exclude what-is-this-desktop` on Ubuntu; the
`pnpm` UI checks run on both.

## Commits

- Conventional Commits (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `chore:`).

## Scope boundaries

- The desktop app, the Windows shell (Explorer context menu) and the updater are separate plans. Do not mix them into core/CLI/MCP tasks.
- MCP stdout is protocol-only; all diagnostics and logs go to stderr.
