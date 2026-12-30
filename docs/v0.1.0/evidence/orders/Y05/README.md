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
- **Existing `apps/relay/verify.mjs` browser run:** `apps/relay/out/relay.wasm` is not checked in and requires a compiled `slime` binary; only `node --check apps/relay/server.mjs` was run here.
