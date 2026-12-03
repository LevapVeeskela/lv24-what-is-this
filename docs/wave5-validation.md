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


## Stage 3: bounded file classification and local context editing

Same-process controlled Windows debug benchmark, 2,560 small Rust files in
20 directories, three runs per implementation with alternating order:

    cargo test -p wit-core --lib --offline parallel_classification_benchmark -- --ignored --nocapture

| Metric | Median |
|---|---:|
| Sequential classification + walk | 884,975 us |
| Bounded parallel classification + walk | 650,539 us |
| Elapsed-time reduction | 26.49% |
| Relative speedup | 1.36x |

The reference and parallel results matched exactly on every run. This is a
warm-filesystem synthetic fixture, not a cold-cache or end-to-end LLM benchmark.
At most three auxiliary workers are leased process-wide; batches contain at
most 128 candidates. The caller performs classification too. Cancellation
is cooperative and waits for the current batch to join.

The extra-ignore matcher cache is keyed by the entire pattern vector, is
single-slot and process-local, and retains no file bodies, mtimes or file
classification. Immutable secret matchers are compiled once. Changed files
are classified/read again when a context is refreshed. A prepared desktop
bundle remains a session snapshot, not a live index.

Desktop context-edit tests cover native-event payload handling through mocked
Tauri events, duplicate roots, removing roots, clearing, transactional errors,
stale replies, revision validation, refreshed file contents and config-driven
invalidation. No actual Explorer drag/drop or native WebView smoke is claimed.
Full incremental content indexing is deferred pending a trustworthy
invalidation contract; metadata-only reuse is explicitly rejected.


## Stage 4: provider and machine-interface hardening

Release boundary: the published v0.1.1 tag remains the wave-3 baseline
(2f3541b); subsequent wave-4/5 changes are development candidates for a
future release. No release/tag mutation belongs to this stage.

New regression coverage: a contended model-list cache lock, nonblank and
bounded questions, estimated full opening-message budget, NDJSON framing
and partial failure, no reasoning in NDJSON, loopback requests with a
configured fake proxy, structured MCP preview and CLI/MCP parity. Offline
preview, loopback discovery and NDJSON no longer run the daily update
notifier.

Remaining index contract: any future persistent or incremental content
index must not trust size or modification time alone. It must key derived
data on verified current bytes, enforce the current ignore/secret policy
before reuse, remove deleted/renamed entries, bound retained memory and
avoid persisting untrusted file bodies by default. The cache should be
measured against cold and warm filesystem baselines, including same-size
replacement and restored-mtime tests. No incremental file-content cache
is introduced by this stage.

Residual security work: race-resistant handle-based filesystem opening,
provider cache identity migration, IPC authorization audit and prompt-
injection defense-in-depth. Name-based secret filtering is not a general
DLP guarantee. Token counts are estimates, not exact tokenizers.


## Stage 5: verified local relevance and machine interfaces

A bounded, process-local or caller-owned ContentIndex re-reads current
prefix bytes and checks SHA-256 before reusing token hashes. Regression
tests cover same-length replacement with restored mtime, rename/deletion,
ignore-rule changes, direct-root priority, bounded candidates and cancellation.
Only the inspected prefix is indexed; content beyond the prefix is not
represented. This saves tokenization work on hits, not filesystem I/O, and
no performance speedup is asserted without a benchmark.

Shared regular-file handle checks narrow final-component races; Unix FIFO
and no-follow tests exercise the actual open helper. Ancestor races and
concurrent file writes remain out of scope. Windows non-follow opens
conservatively reject reparse-point handles.

MCP output schemas and opt-in progress milestones preserve old JSON text.
Stdio regression tests cover token presence/absence, monotonic milestones,
no private fields and failure without completion. CLI uses clap_complete
from the parser command graph to generate five supported shell scripts;
generation is offline and does not mutate shell profiles.


## Stage 6: extended index, cache identity, interactive CLI and UI races

The index now scans up to 128 KiB per candidate and 8 MiB overall, with
2048 distinct token hashes per file. Immutable entries are shared across
snapshots; current bytes are always reread before digest matching. On a
128-file fixture in a Windows debug build (five paired runs):
initial median 172740 us, reused-index median 60025 us (2.88x).
Both scans read equal bytes and produced identical ranking. This is an
index construction comparison on a warm filesystem, not end-to-end or
cold storage performance.

Tests exercise same-id provider endpoint change, unscoped legacy cache
miss, custom-header bypass, multi-turn CLI history/reset and oversized
input, SSE chunk segmentation (1000 seeded streams), large-file ranking,
aggregate scan bounds and completion-before-IPC-reply. Launch requests
reject final-component symlinks/reparse points and special files, and
CLI/MCP selection path bytes are capped in aggregate.

Live generation is blocked in the validation environment: all four
standard loopback model endpoints reported unreachable. No real LLM
generation, native Explorer drag/drop, model-specific exact tokenization,
embedding-based ranking, full ancestor-path race freedom, or full mutation
campaign is claimed. These remain separately tracked acceptance items.


## Stage 7: local inference, compact history and ancestor boundary

Opt-in semantic reranking and local-tokenizer modes are exposed in CLI
and MCP. The core tests cover direct-root protection, secret exclusion,
invalid vector dimensions/index/norm, explicit local trust policy and
exact token-budget boundary. Extractive history retains marked older
excerpts only within the remaining budget. Default requests do not gain
stream_options; local-tokenizer mode explicitly requests usage.

Real smoke: llama-server build 9294, existing Qwen3-1.7B-Q4_K_M GGUF,
CPU-only isolated server and synthetic fixture. Template/tokenize count
14 matched the direct completion prompt_tokens count 14. CLI ask,
interactive chat and MCP wit_ask passed; CLI/MCP usage 126 input and 11
output. Initial smoke exposed missing stream usage; the opt-in fix and
regression test passed on rerun. The harness terminates its own server.

Shared regular-file helper verifies ancestor directories using Unix openat
and Windows pinned non-reparse handles. Launch cleanup uses the same
parent boundary. Parent traversal is rejected in no-follow mode.
Windows is not claimed fully race-free; concurrent reparse mutations,
mount transitions and concurrent writes remain residual risks.

Reproducible opt-in harnesses:
- scripts/wave5_live_smoke.py: existing local model and CLI executable.
- scripts/wave5_native_smoke.py plus PowerShell UIA: actual debug desktop
  WebView2 with isolated synthetic provider and request fixture.
- scripts/wave5_mutations.py: six targeted mutants in a disposable
  git archive, never the working tree. Compiler errors do not count as kills.

The existing local BGE-M3 GGUF was found in the Ollama blob store. A
three-file smoke exposed an equal-weight rank-fusion tie despite cosine
scores 0.337, 0.595, and 0.325 (the second file is relevant). Opt-in
semantic mode now weights lexical:semantic ranks 1:2; the mock regression
covers the exact rank reversal. See scripts/wave5_embedding_smoke.py.
Native WebView2/UIA smoke passed launch, streamed answer and context clear.
The mutation campaign exposed a redundant dimension-mismatch fixture;
its mismatched vector is now nonzero to isolate the dimension guard.
The tokenizer is a server-specific measured count, not a universal
tokenizer guarantee. Native OS drag/drop itself is not covered by UIA.

### Final gate at a6e818b

WINDOWS_FINAL_GATE=0; Linux headless LINUX_FINAL_GATE=0.
The isolated targeted mutation campaign killed all six mutants (6/6).
The real BGE-M3 semantic smoke passed after weighted RRF correction.
Native WebView2 chat and context clear passed. Physical Explorer drag/drop
and full Windows ancestor race freedom remain outside this evidence.

### Release stabilization

Windows contract tests: real junction rejected in no-follow mode, accepted
in explicit follow mode; junction-based request removal cannot delete the
target. A directory handle with attribute-only access did not prevent
rename on Windows. The corrected directory read/list handle with read-only
sharing prevents the tested ancestor rename; no claim of absolute TOCTOU
freedom. Device namespace, named-pipe share, ADS and ambiguous names are
rejected. A wider NT handle-relative design would need a separately
reviewed safe API under the repository's no-unsafe policy.

WebView2 layout regression: all five sizes (640/760/900/1100/1200 CSS px)
passed in each of EN/RU/ZH-CN, including English chat with wide Markdown
and localized welcome. Six real screenshots, including localized heroes,
are stored under docs/screenshots.

### v0.1.2 release-candidate results

WINDOWS_V012_GATE=0 (fmt, Clippy, workspace tests, Cargo Deny);
LINUX_V012_GATE=0 (headless Clippy and workspace tests);
FRONTEND_V012_GATE=0 (frozen offline install, lint, typecheck,
126 tests, production build); NATIVE_V012=0 (fresh 0.1.2 binary,
native chat and context edit). EXPLORER_V012=0 and
EXPLORER_DRAG_E2E=PASS: a real temporary Explorer window supplied a fourth
file via Windows drag/drop to the actual WebView2 app, and the UI context
count changed from three to four. Initial attempts were deliberately
aborted on hit-testing/focus errors; a later cursor-warp attempt did not
deliver native events. The final harness uses validated mouse input and
checks the button state and destination. Run on an interactive desktop:
PowerShell: set WIT_TEST_EXPLORER_DRAG_ONLY=1 in the test process environment
and run node scripts/capture_desktop_docs.mjs. It uses only synthetic files
and refuses unsafe hit targets. Six screenshots and 19 local README
references per language validated. Physical drag proof does not imply
absolute Windows filesystem race freedom. Release download/update smoke
requires the signed public artifact and is distinct from these local gates.
