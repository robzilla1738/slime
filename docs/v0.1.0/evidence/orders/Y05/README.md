# Y05 · Operate a service through failure — Evidence

- Work order: `Y05` (`docs/v0.1.0/work/Y05.md`)
- Branch: `v0.1.0/work/Y05-operate-a-service-through-failure`
- Integration base: `a90e97577aec4b2b6c5d2cb9b7cf468912ec8da6` (`origin/v0.1.0/integration`)
- Runtime C changes: **none** (`runtime amalgamations fresh: 10 files`, `slime-rt-c 4151 / 8000 lines`)
- Dependency/lockfile changes: **none** (`Cargo.toml` / `Cargo.lock` untouched)

## Deliverables

1. **Ordinary Slime operations package (`packages/ops/`):**
   - W3C `traceparent` parser, validator, formatter, and child-span propagation (`parse_traceparent`, `format_traceparent`, `child_span`).
   - Health and readiness state machine (`evaluate_readiness`, `readiness_http_status`, `liveness_http_status`) covering `Starting`, `Ready`, `Degraded`, `Draining`, `Stopping`, and `Failed`.
   - Supervision policy with bounded exponential backoff, deterministic jitter, and crash-loop breaker (`decide_restart`).
   - Typed validated service configuration (`validate_config`), sensitive key classifier (`is_sensitive_key` covering hyphenated and underscored secret names), and bounded per-tenant metric cardinality tracker (`MetricBudget`).
2. **Zero-code-change observability derived from effect recordings (`crates/slime-replay/src/observability.rs`):**
   - Decodes both `SLMRUN02` (`RequestArchive`) and `SLMRNG01` (`CompactRingWriter` / `recover_ring`).
   - Exports OpenTelemetry OTLP/HTTP JSON (`resourceSpans[].scopeSpans[].spans[]`), Prometheus/OpenMetrics text exposition, structured JSONL logs, and Chrome/Perfetto Trace Event Format JSON.
   - Links every slow or failed request to its recording via explicit `recording_ref` (`path`, `request_id`, `trace_id`, `first_seq`, `last_seq`, `reason`).
   - Redacts sensitive values by default via `RecordPolicy::redact_json_denylist_only` + `privacy::sanitize_log_line` (`SecretHandling::Redact`), and provides `verify_telemetry_isolation` / `scan_raw_telemetry_bytes` checking encoded secret leaks and cross-tenant canary contamination.
   - Bounds per-tenant metric label cardinality (`max_tenant_cardinality`, overflow bucketed to `_other`).
3. **Unified 5-view deterministic profiler & cause advisor (`crates/slime-replay/src/profiler.rs`):**
   - Covers Time, Allocation, Cache, Lock, and GPU views in one canonical deterministic report (`available: false` when a view lacks input data; zero fabricated counters).
   - Quantitative cross-view cause ranking (`suggest_causes`) across 14 cause classes plus before/after verification (`verify_change`).
   - Includes a 20-workload planted-slow-spot suite verifying deterministic byte-for-byte replay output and top-1 diagnosis (`crates/slime-replay/tests/y05_observability_and_profiler.rs`).
4. **CLI command (`crates/slime-cli/src/commands/observe/mod.rs` + goldens):**
   - `slime observe export <recording> --format otlp|metrics|logs|chrome|summary [--slow-ms MS] [--out FILE] [--json]`
   - `slime observe profile <recording-or-trace.json> [--view all|time|alloc|cache|lock|gpu] [--compare AFTER] [--expect-cause KIND] [--json]`
   - `slime observe verify-isolation <file> [--tenant ID=CANARY]... [--secret VAL]... [--json]`
5. **Reproducible deployment artifacts & local supervisor (`tools/dist/service_bundle.py`, `tools/dist/service_supervisor.py`):**
   - Deterministic, sorted, `SOURCE_DATE_EPOCH=0`, host-path-free bundles + `SHA256SUMS` + gzip round-trip verified `.tar.gz` across all three explicit host modes (`native`, `container`, `request-driven`) sharing `slime.host.v1`.
   - `native`: systemd unit (`KillSignal=SIGTERM`, `DynamicUser=yes`, `NoNewPrivileges=yes`, `ProtectSystem=strict`) + supervision policy JSON.
   - `container`: minimal `FROM scratch` OCI `Containerfile` (`USER 65532:65532`, `STOPSIGNAL SIGTERM`) + `oci-config.json` (`readonly: true`, `noNewPrivileges: true`, dropped caps).
   - `request-driven`: `provider-contract.json` (`slime.host.v1`) + zero-dep `adapter.mjs`.
   - Atomic `activate` / `rollback` symlink switching with history log and tamper/secret/host-path leak rejection on `verify`.
   - `ManagedProcess` supervisor with readiness gating, bounded exponential backoff, crash-loop circuit breaker, `SIGHUP` reload, `SIGTERM` graceful drain with `SIGKILL` escalation, and `roll_version`.
6. **Live two-service + worker order proof (`apps/order_service/ops/`) & Relay ops endpoints (`apps/relay/server.mjs`):**
   - `edge_service` -> `order_service` (`v1.0.0` / compatible `v2.0.0`) -> real `node:worker_threads` SQLite WAL + `synchronous=FULL` worker with composite `(tenant_id, order_id)` / `(tenant_id, req_id)` primary keys.
   - `apps/relay/server.mjs` adds `/health`, `/ready`, `/metrics`, `traceparent` echo, and `drain()` with 0 bytes added to client assets (`index.html`, `client.mjs`, `engine.mjs`, `relay.wasm` untouched).

## Pre-Slot Verified Results (Non-Cargo)

```sh
node --test apps/order_service/ops/ops.test.mjs
# 4/4 pass (282.2 ms):
#   config validation enforces bounds, rejects unknown keys, and redacts secret refs
#   W3C traceparent validation, child propagation, and secret/cardinality guards
#     (includes SSN 123-45-6789 and dashed PAN 4111-1111-1111-1111 redaction)
#   end-to-end order trace, delayed storage, roll v1->v2, drain v1, rollback v1, tenant isolation
#   all three explicit host providers obey slime.host.v1 lifecycle contract

python3 -m unittest -v tools/dist/test_y05_ops.py
# 5/5 pass (0.672 s, zero ResourceWarnings):
#   reproducible bundles identical across two temp dirs for native, container, request-driven
#   verify rejects tamper and sk_live_ secret leak
#   activate/rollback atomic pointer transitions
#   supervisor crash backoff and circuit breaker
#   supervisor roll_version with readiness gating and SIGTERM drain

python3 -m unittest -v tools/dist/test_p08_dist.py
# 5/5 pass (0.063 s)

node --check apps/relay/server.mjs           # exit 0
git diff --check                             # exit 0
python3 runtime/tools/amalgamate.py --check  # runtime amalgamations fresh: 10 files
python3 runtime/contracts/check_contracts.py --trusted-only
# trusted contracts OK: slime-rt-c (4151 / 8000 lines), inventory & witnesses verified, generated wrappers fresh
```

### Measured Telemetry Overhead (Local macOS Node Harness)

- Offline export via `slime observe export` derives telemetry from existing recordings with **0.00% added runtime overhead**.
- Synchronous in-process JS telemetry in the minimal `apps/order_service/ops/topology.mjs` Node harness (measured pre-`isSafeScalar` fast-path on shared macOS host):
  - `GET /orders/1` (200 OK, 2000 reqs x 5 pairs): median `+18.20%` (`~2.8 us/req` on a `~15 us/req` local worker lookup).
  - `POST /orders` (SQLite WAL+FULL, 200 reqs x 5 pairs): median `+10.08%` (spread `-27.28%..+33.73%`, local APFS fsync jitter).
  - Note: this JS harness is an operations proof, not the compiled native Slime `<1%` recording budget (see Open Items below).

## Verified Mac Slot #18 Results (macOS ARM64, `rustc 1.100.1`, `LLVM 23.1.8`)

```sh
export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld/bin:$PATH"
CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-replay --test y05_observability_and_profiler
# test result: ok. 3 passed; 0 failed (0.02s) — incl. SLMRUN02, SLMRNG01, redaction, isolation, 20/20 planted slow spots

CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-cli --test y05_observe_cli
# test result: ok. 1 passed; 0 failed (2.88s)

CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-cli --bin slime cli::tests
# test result: ok. 3 passed; 0 failed (0.02s)

CARGO_BUILD_JOBS=2 nice -n 10 cargo test --locked --offline -p slime-cli --test cli_command_goldens
# global_help_and_version_match_goldens: ok
# observe/help.txt and observe/json.txt exact byte-for-byte diff: OBSERVE_GOLDENS_EXACT_MATCH
# Pre-existing unrelated failure in every_command_has_golden_help_and_output:
#   expand ok.slime --json memory_bytes 25192 vs golden 10084 (untouched, noted in B05)

target/debug/slime check packages/ops
# ok: package `ops` (1 package(s) checked, 0 errors)

target/debug/slime test packages/ops/src/lib.slime
# test result: 3 passed; 0 failed (24.11 ms)

CARGO_BUILD_JOBS=2 nice -n 10 cargo clippy --locked --offline -p slime-replay -p slime-cli --no-deps --all-targets -- -D warnings -A clippy::manual_is_multiple_of -A clippy::collapsible_match
# Finished `dev` profile (0 warnings, 0 errors in all Y05 code)
# 3 pre-existing Rust 1.100.1 lints in untouched files:
#   crates/slime-replay/src/privacy/crypto.rs:551 (manual_is_multiple_of)
#   crates/slime-replay/src/world/replicated_store.rs:2575 (manual_is_multiple_of)
#   crates/slime-cli/src/v05_cli.rs:416 (collapsible_match)

bash tools/check_docs_codeblocks.sh
# OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)
```

Cleanup: `rm -rf target .slime` -> `CLEANED_MAC_SLOT18`.

## Round 2 Defect Fixes & Mac Slot #21 Verification (`#1485`, `#1486`, `#1488`)

All 10 Round 1 defects (and P2 notes) were fixed at root cause:
- **`tools/dist/service_bundle.py`**: strict validation on `--service`, `--version`, `--port` (`1..=65535`), and `--compatible`; raw-byte leak scanning across **all** files (including extensionless `Containerfile`/`bin/*`, `xoxb-`, `Bearer `, SSN, dashed PAN, `sk_live_[A-Za-z0-9_-]{8,}`, `ghp_[A-Za-z0-9_-]{16,}`); `verify_bundle` validates `artifact_sha256`, `config_schema_sha256`, and every `manifest["files"]` entry (`sha256` + `bytes` + exact set); `switch_pointer` blocks path traversal and enforces `manifest.version == target` and `compatible_versions`; `adapter.mjs` adds `init()` and returns `readiness()=503` while draining.
- **`tools/dist/service_supervisor.py`**: replaces undrained `PIPE`s with `tempfile.TemporaryFile()` sink (zero 64 KiB deadlock); deterministic jittered backoff; `start()`/`roll_version()` stop unready `new` cleanly on failure.
- **`apps/order_service/ops/{config,provider,telemetry,topology,ops.test}.mjs` + `apps/relay/server.mjs`**: rejects `port: 0`, `port: true`, `SLIME_PORT=""`; `RequestDrivenProvider.readiness()` returns `503` when draining; redacts `name`, `requestId`, `tenantId`, and raw `log()` fields; private unbucketed owner tracking fixes `_other` false positives while scanning `spans`/`logs`/`recordings`/`metrics` including untagged records; records spans, error metrics, and `recordingRef`s on all early rejections (`400`/`404`/`413`/`503`); separates read vs write storage lag; caps edge POST body at `16 KiB` (`413` with `connection: close`, without premature `req.destroy()`); awaits in-flight requests on `edge.drain()` and `v1.drain()` during roll; rejects all-zero `traceparent` IDs in Relay.
- **`crates/slime-replay/src/{observability,profiler}.rs` + `packages/ops/src/lib.slime`**: strict 55-char W3C `traceparent` extraction; inline SSN/PAN/email scrub plus sanitization of `request_id`/`tenant_id`/`op`/`code.*`/`recording_path`; private raw-tenant tracking and encoded canary scans across all 5 surfaces plus `scan_raw_telemetry_bytes` for OTLP/Chrome/OpenMetrics/JSONL; whole-token `is_error_event` (ignoring `"deferred"`/`"override"`/`"error": false`); `recording_ref` attrs on child and root OTLP spans; `slime_tenant_errors_total` and `slime_effect_duration_ms_total`; non-double-counted `end_ns`; interleaved profiler durations, token-boundary storage match (excludes `"sandbox"`/`"feedback"`), `retry_wait_ns` wall fallback, and `"time"` + same-view sibling regressions in `verify_change`; overflow-safe `decide_restart` and `slow_request_ms == 0` rejection in `packages/ops`.

Verified results:
```sh
node --test apps/order_service/ops/ops.test.mjs          # 5/5 pass (300.69 ms)
python3 -m unittest -v tools/dist/test_y05_ops.py        # 9/9 pass (1.068 s, 0 ResourceWarnings)
python3 -m unittest -v tools/dist/test_p08_dist.py       # 5/5 pass (0.033 s)
node --check apps/relay/server.mjs                       # exit 0
git diff --check                                         # clean

# Mac Slot #21 (rustc 1.100.1, LLVM 23.1.8, CARGO_BUILD_JOBS=2 nice -n 10):
cargo test --locked --offline -p slime-replay --test y05_observability_and_profiler  # 4/4 pass (0.03s)
cargo test --locked --offline -p slime-cli --test y05_observe_cli                    # 1/1 pass (3.00s)
diff -u .../observe/{help.txt,json.txt} <(slime observe ...)                         # OBSERVE_GOLDENS_EXACT_MATCH
target/debug/slime check packages/ops                                                # ok (0 errors)
target/debug/slime test packages/ops/src/lib.slime                                   # 3/3 pass (21.46 ms)
cargo clippy --locked --offline -p slime-replay -p slime-cli --no-deps --all-targets -- -D warnings -A clippy::manual_is_multiple_of -A clippy::collapsible_match  # 0 warnings, 0 errors
rm -rf target .slime                                                                 # CLEANED_MAC_SLOT21
```

## Round 3 Defect Fixes & Mac Slot #26 Verification (`#1501`, `#1509`)

- **`crates/slime-replay/src/observability.rs`**: added `scrub_credential_tokens` inside `sanitize_string` to scrub `sk_live_`/`sk_test_`/`rk_live_`/`rk_test_`/`gh[pousr]_`/`xox[bpar]-`/`AKIA`/`ASIA` and `Bearer`/`Basic` anywhere inside identifiers, paths, or messages.
- **`crates/slime-replay/src/profiler.rs`**: expanded `verify_change` `sibling_checks` across all 15 metrics (`time`, `calls`, `alloc_count`, `bytes_allocated`, `retained_bytes`, `cache_stall`, `lock_wait`, `gpu_{memory,compute,texture,transfer}`, `storage_io`, `queue_wait`, `serialization`, `retry_wait`) where `sibling_cause != expected`; added single-event `duration_ms` wall fallback (`max_single_dur`).
- **`tools/dist/service_bundle.py`**: added contiguous `rb"\b\d{13,19}\b"` PAN pattern and `sk_test_`/`gh[pousr]_`/`xox[bpar]-`.
- **`crates/slime-replay/tests/y05_observability_and_profiler.rs`**: added direct regressions for embedded credential ID/path scrubbing, single-event `total_wall_ns`, and `RetentionLeak` fix with `alloc_count`/`bytes_allocated` regressions.

Verified results:
```sh
python3 -m unittest -v tools/dist/test_y05_ops.py                                    # 9/9 pass (1.775 s)
git diff --check                                                                     # clean
# Mac Slot #26 (rustc 1.100.1, CARGO_BUILD_JOBS=2 nice -n 10):
cargo test --locked --offline -p slime-replay --test y05_observability_and_profiler  # 4/4 pass (0.03s)
cargo clippy --locked --offline -p slime-replay --no-deps --all-targets -- -D warnings -A clippy::manual_is_multiple_of  # 0 warnings, 0 errors (9.60s)
rm -rf target .slime                                                                 # CLEANED_MAC_SLOT26
```

## Open Items & Honest Disclosures

- **Live native `<1%` recording overhead (Raised Bar #1):** offline derivation from recordings adds `0.00%` runtime overhead, but quiet-host paired `<1%` live native recording overhead across workloads remains open (inherited from `T02`: shared VM jitter, `SLMRNG01` ring sizing, and explicit `--record` opt-in). Also note the JS proof harness in `apps/order_service/ops/topology.mjs` shows `+18.20%` median on 15 us/req lookups and `+10.08%` median on local APFS SQLite writes (`-27.28%..+33.73%` spread).
- **Real container daemon / cloud request-driven host:** `tools/dist/service_bundle.py` produces deterministic `FROM scratch` OCI `Containerfile`, `oci-config.json`, `systemd` unit, and `slime.host.v1` request-driven adapter verified structurally and via Node/Python; live `docker`/`podman`/cloud serverless execution was not run in this environment.
- **Hardware PMU cache & live GPU timestamp counters (`G10`):** `slime observe profile` supports all 5 views and scores 20/20 synthetic planted-slow-spot traces deterministically; collecting live hardware cache-miss PMU counters and live GPU timestamp queries from arbitrary uninstrumented binaries remains open for `G10`.
- **Pre-existing unrelated CI/golden lints (left untouched):** `cli_command_goldens` `expand` `memory_bytes` (`25192` vs `10084`, also noted in `B05`) and 3 Rust 1.100.1 clippy lints in untouched files listed above.
- **Cross-OS verification & release gates:** Linux x86-64, Windows x86-64, and Linux ARM64 runs of the new tests, plus `A23` (20 first-time developers), `A24` (second independent implementation of all 9 journeys), `A25` (paired peer benchmarks), and `A26` (independent team incident drill) remain open.
- **Existing `apps/relay/verify.mjs` browser run:** CLOSED below (built `relay.wasm` `1,201 B` / `650 B` gzip on E2B, verified full two-page Chrome game/reconnect/rematch locally).

## Agent-Addressable Closure Follow-Up (off `dcf92ece`)

- **Branch:** `v0.1.0/fix/y05-closure` (zero C lines added; zero edits to `runtime/`, `record-perf`, or `build/mod.rs`).
- **Line-number reconciliation:** `crates/slime-replay/src/world/replicated_store.rs:2575` (`rng.next_u64() % 5 == 0`) verified exact on `dcf92ece` (`:2574` is the closing brace of the preceding `match` arm).
- **Changes:**
  1. **`crates/slime-replay/src/profiler.rs:142` (`GpuEntry::dominant_cause`):** fixed exact tie-break bug where `texture_ns == memory_ns > 0` returned `GpuMemoryBound` instead of `GpuTextureBound` (matching `slime-gpu/src/cost.rs:399` `>=`). Added regression in `crates/slime-replay/tests/y05_observability_and_profiler.rs` and relabeled the existing 14-`CauseKind` unit test (`profiler_scoring_formulas_cover_all_14_causes_deterministically`) because `slime-replay` sits below `slime-lower`/`slime-gpu` in crate layering.
  2. **`crates/slime-cli/tests/y05_observe_cli.rs` (`profiler_identifies_20_real_compiled_slime_programs_and_verifies_fix`):** compiles and executes **20 real `.slime` programs** through `compile_source_with_edition` / `compile_source` -> `lower_to_mir` / `lower_to_gpu` -> `Vm` (with `TimingCaps` `CapabilityProvider` + `WriteTraceHook`, `debug_heap_resources()` + `ColumnData` live-byte sizing) and `slime_gpu::analyze_gpu_cost` (`estimated: true`), verifying byte-exact double-run determinism and **20/20** top-1 diagnosis plus real before/after `slime observe profile --compare --expect-cause redundant_effect_call --json` (`verdict: "improved"`, exit `0`):
     - `p01..p04` (`cpu_hotspot`), `p05` (`allocs=2500 bytes=440000 freed=439824`), `p06` (`allocs=7500 bytes=1320000 freed=1319824`), `p07` (`lock_contention`, `Lock.new` + `tasks`), `p08` (`retention_leak`, `allocs=1319 live=5553776`), `p09` (`retention_leak`, `allocs=14 live=28512176`), `p10..p11` (`redundant_effect_call`, 32x `Clock.now_ns` / `Clock.delta_secs`), `p12..p13` (`slow_storage_io`, `Db.open`), `p14` (`serialization_overhead`), `p15` (`unbounded_retry`, 9 failing `Fs.exists` + 1 ok), `p16` (`queue_saturation`, `Chan.rendezvous` + `AtomicU64`), `p17` (`mem=13108 cmp=41 tex=0 xfer=5243`), `p18` (`mem=1639 cmp=2581 tex=0 xfer=787`), `p19` (`mem=26215 cmp=197 tex=26215 xfer=0`, `tex_cfg` matching `t22_gpu_core.rs:2612-2616`), `p20` (`mem=1639 cmp=9 tex=0 xfer=65536`).
- **Verification (zero Mac Cargo / `boat.dev`; all E2B sandboxes auto-killed):**
  - **Relay E2B (`i5ob8amx9myivlc6wyh6c`, `E2B_EXIT=0`):** `slime test apps/relay/relay.slime` **1/1 PASS** (`34.39 ms`); `slime build apps/relay/relay.slime --lib --target web --release` -> `relay.wasm` **`1,201 B` (`650 B` gzip)** (`sha256: 2ce59f1041b3bdf390d609e27ceb004cc1b4c9f65e1a3548d24232aea42e4abd`); `apps/relay/server.mjs` `/health`, `/ready`, `/metrics`, valid/all-zero `traceparent`, and `drain()` **OK** (`client: [12799, 5487]`, `server: [9000, 3534]`).
  - **Relay local Chrome (`node apps/relay/verify.mjs`):** **PASS** (`bytes: { client: [12799, 5455], server: [9000, 3526] }`, `lag: 233.85 ms`, `tick: 780`, `rematch: true`, zero errors).
  - **Y05 20-program E2B (`iodifxx1888qh3dxbc7s5`, `E2B_EXIT=0`):** `cargo clippy --locked -p slime-replay -p slime-cli --no-deps --all-targets -- -D warnings -A clippy::manual_is_multiple_of -A clippy::collapsible_match` (**0w/0e**); `slime-replay::y05_observability_and_profiler` **4/4 PASS** (`0.06s`); `slime-cli::y05_observe_cli` **2/2 PASS** (`5.71s`, **20/20** real programs + before/after `--compare`); `tools/dist/test_y05_ops.py` **9/9 OK** (`2.785s`); `apps/order_service/ops/ops.test.mjs` **5/5 PASS** (`818.09 ms`).
- **Observed non-blocking notes / still open:**
  - `crates/slime-lower/src/conc/channels.rs:742` constructs `__lock_cb_*` with empty `needs` (disclosed; `p07` invokes `Clock.now_ns()` outside `lk.with`).
  - `crates/slime-gpu/src/cost.rs:386,697` charges `16 B` DRAM read per `Sample` (`0.050 ns` at `320 GB/s`) while defaulting `gpu_tex_samples_per_s` to `200e9` (`0.005 ns`), so `p19` uses `gpu_tex_samples_per_s: 20e9` matching `t22_gpu_core.rs:2612-2616`.
  - Still open: live native `<1%` recording overhead (depends on `record-perf` PR #221 / `T02`), live `docker`/`podman`/cloud serverless execution, hardware PMU cache-miss counters & live GPU timestamp queries (`G10`), and release gates (`A23`–`A26`).

## Native Recording Correlation & Relay Auto-Build Follow-Up (`v0.1.0/fix/y05-relay-native-ops`)

- **Runtime C changes:** **none** (zero edits under `runtime/`).
- **Root-cause fixes:**
  1. **`crates/slime-replay/src/observability.rs`:** `derive_telemetry` previously checked only top-level `payload.{traceparent,trace_id,tenant_id,tenant}`, ignoring `payload.headers` emitted by real `--record-runtime` native Slime binaries (`slime_runtime_record.c`). Added case-insensitive `extract_header_str` (skipping empty and `<REDACTED>` values) and helpers `extract_trace_ref` / `extract_tenant_ref` so real native `SLMRUN02` / `SLMRNG01` recordings correlate W3C `traceparent` (`traceId` + `parentSpanId`) and `x-tenant-id` automatically with zero app source edits. Added fail-first regression test `observability_extracts_traceparent_and_tenant_from_native_http_headers` in `crates/slime-replay/tests/y05_observability_and_profiler.rs` (failed with synthetic FNV hash `540fc517cf7963a06cdabe7282780f32` vs expected `4bf92f3577b34da6a3ce929d0e0e4736` before fix; passed after).
  2. **`apps/relay/build.sh`, `apps/relay/verify.mjs`, `apps/relay/verify_ws.mjs`:** added `apps/relay/build.sh` so `apps/relay/out/relay.wasm` builds cleanly from `relay.slime` (keeping `/out/` gitignored per repo convention — zero tracked `.wasm` files); updated `verify.mjs` to auto-build `out/relay.wasm` if absent, raise Chrome DevTools wait from 8s to 25s with stderr diagnostics, and terminate/clean up Chrome temp dirs; corrected the stale comment in `verify_ws.mjs` claiming `slime_runtime_record.c` hooks `Db` events only and added optional `RELAY_REC_BIN` verification directly inspecting the real `--record-runtime` `SLMRUN02` capture via `slime observe export`. Zero bytes added to shipped client/server Relay assets.
  3. **`bench/v010/y05/verify_native_ops.py` & `native-ops-macos-arm64.json`:** reproducible zero-code-change native Slime two-service trace (`edge` -> `slime_order --record-runtime`), native `relay_server --record-runtime` RFC 6455 upgrade trace, and paired busy-host overhead probe (`default` vs `--record-runtime`).
- **Verified results (macOS ARM64, `rustc 1.100.1`, `LLVM 23.1.8`, `Python 3.15.3`, `Node v26.15.1`):**
  ```sh
  cargo test --locked --offline -p slime-replay --test y05_observability_and_profiler
  # 5/5 passed (0.03s)
  cargo clippy --locked --offline -p slime-replay --no-deps --all-targets -- -D warnings -A clippy::manual_is_multiple_of
  # 0 warnings, 0 errors
  rm -rf apps/relay/out && SLIME=<slime> node apps/relay/verify.mjs
  # Built out/relay.wasm (1107 B raw / 635 B gzip9); PASS bytes client=[12705,5440] server=[8906,3511] lag=236.01ms tick=870 rematch=true
  python3 bench/v010/y05/verify_native_ops.py --slime <slime> ... --pairs 5 --json-out bench/v010/y05/native-ops-macos-arm64.json
  # two_service_native_trace: archive_complete=true, correlated_hops=4, failed_refs=["ord-bad-1","ord-miss-1"], redacted_keys=["body","headers.authorization","headers.cookie"], tenant_requests={alpha:2,bravo:2}, tenant_errors={bravo:2}, isolation_ok=true
  # relay_native_record_trace: recording_bytes=2074, trace_id=5555...6666, parent_span_id=7777...8888, spans_total=6, archive_complete=false (ambiguous_response_framing)
  # busy-host overhead (load1=17.27, 5x200 POST /import): c=1 default 1895.86 vs record 1792.09 rps (median +3.9%); c=4 default 3974.71 vs record 3783.0 rps (median +1.62%); quiet_host_under_1pct_qualified=false
  RELAY_BIN=<relay-def> RELAY_REC_BIN=<relay-rec> SLIME_BIN=<slime> node apps/relay/verify_ws.mjs
  # PASS relay_ws_native (171832 B, libSystem.B.dylib only, frag/ping/bin/backpressure/close=1000/reconnect=42/sigterm=1001/rewind=ok, native_record_runtime_capture verified)
  slime test apps/relay/relay.slime          # 1/1 pass (29.51 ms)
  node --test apps/order_service/ops/ops.test.mjs  # 5/5 pass (770.10 ms)
  python3 -m unittest tools/dist/test_y05_ops.py   # 9/9 OK (1.558 s)
  ```
- **Still open (honest status):**
  - Quiet-host `<1%` live native recording overhead remains open for an idle host (`T02`); this shared host ran at `load1=17.27`.
  - `slime_runtime_record.c` marks HTTP `101 Switching Protocols` WebSocket upgrades `incomplete_reason: "ambiguous_response_framing"` without decoding RFC 6455 frames in C (no `runtime/` edits in this PR).
  - Live `slime_order` startup DB init emits events under `request_id: "native"` (flagged `slow` on this loaded host).
  - Real container daemon / cloud request-driven host, hardware PMU/GPU timestamp collection (`G10`), cross-OS runs, and `A23`–`A26` remain open.


## Wave 2G addendum — RFC 6455 WebSocket frame boundary recording

- **Added WebSocket frame recording after HTTP `101` upgrades** in `runtime/slime-rt-record/parts/slime_runtime_record/{02_heap_windows.inc,07_http_requests_heap.inc}` (amalgamated into `slime_runtime_record.c`):
  - Marks `c->ws_upgraded = 1` on `status == 101 && clen == 0u` (since `1xx` responses carry no `Content-Length`, `parse_content_length` sets `exact = 0`).
  - `ws_scan_frames_locked` parses RFC 6455 headers (FIN, opcode, masked flag, 7/16/64-bit length), records compact JSON markers (`{"ws":true,"fin":...,"opcode":...,"masked":...,"len":...}`), and fails closed via `http_gap_locked` on invalid RSV bits, fragmented/oversized control frames, 64-bit MSB-set lengths, and truncated headers/payloads.
- **Verification (macOS ARM64):** `crates/slime-cli/tests/w2g_s05_r12_y05_e2e.rs::y05_ws_frame_recording_valid_and_invalid_controls` **PASS** (verifies `"ws":true`, `"opcode":1`, `"opcode":2`, and `"invalid_ws_rsv"` in real `SLMRUN02` output); `slime_runtime_record.c` compiles cleanly under `clang -std=c11 -Wall -Wextra -Werror -DSLIME_STORE_RECORDING`.
