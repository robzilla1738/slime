# F02 Evidence — Deliver the Whole Scalar Product

- **Order:** `F02` (`docs/v0.1.0/work/F02.md`)
- **Branch:** `v0.1.0/work/F02-deliver-the-whole-scalar-product`
- **Base commit (`origin/v0.1.0/integration` at branch start):** `2b17d2c251f2648e773c0422049c019fad3bdfa5`
- **Merged integration commit:** `4d2f9165` (includes PR #113 `native/crypto_openssl/` hotfix, P05 `cddde599`, and G11 `4d2f9165`)
- **Proof-first failing commit:** `9e64d2d7`
- **Round 1 implementation commit (Linux x86-64 full suite & Chrome measured here):** `a270ca16`
- **Round 1 submission commit:** `70e72b32` (returned for 3 concrete defects, fixed in Round 2)
- **Evidence commit:** commit containing this file (`swarm.py submit --commit HEAD`)

## Summary

Delivered the complete scalar Dispatch Live product against the frozen F01 contract (`apps/dispatch/live/CONTRACT.md`, `slime.dispatch_live` v1, schema `dispatch-live/1`) using one reusable, capability-free Slime package (`packages/dispatch_live`) shared across the native CLI, durable HTTP+SQLite server, and offline browser WebAssembly bundle. The old Dispatch app (`apps/dispatch/server`, `apps/dispatch/web`, `apps/dispatch/compute`, `apps/dispatch/replay`, `packages/dispatch_score`, and its 100,003-point workload) remains completely separate and unmodified.

No production file imports or reads `bench/v008/oracle/live_holdouts/`. Zero performance-guard overrides used and zero edits to `tools/ci_perf_baseline.json`.

## Environments & Toolchains

- **macOS ARM64:** `Darwin arm64`, `rustc 1.100.1`, `cargo 1.100.1`, Homebrew `clang` / `LLVM 23`, `node v26.15.1`, `Python 3.15.3`, Google Chrome (`--headless=new --disable-gpu`).
- **Linux x86-64 (`boat.dev --from slime-v010-base`, sandbox deleted after run):** `Linux 7.0.0-44-generic x86_64`, `rustc 1.101.0`, `cargo 1.101.0`, `/usr/lib/llvm-23/bin` (`clang` + `wasm-ld`), `node v24.22.1`, `Python 3.12.3`, `/usr/bin/google-chrome` (`--headless=new --disable-gpu --no-sandbox`).

## Proof-First Failing Control (`9e64d2d7`)

```sh
python3 -B apps/dispatch/live/tests/f02_proof_first.py
```

Observed before implementation: `Ran 6 tests in 0.021s`, `FAILED (failures=5)` — passing control `test_contract_and_oracle_control` verified F01 oracle and `examples.json`; all 5 product tests failed because `dispatch_live_cli` and `dispatch_live_server` did not yet exist.

## What Changed

1. **`packages/dispatch_live/`** (`capabilities = []`, depends on `std/crypto` with `capabilities = []`):
   - `src/lib.slime`: contract constants, typed `Location`, `Query`, `Rank`, `TopEight` (explicit `count: 0..8`, zero sentinel IDs; `id = 0` and `id = u32::MAX` are valid), `CompactPage16`, `MoveEvent`, `CapacityEvent`, `FailureCode` (all 20 wire failure codes and HTTP statuses), periodic triangular reflection (`0..32767`, period `65534`, wide `i64` arithmetic), exact wide `u64` squared distances (`0..2147352578`), stable compaction, scalar O(N) top-eight selection, `SplitMix64` fixture generator (`dispatch-live-fixture/1`), streaming pure-Slime SHA-256 `fixture_digest_sha256`, reserve/cancel contract state guards (`check_reserve_code`, `check_cancel_code`), deterministic `cpu_reference` `exact` RGB8 pixel rules, Wasm `@export` SoA/scalar ABI, and 5 pure-Slime unit tests.
   - `src/wire.slime`: shared strict canonical JSON parser and encoder (rejects duplicate keys, extra/missing keys, floats, booleans-as-ints, leading `+`/zeros, `-0`, backslash key escapes, and integer overflows before arithmetic; open-addressing `U32Set` with `u64::MAX` empty sentinel), heapsort canonicalizer, streaming `state_sha256` + `cpu_reference` RGB8 `compute_frame_data`, and shared `select_top_eight_locs` / `compact_ids_locs`.
2. **`apps/dispatch/live/cli/`** (`slime.toml`, `build.sh`, `src/main.slime`):
   - Native CLI sharing `dispatch_live` with subcommands `fixture-digest`, `query`, `compact`, `tick`, `frame` (with optional `--rgb-out` raw RGB8 export), and `run` (zero GPU, handles `1,048,579` locations cleanly). File paths are relative to `SLIME_GRANT_FS_ROOT` under Slime's rooted `Fs` capability.
3. **`apps/dispatch/live/server/`** (`slime.toml`, `build.sh`, `src/main.slime`):
   - Native loopback HTTP+SQLite server sharing `dispatch_live`, implementing `GET /health`, `/snapshot` (chunked), `/observe` (chunked canonical `Observation`), `/query`, `/frame`; `POST /query`, `/tick`, `/reserve`, `/cancel`.
   - Stores `u64` metadata (`generation`, `tick_seq`, `ledger.seq`) losslessly as 16-hex-char lowercase zero-padded `TEXT` (ASCII lexicographic order equals unsigned 64-bit order).
   - Uses `PRAGMA journal_mode=WAL`, `PRAGMA synchronous=FULL`, atomic transactions, exact `CONTRACT.md` validation orders (idempotency-first reserve, already-cancelled cancel returning stored 200 even on stale generation, atomic tick), strict `Origin` CORS, duplicate `Content-Length` / `Transfer-Encoding` rejection, canonical wire errors `{"error":"...","status":...}`, `503` replies when `BEGIN DEFERRED` or metadata read fails before headers, and a `PRAGMA data_version`-guarded in-memory snapshot cache invalidated on external commits and write failures.
4. **`apps/dispatch/live/web/`** (`build.sh`, `bundle.mjs`, `run.mjs`, `compute.mjs`, `index.html`, `style.css`, `client.mjs`, `test.mjs`):
   - Thin browser UI calling the Slime-compiled `dispatch_live.wasm` module directly (zero scoring, reflection, compaction, top-8, or SplitMix64 rules duplicated in JS).
   - Loopback runner (`127.0.0.1:8792` / `8793`, disjoint from old Dispatch `8790` / `8791`).
   - Self-contained offline single-file HTML bundler (zero external CDN or npm deps; enforces A16 `<= 1 MiB` gzip).
   - Supports pending reservation persistence in `localStorage` for lost-response retry across reload, stale-read recovery refresh, movement ticks, frame observation (`state_sha256` and `raster.sha256`), and `dispatch-live-receipt-trace/1` export.
5. **`apps/dispatch/live/events.schema.json`**, **`apps/dispatch/live/README.md`**, and **`apps/dispatch/live/tests/f02_proof_first.py`**:
   - JSON Schema (draft 2020-12, 34 `$defs`) for `dispatch-live-receipt-trace/1` and `dispatch-live-events/1`.
   - 7-test acceptance suite covering all 11 public seeds, `1,048,579` flagship CLI & server (no GPU), full 12-step durable trace checked by `live_receipt.check_trace` across `id=0`, stale read, idempotency mismatch, lost-response retry, reflection tick, `SIGKILL` crash/restart, cancel/repeat-cancel with stale gen, retry cancelled reserve, unknown location/reservation, two-process race `[201, 409]`, external SQLite `PRAGMA data_version` cache invalidation, `u64::MAX`/`u32::MAX` overflow boundaries, empty snapshot + 0-event tick, malformed `GET /query` matrix, CLI-vs-server byte-exact `frame` + `raster.sha256`, and startup exit codes (`2`, `12`, `13`).

## Verification Results

### Commands

```sh
slime check --locked packages/dispatch_live
slime test packages/dispatch_live --offline
slime check --locked apps/dispatch/live/cli
slime check --locked apps/dispatch/live/server
bash apps/dispatch/live/cli/build.sh
bash apps/dispatch/live/server/build.sh
bash apps/dispatch/live/web/build.sh
node apps/dispatch/live/web/bundle.mjs
node apps/dispatch/live/web/test.mjs
python3 -B apps/dispatch/live/tests/f02_proof_first.py -v
python3 -B bench/v008/oracle/test_live_oracle.py -v
bash apps/dispatch/server/build.sh
bash apps/dispatch/compute/build.sh
node apps/dispatch/bundle.mjs
node --test apps/dispatch/web/runner.test.cjs
SLIME_BIN=target/release/slime python3 -B apps/dispatch/server/verify.py
cargo clippy --locked --workspace --all-targets -- -D warnings
bash tools/check_docs_codeblocks.sh
python3 docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

### Pass/Fail Matrix

| Check | macOS ARM64 | Linux x86-64 (`boat.dev`) |
| --- | --- | --- |
| `slime check packages/dispatch_live` | OK (0 errors) | OK (0 errors) |
| `slime test packages/dispatch_live --offline` | 5/5 PASS (57.86 ms) | 5/5 PASS (95.60 ms) |
| `node apps/dispatch/live/web/test.mjs` (11/11 seeds + 1,048,579 flagship + guards + A16 budget) | PASS | PASS |
| `python3 -B apps/dispatch/live/tests/f02_proof_first.py -v` | 7/7 PASS (20.58 s) | 7/7 PASS (23.59 s) |
| `python3 -B bench/v008/oracle/test_live_oracle.py` | 21/21 PASS (2.32 s) | 21/21 PASS |
| Headless Chrome offline `file://target/dispatch-live/index.html` (`--disable-gpu`) flagship `1,048,579` top-8 | PASS `[65041, 741417, 329343, 758289, 401240, 582490, 640500, 866403]` | PASS `[65041, 741417, 329343, 758289, 401240, 582490, 640500, 866403]` |
| `apps/dispatch/live/web/run.mjs` connected loopback (`8792` / `8793`) | PASS (3 results, 7 locs) | not separately run |
| Old Dispatch `runner.test.cjs` | 3/3 PASS | 3/3 PASS |
| Old Dispatch `server/verify.py` (incl. 100,003-point WAL stream + 5 crash barriers) | 4/4 PASS | 4/4 PASS |
| `cargo clippy --locked --workspace --all-targets -- -D warnings` | 0 warnings | not run |
| `tools/check_docs_codeblocks.sh` | 95/95 PASS | not run |
| `swarm.py verify --against origin/v0.1.0/integration` | clean | not run |

Note: post-merge (`cddde599`) lockfile refresh for `std/crypto`'s 1-line comment update in PR #113 was re-verified on macOS ARM64 with `slime check --locked` on `dispatch_live`, `dispatch_live_cli`, and `dispatch_live_server`, plus full re-runs of `slime test`, `web/test.mjs`, and `f02_proof_first.py`.

## Artifact Sizes & Scalar 1,048,579-Location Performance (No GPU)

### Artifact Sizes

| Artifact | macOS ARM64 | Linux x86-64 | Reproducibility |
| --- | --- | --- | --- |
| `dispatch_live.wasm` | 17,877 B raw / 7,374 B gzip | 17,877 B raw / 7,374 B gzip | identical raw size |
| Offline `target/dispatch-live/index.html` | 193,884 B raw / 76,899 B gzip (Node 26) | 193,884 B raw / 77,160 B gzip (Node 24) | `sha256: 269ce304d63734cbb2b0bb225599a1293cb6300e0e243c0dfb5e4fa0a7c343fc` (byte-identical) |
| `dispatch_live_cli` (`--no-strip`) | 141,472 B (71,020 B code) | 123,872 B (86,223 B code) | native Mach-O / ELF |
| `dispatch_live_server` (`--no-strip`) | 259,112 B (161,960 B code) | 293,936 B (200,180 B code) | native Mach-O / ELF |
| Old Dispatch `dispatch_score.wasm` | 932 B raw / 478 B gzip | 932 B raw / 478 B gzip | unchanged |
| Old Dispatch `target/dispatch/index.html` | 94,163 B raw / 38,006 B gzip | 94,163 B raw / 38,517 B gzip | `sha256: 546ebd28156dc171040b6f238e1769aaf0115ac3463e68228b6b0255c0c57801` (byte-identical) |
| Old Dispatch `dispatch` (`--no-strip`) | 152,808 B (76,676 B code) | ELF built clean | unchanged |

### 1,048,579-Location Scalar Measurements (`seed = 1048579`, zero GPU)

| Measurement | macOS ARM64 | Linux x86-64 |
| --- | --- | --- |
| CLI `fixture-digest` (pure-Slime SHA-256 over ~78 MB stream) | 311.5 ms | 314.2 ms |
| CLI `run` (digest + alloc + 4 full top-8 queries) | 345.3 ms | 395.3 ms |
| Server SQLite seed (`PRAGMA synchronous=FULL`, WAL, `19,263,488 B` DB) | 518.1 ms | 880.9 ms |
| Server `GET /query` cold (SQLite load 1M rows + top-8) | 200.4 ms | 251.9 ms |
| Server `GET /query` warm (10 calls, `data_version`-guarded cache) | 4.83 ms min / 4.99 ms med | 4.83 ms min / 5.32 ms med |
| Server `GET /frame` (top-8 + full ~78 MB `state_sha256` + `16x16` RGB8 `raster.sha256`) | 324.4 ms | 297.9 ms |
| Node Wasm `fixture_query_top8` (O(1) memory, zero GPU) | 13.2 ms | 10.2 ms |

## Scorecard Rows Selected for F02

| Row | Applicability in F02 | Status |
| --- | --- | --- |
| A01 Correctness | Exact contract parity across CLI, server, Wasm, and offline Chrome vs independent F01 oracle & receipt checker | Verified in F02 scope (7/7 Python, 5/5 Slime, 21/21 oracle, Wasm parity, Chrome offline, old Dispatch 4/4) |
| A10 Resident Dispatch | Preserve separate 100,003-point old Dispatch behavior and build/verification | Old Dispatch untouched & verified intact; GPU adapter latency/readback remains for F03/hardware |
| A11 Placement | Scalar plan established as baseline for F03 auto-placement comparisons | Scalar baseline measured (no GPU); multi-path auto/forced placement belongs to F03 |
| A12 Dispatch Live | `1,048,579` moving points, exact top eight, durable ledger at every checkpoint, `cpu_reference` `exact` frame | Scalar/no-GPU end-to-end verified; physical GPU resident 1,000-frame p99 `<=16.67 ms` and `<=64 B` readback belong to F03/hardware |
| A16 Installation and growth | Dispatch browser `<= 1 MiB` gzip excluding dataset; old Dispatch untouched | Offline bundle `76,899 B`–`77,160 B` gzip (`7.20 KiB` Wasm gzip), ~13.6x under `1,048,576 B` cap |
| A21 Portability and adoption | One shared pure Slime package running on macOS ARM64, Linux x86-64, and browser Wasm | Verified on macOS ARM64, Linux x86-64, Node Wasm, and headless Chrome; Windows/other hosts deferred |
| A22 Recovery | Lost-response retry, stale-read recovery, `SIGKILL` crash/restart, two-process race, overflow rejections | Verified in F02 functional suite; 7,200 s endurance soak remains separate |
| A24 Application breadth | Complete working scalar reference across CLI, durable server, and offline browser with replayable schema | Verified; independent second-operator repeat belongs to F04 |

## Round 2 Review Fixes (after `70e72b32`, merged `4d2f9165`)

Fixed all 3 Round 1 blind-review defects:

1. **`packages/dispatch_live/src/wire.slime` (`parse_tick_json`):** added iterative depth-bounded (`<= 64`) `skip_json_value` so `events` array syntax is scanned and `count == len(events)` is checked (returning `truncated_tick`) before per-event `parse_tick_event_at` / `DuplicateTickTarget` validation, matching `live_oracle.py::validate_tick` exactly. Verified with 11/11 CLI edge cases plus server regression tests in `f02_proof_first.py`.
2. **`apps/dispatch/live/server/src/main.slime` (`parse_query_params`):** reject trailing `&` on both `GET /query` and `GET /frame` (`400 {"error":"malformed_query","status":400}`).
3. **`apps/dispatch/live/web/client.mjs`:** added `resolveApiPort` validating `?apiPort=` strictly against `/^\d{1,5}$/` and `1..65535` (preventing `?apiPort=80@evil.example` host hijack; falls back to `"8793"`) and `loadStoredPending` wrapping `localStorage` JSON parse/shape checks in `try/catch` and removing corrupt entries. Verified in `apps/dispatch/live/web/test.mjs`, Node unit checks, and headless Chrome (`file://target/dispatch-live/index.html?apiPort=80@evil.example` -> exact flagship top-8).

Round 2 macOS ARM64 rebuild & checks: `slime test packages/dispatch_live --offline` **5/5** (`54.11 ms`), `slime check --locked` OK on `dispatch_live` / `dispatch_live_cli` / `dispatch_live_server`, `dispatch_live.wasm` **17,877 B raw / 7,374 B gzip** (unchanged), offline `index.html` **194,519 B raw / 77,068 B gzip** (`sha256: eda6314a1a3091746c29831600dd1096be4349c14c8f8830afd73bfbb896a76e`), `dispatch_live_cli` **141,616 B** (`73,964 B` code), `dispatch_live_server` **259,256 B** (`164,904 B` code), `node apps/dispatch/live/web/test.mjs` **PASS**, `python3 -B apps/dispatch/live/tests/f02_proof_first.py -v` **7/7 PASS (`19.498 s`)**. Note: Linux x86-64 `boat.dev` results above were measured on Round 1 (`a270ca16`); Round 2 uses only pure Slime/JS changes re-verified on macOS ARM64.

## Remaining Risks & Open Scope (Outside F02)

- **Multi-path execution & physical GPUs (F03):** SIMD, parallel worker, WebGPU, Vulkan/Metal/D3D12, auto placement, forced device loss, and Rust host consumer belong to F03.
- **Independent operator repeat & offline kit packaging (F04):** Second-person clean-kit reproduction and incident walkthrough belong to F04.
- **Playwright full browser interaction suite:** Connected `run.mjs` UI was verified via HTTP/API fetch smoke, and offline `file://index.html` was verified in real headless Chrome (`--dump-dom` confirming exact DOM top-8 for `1,048,579` locations); automated click-through Playwright tests for the connected UI buttons (`Reserve` -> drop -> reload -> `Retry` -> `Cancel` -> `Tick`) were not added because Playwright is not installed in the checkout.
- **Large snapshot file reads in CLI/server:** Slime's rooted `Fs.read_bytes` enforces a 16 MiB `SLIME_FS_BUF_MAX` cap; `1,048,579`-location runs use streaming `--seed`/`--count` generation instead of reading a ~78 MB JSON file through `Fs.read_bytes`.
- **Single-process SQLite `PRAGMA data_version` cache invalidation:** Verified against an external SQLite writer; warm `GET /query` does not hold a cache lock across requests. `GET /frame` on `1,048,579` points takes ~300 ms because it hashes the full ~78 MB canonical snapshot on every frame request.
- **Windows x86-64 / Linux ARM64 / 7,200 s endurance soak:** Not run in F02.
- **Native `--no-strip` binary sizes:** Reported unstripped (`123.9–293.9 KiB`); `ci_perf_guard.py` protected binaries are untouched because no compiler, runtime, stdlib, or old Dispatch file was edited.

## Reproduce

```sh
python3 -B apps/dispatch/live/tests/f02_proof_first.py -v
node apps/dispatch/live/web/test.mjs
python3 -B bench/v008/oracle/test_live_oracle.py -v
```
