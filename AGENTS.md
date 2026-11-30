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
```

All four must pass. No `unsafe` code (`unsafe_code = "deny"`).

## Commits

- Conventional Commits (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `chore:`).

## Scope boundaries

- The desktop app, the Windows shell (Explorer context menu) and the updater are separate plans. Do not mix them into core/CLI/MCP tasks.
- MCP stdout is protocol-only; all diagnostics and logs go to stderr.
