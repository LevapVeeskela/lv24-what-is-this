# Wave 4 hardening verification

These regressions exercise actual production boundaries using temporary fixtures
and loopback mocks. They require no external LLM, real API key or user files.

| Command | Coverage |
|---|---|
| cargo test -p wit-core --test streaming_contract | Shared SSE framing, partial usage, cancellation of all three adapters before response headers |
| cargo test -p wit-core --test models_cache_contract | Cache TTL/stale behavior, concurrent refreshes, oversized cache |
| cargo test -p wit-cli --test surface_parity | Actual CLI and embedded MCP stdio processes over the same 201-file fixture and mock provider; context/usage/answer parity; secret exclusion |
| cargo test -p wit-mcp | MCP argument validation, stdout purity and bounded blocking work |
| cargo test -p what-is-this-desktop | Prepared context page limits, secret-free DTO, stale revision rejection |
| pnpm --filter what-is-this-desktop test | File-detail pagination, stale responses, localized skip reasons and retry |
| cargo test -p wit-core --test context_load -- --ignored --nocapture | Optional 5,001-file deterministic repository fixture, capped tree and prompt, duplicate selection accounting |

The optional load harness prints measured walk and assembly wall-clock times,
prompt bytes and tree bytes. It does not assert machine-specific timing
thresholds or claim a speedup without a controlled baseline. Every normal test
remains part of the workspace gate. Unix-only filesystem cases run on Linux CI.
