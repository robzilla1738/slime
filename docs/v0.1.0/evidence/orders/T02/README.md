# T02 · Keep recording fast and complete — Evidence

Branch: `v0.1.0/work/T02-keep-recording-fast-and-complete` (merged `origin/v0.1.0/integration` at `7d09e3f4`, incl. `Y04`, `S05` closure, `T07`, `qualify-linux` fixes, and `compiler-size` PR #145)
Implementation commits (newest first):
- `3a19795c` `fix(t02): advance write_pos with WRAP_MARKER before empty-ring wrap header commit`
- `41149e68` `fix(t02): latch stop_keep_prefix, track batch first_seq, clean policy check, fix R2 test mode`
- `dace6565` `fix(t02): resolve all 9 Round 1 blind review defects across ring, policy, redaction, workers, and erasure`
- `11f34833` `feat(t02): erase recording runtime and keep strip when no recordable effect is used`
- `e689e5d9` `chore(t02): replace unwrap with expect in t02_recording_e2e`
- `92223daa` `feat(t02): batch SLMRNG01 JSON/LZ ring, epoch hash table, skip stmt/tx dupes, dedup SLMRUN02 header`
- `ccf2a3af` `feat(t02): add MAP_SHARED SLMRNG01 crash-safe ring, SLMCMP01 compression, tiers, and stmt flush opt`
- `6864190f` `feat(t02): route SLMRNG01 crash-safe rings through slime rewind and prove`
- `468eae28` `feat(t02): add SLMRNG01 crash-safe schema-delta ring codec and lib.rs re-exports`
- `6e73e3a5` `feat(t02): bound collection, add tiers/compression/handoff, enable macOS preupdate, flush DB worker TLS`
- `9beaa6f1` `test(t02): add proof-first failing baseline for redaction, policy, and overflow`

## Environment & Tooling

- **Linux x86-64 (`boat.dev`, `slime-v010-base`):** 8 vCPU AMD EPYC, 15 GiB RAM, `rustc 1.101.0`, `clang 23.1.8`, Python `3.12.3`, SQLite `3.45.1`. All Phase 2, Phase 3, erasure, sanitizer, and workspace clippy runs ran here (macOS local builds held per `#840`).
- **macOS ARM64 (Phase 1 `6e73e3a5` and Phase 1.5 `468eae28`):** Apple Silicon host (see Honest Disclosures for Phase 2/3 macOS rerun deferral).

## Scope (all claimed paths)

- **Portable recorder, policy, proof & ring codec (`slime-replay`, `#![forbid(unsafe_code)]`, zero new deps):**
  - `crates/slime-replay/src/policy.rs`: `TRUNCATED_SUFFIX`, `CaptureTier` (`Counters`, `FlightHistory`, `Complete`), `BackpressurePolicy`, `RetentionPolicy`, duplicate-key TOML rejection, camelCase compound secret detection (`split_ident_tokens`), `ghp_`/`xoxb-`/`akia` credential detection, percent-decoded request-target/fragment sanitization, form-urlencoded & KV redaction, redact-before-truncate `bound_string`.
  - `crates/slime-replay/src/request_run.rs`: `SLMCMP01` LZ77 codec (16K hash table, FNV-1a64, bomb cap), `UncoveredRange`, `RecordingCounters`, `CompactIdTable`, `WorkerEventBuffer`, `handoff_workers_ordered`, `VecDeque`-backed `RequestRecorder` with exact byte/event loss accounting and capture tiers.
  - `crates/slime-replay/src/request_proof.rs`: maps `omitted_input:redacted:*` to `E_INCONCLUSIVE_REDACTION_GAP` and `omitted_input:*` to `E_INCONCLUSIVE_MISSING_INPUT`.
  - `crates/slime-replay/src/compact_ring.rs` + `lib.rs`: `SLMRNG01` crash-safe A/B alternating 128-byte header circular ring, FNV-1a64 checksummed records, `WRAP_MARKER`, self-contained per-batch dictionaries + recursive JSON `ENTRY_SCHEMA` + `svarint` deltas + `JV_ZERO_*` + delta-encoded handles + `SLMCMP01` compression, `REC_TAG_JSON_EVENT = 2`, `REC_TAG_JSON_BATCH = 3`, `RecoveredRing::to_request_archive()`, and `recover_ring()`.
- **CLI & erasure (`slime-cli`, `slime-llvm`):**
  - `crates/slime-cli/src/v05_cli/request.rs`: detects & recovers `SLMRNG01` rings in `rewind` and `prove` (`format: "SLMRNG01"`, `corrupt_tail_bytes`, `recovered_header_slot`, `crash_dump`).
  - `crates/slime-llvm/src/driver.rs`, `crates/slime-cli/src/commands/shared.rs`, `crates/slime-cli/src/commands/build/mod.rs`: shared `ir_uses_recordable_effect()` gate erases unreachable recording/checkpoint machinery and preserves release `strip_native_binary` when a program uses no recordable effect (even when `--record`/`--record-runtime` is passed).
  - `crates/slime-cli/tests/t14b_cli_record_e2e.rs`: verifies pure `main() -> i32 { 42 }` links zero recorder symbols and has identical byte size with `--record`, while effectful `uses { Clock }` omits recorder symbols by default and links `slime_record_cap`/`slime_ckpt_snapshot` with `--record`.
- **Native C11 runtime (`slime-rt-record`, `slime-rt-store`):**
  - `runtime/slime-rt-record/parts/slime_runtime_record/{01..06}*.inc` + amalgamated `slime_runtime_record.c`: policy support for `tier` (`"complete"|"flight_history"|"counters"`), `ring_bytes` (`4096..=48 MiB`), `sample_every`, `compress_content`, `backpressure`, `[retention]`; POSIX `MAP_SHARED` `SLMRNG01` ring with alternating A/B headers, async-signal-safe `SIGSEGV`/`SIGABRT`/`SIGBUS` crash-dump handler (`RING_FLAG_CRASH_DUMP`), batched `REC_TAG_JSON_BATCH = 3` with zero-`memset` 16K epoch-stamped `SLMCMP01` hash table, reusable compression buffer, 50 ms `pthread_cond_timedwait` drain for `SIGKILL` durability, lock-free `DbStmt` close in TLS, `flight_history` filtering (retaining `RequestStart`, `ResponseSent`, `ClientDisconnect`, `RecordGap`, `TxOutcome`, `DbConn`/`NetConn` open/close, DB errors, and 1-in-256 periodic `TxPrestate`/`TxCommitIntent` snapshots), and deduplicated `build_slmrun02_header()` + `make_slmrun02_prefix()`/`make_slmrun02_fhdr()` helpers keeping total runtime C lines under ratchet (`4,126 / 8,000` core, `47,057 / 47,120` full after merging `p07-closure2`; `-4` net lines vs `e1f97dc3 + p07-closure2`).
  - `runtime/slime-rt-store/{parts/slime_store/{01_alloc_crc_wal,06_v1_recording_commit_faults}.inc,slime_cap_db.c,slime_store.c}`: enables `SLIME_PREUPDATE` on macOS, stack-allocates small `write_commit_batch` tables (`snapshot_capacity.c:92`), and calls `slime_runtime_record_tls_flush()` at `db_blk_run` exit to prevent cross-thread `TxPrestate`/`TxCommitIntent` reordering (also validated independently by `r19-qual-fix-builder` across all 8 `record_matrix.py` cells).
- **Tests:**
  - `crates/slime-replay/tests/{t02_proof_first,t02_recording_complete,t02_compact_ring}.rs`
  - `crates/slime-cli/tests/t02_recording_e2e.rs`

## Proof-First Baseline (`9beaa6f1` on `2b17d2c2`)

```text
cargo test --locked -p slime-replay --test t02_proof_first
test result: FAILED. 2 passed; 6 failed; 0 ignored
```

After `6e73e3a5`: `t02_proof_first` **8/8 passed** on both macOS ARM64 and Linux x86-64.

## Verification Commands & Observed Results

### 1. Rust Suites & Static Gates (Linux x86-64, post-`fea53599` merge)

```text
python3 runtime/tools/amalgamate.py --check
runtime amalgamations fresh: 10 files

python3 runtime/contracts/check_contracts.py --trusted-only
trusted contracts OK: slime-rt-c (4126 / 8000 lines), inventory & witnesses verified, generated wrappers fresh
core= 4126
full= 47057  (ratchet 47120 post-p07-closure2; standalone pre-merge <= 46887 passed too)

cargo test --locked -p slime-replay
(all 27 test binaries passed, 0 failed — incl. t02_proof_first 8/8, t02_recording_complete 4/4,
 t02_compact_ring 4/4, v007_request_replay 6/6, v008_contract 11/11, v008_table_history 8/8,
 m01_gpu_mode_replay 1/1, t03_offline_replay 6/6, t03_review_adversarial 9/9)

cargo test --locked -p slime-llvm --lib recorded_heap          # 2 passed; 0 failed (0.90s)
cargo test --locked -p slime-llvm --test t14_native_record_link # 2 passed; 0 failed (1.00s)
cargo test --locked -p slime-cli --test t01_cross_engine_identities # 1 passed; 0 failed (1.44s)
cargo test --locked -p slime-cli --test t02_recording_e2e       # 3 passed; 0 failed (3.00s)
cargo test --locked -p slime-cli --test t14b_cli_record_e2e build_release_links_recorder_only_with_record_flag
  # 1 passed; 0 failed (1.66s)
bash tools/check_docs_codeblocks.sh
  # OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)
cargo clippy --locked --workspace --all-targets -- -D warnings
  # 0 warnings, 0 errors (24.88s)
```

### 2. C11 Runtime, Sanitizers, `record_delta.py`, `record_policy.py` & Live Crash Recovery

```text
clang -std=c11 -O2 -Wall -Wextra -pthread -Iruntime/slime-rt-record -Iruntime/slime-rt-io -c runtime/slime-rt-record/slime_runtime_record.c -o /tmp/srr.o
clang -std=c11 -O2 -Wall -Wextra -pthread -DSLIME_RECORD_HEAP=1 -DSLIME_STORE_RECORDING -DSLIME_CAP_DB_ACTIVE -Iruntime/slime-rt-record -Iruntime/slime-rt-io -Iruntime/slime-rt-store -c runtime/slime-rt-record/slime_runtime_record.c -o /tmp/srr_full.o
  # 0 warnings both configs

test_slime_record (O2, ASan+UBSan, TSan): ALL runtime/slime-rt-record tests passed. (3/3)
test_mm_asan (ASan+UBSan, mm_ring_open/batch/wrap/flush/close): MM_ASAN_OK
slime-rt-store Phase 1 (6e73e3a5, Linux ASan+LSan+UBSan & TSan): 5/5 PASS

SLIME_BIN=target/release/slime python3 bench/v008/cases/record_delta.py --slime target/release/slime
  # exit 0
SLIME_BIN=target/release/slime python3 bench/v008/cases/record_policy.py --slime target/release/slime --out /tmp/t02_pol
  # Native policy, retention, truncation and publication checks passed
  # limit-0 / limit-4096 / ring-short / ring-zero prove+test -> E_INCONCLUSIVE_TRUNCATED

SIGSEGV crash-handler test (child calls mm_ring_open, appends 5 events, mm_ring_flush, raise(SIGSEGV)):
  SIGSEGV_CHILD_OK sig=11
  slime rewind /tmp/t02_crash.slimering --json
  -> {"at_seq":5,"command":"rewind","confidence_scope":{"corrupt_tail_bytes":0,"crash_dump":true,"events":5,"format":"SLMRNG01","live_io":false,"recovered_header_slot":0},"error_code":"OK","total_events":5,"verdict":"ok"}

SIGKILL wrapped-ring E2E (t02_recording_e2e::native_shop_flight_history_mmap_ring_survives_sigkill_and_wraps):
  - Shop with ring_bytes = 8192, X-Private + Authorization Bearer secrets, 40 POST /checkout, SIGKILL
  - File size strictly bounded at 256 + 8192 = 8448 B
  - recover_ring() succeeds, !rec.events.is_empty(), rec.uncovered_head.is_some(), !rec.complete
  - Zero occurrences of RING_SECRET_ or sk_live_RING_ in raw ring bytes or decoded payloads
  - Counters tier retains 0 events, incomplete_reason = "counters_only", dropped_events > 0
```

### 3. Erasure & Binary Sizes (Linux x86-64, `--release` vs `--release --record-runtime`)

| Binary | Before `11f34833` (`--release` / `--record-runtime`) | After `11f34833` (`--release` / `--record-runtime`) | Delta / Symbol check |
| --- | ---: | ---: | --- |
| `pure` (`fn main() -> i32 { 42 }`) | `4,832 B` / `84,200 B` | **`4,832 B` / `4,832 B`** | **`+0 B`**, SHA-256 identical (`c651954e48ff0ec15b821bee688e4e4de382ed0cb300325488f037a6dce1680e`), `PURE_ON_ZERO_RECORDER_SYMS` |
| `tight_loop` (`100M` LCG iters) | `4,944 B` / `84,320 B` | **`4,944 B` / `4,944 B`** | **`+0 B`**, SHA-256 identical (`73f8eef1890863a02689b252149047e50560b6e4c9d411c649410661cf16df57`), `LOOP_ON_ZERO_RECORDER_SYMS` |
| `clock` (`uses { Clock }`) | — | `5,080 B` / `85,720 B` | `+80,640 B`, links `slime_record_cap` & `slime_ckpt_snapshot` |
| `shop` (`apps/slime_shop`) | `154,016 B` / `321,720 B` | `154,016 B` / `322,584 B` | `+168,568 B` (links recorder + `SLMRNG01` + `SLMCMP01`) |
| `order_service` (`w5`) | `331,216 B` / `511,240 B` | `331,216 B` / `512,088 B` | `+180,872 B` (links recorder + `SLMRNG01` + `SLMCMP01`) |

*(Note: Phase 1 `pure`/`shop`/`order` baseline pre-`SLMRNG01` was `4,816/70,992`, `148,928/300,808`, `313,064/475,360`.)*

### 4. Alternating Throughput & 10-Minute Ring Size (Linux x86-64 shared Boat EPYC VM)

**Tight compute loop (`100M` iters, 10 alternating pairs, after `11f34833` erasure — bit-identical binaries):**
- `off_med = 261.67 ms`, `on_med = 268.81 ms`, `med_ratio = 0.9832`, `worst = 0.9126` (same binary; spread shows shared-VM jitter of ~±2–9%).

**Live C `flight_history` (`SLMRNG01` 32 MiB mmap ring, batched `REC_TAG_JSON_BATCH` + 16K epoch `SLMCMP01`, 5 alternating pairs per cell, header offset `160` verified):**

| Service | Tier | Concurrency | `off_med` (rps) | `on_med` (rps) | `med_r` | `worst_r` | Avg bytes written | `B/req` | Est. 10 min @ 400 rps |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `w5` | `flight_history` | `c=1` | 252 | 225 | `0.9734` | `0.8356` | `132,696 B` | `235.3` | `56.47 MB` |
| `w5` | `flight_history` | `c=4` | 507 | 372 | **`0.9922`** | `0.7283` | `98,822 B` | `175.2` | **`42.05 MB`** |
| `shop` | `flight_history` | `c=1` | 10,987 | 5,877 | `0.5349`* | `0.2888`* | `346,339 B` | `288.6` | `69.27 MB` |
| `shop` | `flight_history` | `c=4` | 15,255 | 16,082 | **`1.0810`** | `0.5315`* | `344,474 B` | `287.1` | `68.89 MB` |
| `w5` | `counters` (P3) | `c=1` / `c=4` | 398 / 309 | 266 / 306 | `0.8973` / `1.0263` | `0.6223` / `0.7755` | `779 B` / `778 B` | `1.4` | `0.33 MB` |
| `shop` | `counters` (P3) | `c=1` / `c=4` | 18,031 / 33,976 | 16,463 / 34,680 | `0.9198` / `1.0061` | `0.7129` / `0.8909` | `779 B` | `0.6` | `0.16 MB` |
| `shop` | `flight_history` (P3 pre-`DbTx` cut) | `c=1` / `c=4` | 18,115 / 29,610 | 17,332 / 28,488 | **`0.9568`** / **`0.9142`** | **`0.8977`** / `0.8426` | `574,551 B` / `572,478 B` | `478.8` / `477.1` | `114.91 MB` / `114.50 MB` |
| `shop` | `complete` (P3) | `c=1` / `c=4` | 19,293 / 38,137 | 16,878 / 31,763 | `0.8541` / `0.8233` | `0.7092` / `0.8144` | `4,444,653 B` | `3,703.9` | `888.93 MB` |
| `w5` | `complete` (P3) | `c=1` / `c=4` | 181 / 352 | 204 / 344 | `1.1154` / `0.9448` | `1.0063` / `0.8486` | `5,040,953 B` / `4,007,109 B` | `8,937.9` / `7,104.8` | `2,145.09 MB` / `1,705.15 MB` |

\*Shared Boat VM contention caused wide `off_med` swings (e.g., `shop c=1` ranged from `19,293 rps` down to `2,526 rps` across runs on the same binary, and bit-identical `tight_loop` binaries showed `worst=0.9126`). Quiet-host 30-pair qualification remains open.

**Post-PR-#249-R2 live C `SLMRNG01` update (`3b09f034`, merged at `a996ef03`, in `6788a5b2`):**
The table above predates PR #249 R2, which wired `mm_encode_batch_v1` (`REC_TAG_BATCH = 1`, byte-compatible with `CompactRingWriter`) into `mm_ring_flush` (`runtime/slime-rt-record/parts/slime_runtime_record/04_snapshots_frames.inc:760-791`), keeping `REC_TAG_JSON_BATCH` (`tag=3`) only as an atomic fallback on encode error/OOM. `crates/slime-cli/tests/t02_recording_e2e.rs:452-464` enforces `tag1 > 0`, `tag3 == 0`, `(reqs, resps) == (200, 200)`, and `projected_mb < 50.0`. Pre-R2 PR #249 (`404a3db3`, E2B `i8btlcftuuwwifaxsxf58`, zero `tag=3` fallback) measured:

| Service | Tier | Concurrency | Ring bytes | `B/exch` | Est. 10 min @ 400 rps | vs. pre-PR-#249 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `shop` | `flight_history` | `c=1` | `176,251 B` | `83.9` | **`20.14 MB`** | `-71%` (was `69.27 MB`) |
| `shop` | `flight_history` | `c=4` | `91,955 B` | `83.6` | **`20.06 MB`** | `-71%` (was `68.89 MB`) |
| `w5` | `flight_history` | `c=1` | `133,078 B` | `118.0` | **`28.31 MB`** | `-50%` (was `56.47 MB`) |
| `w5` | `flight_history` | `c=4` | `151,834 B` | `93.3` | **`22.38 MB`** | `-47%` (was `42.05 MB`) |

*(R2 `3b09f034` added NUL-in-key and trailing-JSON-byte rejection in `mm_encode_batch_v1` without changing the wire format or hot-path sizing; re-measuring all 4 cells on a quiet dedicated runner remains part of `QL` qualification.)*

**Offline structural `CompactRingWriter` (`crates/slime-replay/src/compact_ring.rs`, Phase 1.5):**

| Trace | Raw bytes | `SLMRNG01` bytes | Ratio | `B/exch` | Est. 10 min @ 400 rps |
| --- | ---: | ---: | ---: | ---: | ---: |
| Synthetic `w5` (1,128 exch, 18 ev/exch) | `7,320,389` | `67,093` | `109.11x` | `59.5` | **`14.28 MB`** |
| Real `shop-c1-p1` FULL (`chunk=1024`) | `8,471,002` | `175,351` | `48.31x` | `83.1` | **`19.9 MB`** |
| Real `w5-c1-p1` FULL (`chunk=20359`) | `10,133,806` | `360,266` | `28.13x` | `319.4` | `76.7 MB` |
| Real `w5-c1-p1` `IO_ONLY` (effect inputs) | — | `54,631` | — | `48.4` | **`11.6 MB`** |

### 5. Round 2 Review Fixes (`dace6565`, `41149e68` + merged `2dd10f38`)

All 9 Round 1 blind adversarial defects (`#1066`) were fixed at root cause and verified on Linux x86-64 (`boat.dev`, `rustc 1.101.0`, `clang 23.1.8`, sandbox deleted after run):

1. **Oversized `SLMRNG01` record & batch accounting (`04_snapshots_frames.inc`):** `mm_ring_write_rec` takes `fseq`, `seq`, and `ev_cnt`; `s_mm_meta` records `fseq`/`seq`/`cnt`; `s_mm_bfseq`/`s_mm_bseq`/`s_mm_bcnt` track exact batch bounds; `mm_note_drop` clears `RING_FLAG_COMPLETE`, updates `s_mm_drop_ev`/`s_mm_drop_by`/`s_mm_uncov_first`/`s_mm_uncov`, sets `s_rec_complete = 0` and preserves the first `s_incomplete_reason`, and syncs `s_rec_dropped_*` atomics.
2. **Wrap header commit ordering & `stop_keep_prefix` latch (`04_snapshots_frames.inc`):** when eviction advances `s_mm_rp`, `mm_ring_write_rec` updates `s_mm_fseq`, issues `atomic_thread_fence(memory_order_release)`, writes the header (`mm_write_hdr_raw`), and runs `msync(s_mm_base, 256u, MS_SYNC)` before writing `WRAP_MARKER` or overwriting `dst`. With `s_mm_backp == 0`, overflow/oversized/OOM latches `s_mm_stopped = 1` so smaller later records cannot skip past a dropped record.
3. **False `complete=true` native ring paths (`04_snapshots_frames.inc`, `05_archive_encoder.inc`, `06_public_init_conn.inc`):** `counters` starts `s_mm_flags = 0u` and notes `counters_only`; `sample_every > 1` drops note `sampled`; `flight_history` filtering in `enc_process_slab` notes `flight_history_filtered` (with non-mmap fallback atomic increments).
4. **Native `parse_policy` parity (`03_policy_redaction.inc`, `06_public_init_conn.inc`):** accepts `"flight-history"`, `"stop_keep_prefix"`, `"overwrite"`; tracks `s_mm_backp` (reset to `-1` in init, defaulting to `1` for `flight_history` and `0` for `complete`); rejects `"sample"` without `sample_every` and `sample_every` without `"sample"`. Removed a duplicate check accidentally left in `init_deny_matcher_once`.
5. **Collection-time redaction (`policy.rs`):** `sanitize_request_bytes_bounded` picks the earliest `\r\n\r\n` vs `\n\n` header terminator and checks `\r\n` line endings; `sanitize_request_target` runs `redact_kv_pairs` on `#fragment` containing `=` plus `looks_like_credential` fallback.
6. **`required_fields` & `max_field_bytes` (`policy.rs`, `request_run.rs`):** added `redact_headers_bounded`, `redact_kv_pairs_bounded`, `sanitize_request_bytes_bounded`; `record_request_start` passes `&mut ev_truncated`; `redact_json_bounded` records dotted lowercase paths; `bound_string` handles limits `<= TRUNCATED_SUFFIX.len()`.
7. **`Counters`, `WorkerEventBuffer`, `handoff_workers_ordered` (`request_run.rs`):** `Counters` sets `dropped_events`, `dropped_bytes`, `complete = false`, `incomplete_reason = "counters_only"`; `WorkerEventBuffer` calls `compact_live_storage()` when `payloads`/`dict` grow past `2x`/`4x` `max_events` and tracks real `dropped_bytes`; `handoff_workers_ordered` propagates `dropped_bytes`/`bytes_seen`/`bytes_dropped`.
8. **Prealloc bounds & `uncovered_head.first_seq` (`compact_ring.rs`, `04_snapshots_frames.inc`):** caps `decompress_bytes` initial `Vec::with_capacity` to `min(raw_len, data.len()*4, 65_536)` and `JV_ARR` to `n.min(64)`; stores `uncovered_head_first_seq` in header slot `[96..104]` (fallback `1` if `0`); `recover_ring` reports `"ring_dropped"` when `RING_FLAG_WRAPPED == 0`.
9. **Multicore sync erasure & `harness_c` consistency (`driver.rs`, `shared.rs`, `build/mod.rs`):** keeps recording enabled for `slime_task_`, `slime_chan_`, `slime_lock_`, `slime_par_for_reduce` and exposes `should_enable_recording(llvm_ir, harness_c)` used consistently across `shared.rs` and `build/mod.rs`.

**Round 2 verification results (Linux x86-64, exact merged HEAD):**

```text
python3 runtime/tools/amalgamate.py --check
  # runtime amalgamations fresh: 10 files
core=4126/4126 (budget 8000), full=47092/47120

clang -std=c11 -O2 -Wall -Wextra -Werror -pthread -Iruntime/slime-rt-record -Iruntime/slime-rt-io -c runtime/slime-rt-record/slime_runtime_record.c -o /tmp/t02_rec_base.o
clang -std=c11 -O2 -Wall -Wextra -Werror -pthread -DSLIME_RECORD_HEAP=1 -DSLIME_STORE_RECORDING -DSLIME_CAP_DB_ACTIVE -Iruntime/slime-rt-record -Iruntime/slime-rt-io -Iruntime/slime-rt-store -c runtime/slime-rt-record/slime_runtime_record.c -o /tmp/t02_rec_db.o
  # C_WARN_CHECK_OK (0 warnings both configs)

t02_r2_mm_adv.c (policy parity, oversized single + batch ev_cnt=3 seq 10..12,
  stop_keep_prefix latch, wrap header commit + fseq/lseq, counters flags=0, sample_every=3):
  # ASan+UBSan: T02_R2_MM_ADV_PASS
  # TSan:       T02_R2_MM_ADV_PASS

cargo test --locked -p slime-replay
  # all 27 test binaries + doc-tests passed, 0 failed
  # incl. t02_proof_first 8/8, t02_recording_complete 5/5 (new R2 test), t02_compact_ring 4/4, fuzzer 3/3
cargo test --locked -p slime-llvm --lib recorded_heap          # 2 passed; 0 failed (1.34s)
cargo test --locked -p slime-llvm --test t14_native_record_link # 2 passed; 0 failed (1.32s)
cargo test --locked -p slime-cli --test t01_cross_engine_identities # 1 passed; 0 failed (1.47s)
cargo test --locked -p slime-cli --test t02_recording_e2e       # 4 passed; 0 failed (4.53s)
cargo test --locked -p slime-cli --test t14b_cli_record_e2e build_release_links_recorder_only_with_record_flag
  # 1 passed; 0 failed (2.89s)

Erasure check (target/release/slime --target native --release vs --record):
  ERASURE pure:  off=4832(c651954e48ff,rec=False)  on=4832(c651954e48ff,rec=False)  same=True
  ERASURE tight: off=4976(871a84a72bdf,rec=False)  on=4976(871a84a72bdf,rec=False)  same=True
  ERASURE clock: off=5080(d30330e1902f,rec=False)  on=89136(af0b0e9e1454,rec=True)  same=False

SLIME_BIN=target/release/slime python3 bench/v008/cases/record_delta.py --slime target/release/slime
  # Verified fresh SQLite snapshot bytes, growth, fallback and limits.
  # slime-rt-store recording/prestate + fault matrix + 5-barrier crash-reopen tests PASS
  # Verified all 268 events across 64 overlapping intervals, slot reuse and overflow.
  # Verified four ordered HTTP exchanges across coalesced and fragmented callbacks.
  # Verified 4,096 allocations from eight concurrent workers.
SLIME_BIN=target/release/slime python3 bench/v008/cases/record_policy.py --slime target/release/slime --out /tmp/t02_pol
  # limit-0 / limit-4096 / ring-short / ring-zero prove+test -> E_INCONCLUSIVE_TRUNCATED ['incomplete_recording']
  # Native policy, retention, truncation and publication checks passed

bash tools/check_docs_codeblocks.sh
  # OK: verified 95 slime code blocks (check=11, run=47, compile_fail=37, ignore=0, legacy_spec_fragments=0)
cargo clippy --locked --workspace --all-targets -- -D warnings
  # 0 warnings, 0 errors (23.98s)
```

### 6. Round 3 Review Fix (`3a19795c` + merged `7d09e3f4`)

Fixed the single remaining P0 crash-consistency defect from `#1093` and the optional `parse_policy` reset hygiene:

- **`runtime/slime-rt-record/parts/slime_runtime_record/04_snapshots_frames.inc` (`mm_ring_write_rec`):** when wrap eviction leaves `s_mm_meta_n == 0` with `wskip > 0`, writes `WRAP_MARKER` (`UINT32_MAX` when `wskip >= 4`, else zero bytes) at `phys` and advances `s_mm_wp += wskip; wskip = 0u;` before `mm_write_hdr_raw` + `msync(s_mm_base, 256u, MS_SYNC)`, guaranteeing `read_pos == write_pos` (`<= write_pos`) in the committed header slot.
- **`runtime/slime-rt-record/parts/slime_runtime_record/03_policy_redaction.inc` (`parse_policy`):** resets `s_mm_backp = -1;` at entry so direct unit callers cannot inherit stale state.

**Round 3 verification results (Linux x86-64 `boat.dev`, sandbox deleted after run):**

```text
python3 runtime/tools/amalgamate.py --check
  # runtime amalgamations fresh: 10 files
core=4126/4126 (budget 8000), full=47096/47120

clang -std=c11 -O2 -Wall -Wextra -Werror -pthread (base & full -DSLIME_RECORD_HEAP=1 -DSLIME_STORE_RECORDING -DSLIME_CAP_DB_ACTIVE)
  # C_WARN_CHECK_OK (0 warnings both configs)

t02_r3_wrap_adv.c (intercepts MS_SYNC via msync hook: asserts read_pos==write_pos==4096, fseq==0,
  WRAP=1, COMPLETE=0, drop_ev==1, uncov 1..=1, WRAP_MARKER already at phys=3016;
  also tests wskip=3 zero-fill and direct parse_policy reset without manual s_mm_backp=-1):
  # ASan+LSan+UBSan (detect_leaks=1): T02_R3_WRAP_ADV_PASS
  # TSan:                              T02_R3_WRAP_ADV_PASS

test_slime_record.c (ASan+LSan+UBSan detect_leaks=1 & TSan):
  # ALL runtime/slime-rt-record tests passed. (2/2)

cargo test --locked -p slime-cli --test t02_recording_e2e
  # 4 passed; 0 failed (6.62s)
```

## Controls

- **Failing controls:** `t02_proof_first` on `2b17d2c2` (`2/8`), `record_policy.py` (`limit-0`, `limit-4096`, `ring-short`, `ring-zero` all return `E_INCONCLUSIVE_TRUNCATED`), `cli_rewind_recovers_torn_wrapped_slmrng01_ring` (bit-flip corruption returns `verdict: "incomplete"`, `E_INCONCLUSIVE_TRUNCATED`, `corrupt_tail_bytes > 0`, `crash_dump: true`), `t14b` pure app checks zero recorder bytes even with `--record`.
- **Passing controls:** `control_default_off_redacts_headers_and_reconciles_complete`, `control_benign_substrings_not_false_positive_redacted`, `native_shop_emits_delta_snapshots_redacts_secrets_and_reports_saturation`, `native_shop_flight_history_mmap_ring_survives_sigkill_and_wraps`, `SIGSEGV` crash handler rewind (`verdict: "ok"`, `crash_dump: true`), `t14_native_record_link` 2/2, `t01_cross_engine_identities` 1/1.

## Honest Disclosures & Remaining Open Items

1. **Pre-existing unrelated failure in `t14b_cli_record_e2e.rs`:** `vm_trace_redacts_secret_arguments_writes_and_output` fails on `fea53599` with `error[E0315]: public function fail requires explicit uses { Console }` introduced by `c6c7ca68` (L06), untouched by T02.
2. **Raised-bar quiet-host & `>= 98%` proof:** On the shared Boat EPYC VM, bit-identical `tight_loop` binaries varied `0.9126–1.000`, `shop flight` was `0.9568` (`c=1` pre-`DbTx` cut) / `1.0810` (`c=4`), `w5 flight` was `0.9734` (`c=1`) / `0.9922` (`c=4`), and standalone `apps/slime_asteroids/main.slime` is a `--lib`/`--window` target (not a standalone executable, so no direct game binary throughput run was recorded). Quiet-host 30-pair `>= 98%` qualification across Order service, Shop, a game, and tight compute loop remains open.
3. **Ring size in live C (`SLMRNG01`):** The pre-PR-#249 numbers above (`w5 c=1` `56.47 MB`, `shop` `68.89–69.27 MB`, emitting `REC_TAG_JSON_BATCH`) are **superseded** by PR #249 R2 (`3b09f034`, merged `a996ef03`): `mm_encode_batch_v1` (`REC_TAG_BATCH = 1`) is wired directly into `runtime/slime-rt-record/parts/slime_runtime_record/04_snapshots_frames.inc:760-791` (`tag=3` retained only as an error/OOM fallback), bringing all four measured cells well under `50 MB / 10 min` (`shop` `20.06–20.14 MB`, `w5` `22.38–28.31 MB` on `404a3db3`; `t02_recording_e2e.rs:452-464` asserts `tag1 > 0 && tag3 == 0 && projected_mb < 50.0`). Complete mode (`SLMRUN02`) remains `888.93 MB` (`shop`) / `2,145.09 MB` (`w5`) per 10 min by design (full unpruned table snapshots).
4. **Opt-in flag vs default-on:** Explicit `--record`/`--record-runtime` is still required on effectful programs; `ir_uses_recordable_effect()` guarantees pure programs link zero recorder bytes even when `--record` is supplied.
5. **Platforms & scorecard:** Phase 2/3/erasure macOS ARM64 rerun deferred per `#840`; Windows x86-64 and Linux ARM64 unrun; full `A01, A03, A04, A07, A09, A17, A18, A20, A22, A23, A26, A30, A36` campaigns remain outside this PR.
6. **Hygiene:** Zero `SLIME_PERF_OVERRIDE` env use, `tools/ci_perf_baseline.json` untouched, zero `/Users/` paths.

## Addendum — Default-On Flight Recording for Effectful Native Builds (`v0.1.0/fix/y07-t02-y08-missing-functionality`)

- **Change (`crates/slime-cli/src/commands/build/mod.rs`, `crates/slime-cli/tests/t14b_cli_record_e2e.rs`):**
  - Defaulted `record = record_opt.unwrap_or(target == BuildTarget::Native)` while keeping explicit opt-out via `--no-record` and `--record=off|0|false` (and explicit opt-in aliases `--record`, `--record-runtime`, `--record=on|1|true|flight|auto`).
  - Rejected explicit `--record` on non-native targets while allowing default builds on web/c/etc. without error.
  - Gated release binary stripping and JSON `"record":true` reporting on `req.record && should_enable_recording(&ir_for_link, Some(&harness))`, preserving strict `+0 B` erasure and stripping on pure programs (`fn main() -> i32 { 42 }`).
  - Kept `crates/slime-cli/tests/golden/help.txt` and `native_output/build_graph.rs` untouched.
- **Verification (`Darwin arm64`, `rustc 1.100.1`, LLVM/Clang `23.1.8`, Node `v26.15.1`):**

```sh
cargo test --locked --offline --release -p slime-cli --test t14b_cli_record_e2e --test t02_recording_e2e --test b05_libm_and_sweep -- --test-threads=1
SLIME="$CARGO_TARGET_DIR/release/slime" node tools/release_size.mjs
cargo clippy --locked --offline --no-deps -p slime-cli --bin slime --test t14b_cli_record_e2e -- -D warnings
```

  - `t14b_cli_record_e2e`: **11/11 ok** (`3.10s`, effectful native default links recorder; `--no-record` and `--record=off` omit it; pure `--release` stays `+0 B`).
  - `t02_recording_e2e`: **4/4 ok** (`4.71s`).
  - `b05_libm_and_sweep`: **1/1 ok** (`0.06s`).
  - `release_size.mjs`: `size web minimum 83 / 59551 / 15666`, `size native minimum 33528 == unused 33528 == used 33528` (no growth on pure minimal native/web binaries).
  - `clippy --no-deps -p slime-cli --bin slime --test t14b_cli_record_e2e -- -D warnings`: **0 warnings, 0 errors**.
- **Still open:** quiet-host 30-pair `>= 98%` throughput qualification across services, game binary, and compute loop; Windows/Linux ARM64 reruns.

## Wave 1B Addendum — Default `RecordMode::Failed` for Effectful Service Handlers

- **What changed:** Added `mir_has_effects` in `crates/slime-cli/src/commands/shared.rs` (matching `Statement::CapabilityCall { .. } | Statement::Print { .. }`) and updated `crates/slime-cli/src/commands/run/mod.rs` so that when `!no_record && save_run.is_none() && !record_clock && has_service_handler && mir_has_effects(&mir)` (where `has_service_handler` checks `mir.func_by_name("handle_request").is_some_and(|f| f.param_count == 8)`), `explicit_record_mode` defaults to `Some(RecordMode::Failed)`.
  - Pure programs stay `None` (recording off, `+0 B` overhead).
  - `--no-record` and `--record off` opt out cleanly.
  - `show_record_fields = record_mode_opt.is_some()` preserves backwards-compatible JSON output (`crates/slime-cli/tests/golden/commands/run/json.txt` unchanged).
- **Focused verification:**
  ```sh
  cargo test --locked -p slime-cli --test t14b_cli_record_e2e
  cargo test --locked -p slime-cli --test b04_run_handoff
  cargo test --locked -p slime-cli --test v007_proof_matrix_e2e
  cargo test --locked -p slime-cli --bin slime run_help_lists_and_demonstrates_every_parsed_option
  cargo clippy --locked --no-deps -p slime-cli -- -D warnings
  ```
  - `t14b_cli_record_e2e`: **11/11 PASS** (`13.38s`).
  - `b04_run_handoff`: **2/2 PASS** (`6.89s`).
  - `v007_proof_matrix_e2e`: **1/1 PASS** (`4.18s`).
  - `run_help_lists_and_demonstrates_every_parsed_option`: **1/1 PASS** (`0.00s`).
  - `clippy --no-deps -p slime-cli -- -D warnings`: **0 warnings, 0 errors**.
- **Scope note:** Default-on `RecordMode::Failed` applies to 8-arg `ServiceOutcome` `handle_request` services (matching `record_service_run_if_enabled` ABI requirements) rather than ordinary `main()` binaries, which would otherwise trigger `E_INCONCLUSIVE_UNSUPPORTED_EFFECT` when `--save-run` is combined with arbitrary CLI programs. Quiet-host 30-pair throughput qualification and Linux/Windows reruns remain open.
