# Wave 5 validation

## Stage 2 (2026-12-03)

Local discovery: four fixed loopback presets; GET only, no credentials,
no configuration writes, no proxy or redirects. Unit tests cover successful,
empty, malformed, auth-required, HTTP error, redirects and oversized responses.
The live Windows discovery smoke returned unreachable for all four endpoints
at the time of the probe. This is not proof that these products are absent.

History projection: a known provider window reserves output/framing tokens,
keeps system context and the latest prompt, and retains a contiguous suffix
of complete exchanges. The estimate is not a model tokenizer. Unknown
windows and stored transcripts remain unchanged. No semantic summarization.

### Attribution benchmark

Command (Windows, debug build, three runs in the same process):

    cargo test -p wit-core --offline --lib indexed_attribution_large_selection_matches_reference -- --ignored --nocapture

Synthetic path metadata only: 1,000 roots and 5,000 file entries. Every
indexed result was compared with the reference scan.

| Metric | Median |
|---|---:|
| Reference scan | 4,577,027 us |
| Indexed lookup | 14,938 us |
| Relative speedup | 306.4x |

This measures only root attribution for a large multi-root selection,
not filesystem traversal, content reads, complete assembly or LLM latency.
No claim is made about cold-cache performance or single-root speedup.
The indexed algorithm rebuilds metadata on each call; it does not persist
or cache file contents.

### Remaining work

- Bounded parallel file classification and controlled filesystem benchmarks.
- Cache invalidation design and incremental indexing.
- Context editing, drag/drop and native Desktop end-to-end smoke.
- Exact tokenization and explicit history compression.
- Broader IPC/security audit; semantic relevance; NDJSON and MCP structured results.
