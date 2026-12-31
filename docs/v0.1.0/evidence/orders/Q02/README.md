# Q02 · Prove cross-engine correctness

Order: `Q02` (`qual-correct`, Stage 4, targeting `v0.1.0/integration`)  
Author ledger identity: `helium-q07`  
Base snapshot tested: `706a95cc2dcc63e234681e77aa4a4ed1f7420807` (merged with latest `origin/v0.1.0/integration` before PR submission)  
Review gates referenced: `A01`, `A03`, `A07`, `A10`, `A17`, `A18`, `A19`, `A20`, `A21`, `A22`, `A23`, `A25`, `A26`, `A32`, `A34`, `A43`

## Machine & toolchain

- Host: `Darwin 27.3.0 arm64`
- Rust: `rustc 1.100.1 (20ddd0171 2026-11-25)` (`CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`)
- C / Clang: `Homebrew clang version 23.1.8`
- Node: `v26.15.1`
- Python: `Python 3.15.3`
- Git: `git version 2.56.1`

## Compiler binaries & size cost

| Build | Commit | Bytes | SHA-256 | What ran on it |
| --- | --- | ---: | --- | --- |
| Pre-fix release `slime` | `706a95cc` | `31,639,728` | `55d0bee37d490847d60df480da936691e6b2227bbbe3f4643cddd89d06d86dc7` | Full 15-stage campaign, initial 15-stage smoke campaign, `slime-mir` 25/25, `slime-gpu` Metal 17/17, `run_corpus.py` (17/19), `check_everyday.py` (31/40) |
| Post-fix release `slime` (R1) | `7c7539f2` (base `706a95cc`) | `31,639,728` | `ddd78c56b819bed482cdcd418b3aaebe18c35c23a8b2d1bc7c80118e30b0e99f` | `run_corpus.py` (**19/19**), `check_everyday.py` (31/40), post-fix 15-stage smoke campaign, `slime-mir --lib borrow` (13/13), 44/44 ownership/borrow/cleanup tests, `q02_jit_reverify_last_use` (5/5) |
| Post-fix release `slime` (R2) | Q02 R2 (incl. merged `78d5e6c7`) | `33,124,128` | `0ad4048e6992092a184fe8ef2d990d55b15f10c5b951f06224e7aecc9bc4d8c9` | `q02_jit_reverify_last_use` (**6/6**), `d07_cleanup_proof` (**4/4**), `d07_user_drop_e2e` (**16/16**), `slime-mir --lib borrow` (**13/13**), `run_corpus.py` (**19/19**), `q02_matrix.mjs` smoke (with cache assertion), live CLI `impl Drop` VM/JIT/native parity (`0, 2, 1`) |

Binary size delta (R1 on fixed base `706a95cc`): `0` bytes (`0.00%`, within the 1% guard). R2 (`33,124,128` bytes) additionally links merged `v0.1.0/integration` (`78d5e6c7`, incl. `slime-verify` C05, `slime-port` Z02, K02, Y03, Y07, X08, T09, Q07).

Note on coverage split: `conformance_full` (100k/10k) and `q02_matrix_full` (64 cases) ran on the pre-fix binary `55d0bee3...` before the 2-file MIR liveness reverification fix below, and were not re-run in full after the fix. On the rebuilt binary `ddd78c56...`, all 15 smoke stages (including `conformance_smoke`, `mixed_smoke`, `channels_smoke`, `boundary_smoke`, `q02_matrix_smoke`, `semantics`, `float_oracle`/`float_audit`, `text`/`text_audit`, `v007_cross_backend`), `run_corpus.py` (19/19), `check_everyday.py` (31/40), `q02_jit_reverify_last_use` (5/5), and 57/57 `slime-mir` borrow/ownership/cleanup tests passed.

## Defect caught and fixed (root cause)

### Before vs after

| Check | Before (`55d0bee3...`) | After (`ddd78c56...`) |
| --- | --- | --- |
| `bench/v010/failure-corpus/run_corpus.py run` | **17/19 passed, 2 failed** (`counterparts/loop_last_use` and `counterparts/entry_last_use` failed `run jit: exit 1 != 0`; VM and native passed) | **19/19 passed, 0 failed** (`exit 0`) |
| `crates/slime-lower/tests/q02_jit_reverify_last_use.rs` | Fails on JIT reverification (`E_ALIAS_CONFLICT` on `loop_last_use` and `entry_last_use`; `move_last_use` control passes) | **5/5 passed** (`0.04s`): `loop_last_use`, `entry_last_use`, `move_last_use` (control), idempotent double `verify_all`, `negative_control_use_after_move_still_rejected` |
| `slime-mir` ownership/borrow/cleanup tests | — | **13/13** `--lib borrow` + **44/44** integration tests (`c7_review_ownership_flow` 2/2, `d07_cleanup_proof` 4/4, `l02_mir_borrow` 12/12, `l02_place_model` 2/2, `l02_review_mir` 18/18, `r04_edge_alloc` 1/1, `r04_sparse_cfg` 1/1, `r18_ownership_exits` 2/2, `r18_ownership_order` 2/2) |
| `cargo clippy --locked --offline -p slime-mir --lib -- -D warnings` | — | exit `0` |
| `cargo clippy --locked --offline -p slime-lower --test q02_jit_reverify_last_use -- -D warnings` | — | exit `0` |

### Root cause

`slime run --backend jit` (`crates/slime-cli/src/commands/run/mod.rs:411-419`) passes already-verified MIR (after `slime_lower::verify_mir` has inserted `Statement::Drop`) to `LiveSession::new` with `VerifyMode::Full`, which runs `verify_module_reusing` and `check_and_insert_drops_reusing` a second time.

In `loop_last_use` (and `entry_last_use`), `parts: Table(ElemTypeId(1))` borrows `o`. Pass 1 ends `parts`'s loan after its last use, allows `Move(o)`, and inserts `Statement::Drop { place: parts }`. On pass 2, `crates/slime-mir/src/borrow/liveness.rs:524` (`Statement::Drop { place, .. } => on_read(place)`) treated that compiler-inserted `Drop` as a read, extending `parts`'s loan across `Move(o)` and emitting false `E_ALIAS_CONFLICT` diagnostics. (`move_last_use` passed because its borrowed value `s: str` is `Copy`, so no `Drop` was inserted.)

### Fix

- `crates/slime-mir/src/borrow/liveness.rs`: added `compute_liveness_for_module`, reusing the existing `crate::cleanup::type_has_user_drop(module, &module.user_drops, &l.ty)` helper (no duplicate traversal logic) to compute per-local `drop_reads` flags. `LivePlaces::before_stmt` skips `visit_stmt_uses_and_def` only for a `Statement::Drop` whose `place.is_plain_local()` and whose type does **not** transitively own a user-written `Drop` impl (`struct_drops` / `enum_drops`, including `Table`/`Columns` element types via `module.table_types`). Projected `Drop` places and any type that may run user `Drop` code continue to call `on_read`, and `compute_liveness` passes `None` to preserve existing unit-test behavior.
- `crates/slime-mir/src/borrow/drops.rs`: `analyze_function` calls `compute_liveness_for_module(module, func, &rpo, &in_cycle)`.
- **Round 2 sibling fix (`crates/slime-mir/src/cleanup/mod.rs:746`):** `ensure_glue_fn` previously emitted `args: vec![Operand::Copy(Place::local(p_local))]` where `p_local: &mut T` (non-`Copy`), causing every Slime program with `impl Drop` to fail `slime run --backend jit` (`VerifyMode::Full` pass 2 emits `E_COPY_NON_COPY`). Replaced with a mutable reborrow (`Rvalue::Borrow { mutable: true, place: base.clone() }`) into `__drop_self_ref` passed via `Operand::Move`, matching `emit_drop_child`.
- **Separate test update (`crates/slime-mir/tests/d07_cleanup_proof.rs`):** skipped the leading `self` reborrow (`&mut *p`) in `lower_user_drops_orders_self_before_fields_and_cleans_on_assert_across_blocks` and strengthened the reverse-order assertion to `vec![Projection::Field(1), Projection::Field(0)]`.
- **Matrix hardening (`bench/v008/conformance/q02_matrix.mjs`):** added `assert.equal(relObjSha1, relObjSha2, ...)` so non-deterministic cached rebuilds fail exit status immediately.

Why this is safe: a compiler-inserted `Drop` of a plain local with no transitive user-written `Drop` impl releases only the local's own backing storage header and never executes user code or dereferences borrowed elements inside it. `checks.rs:1242-1265` continues to check linearity and write exclusivity on the dropped local itself.

## New Q02 harnesses & tests added

- `bench/v008/conformance/q02_matrix.mjs`: cross-package (`pkg_core` + `pkg_app`) vs single-package differential and metamorphic matrix with 5 variants (`base`, `alpha_renamed`, `helper_extracted`, `dead_branch`, `reordered_lets`) across 8 modes (`vm`, `jit`, `native_debug_fresh`, `native_release_fresh`, `native_release_cached`, `native_single_release`, `wasm_debug`, `wasm_release`) checked against independent JavaScript `BigInt` (exact 32/64-bit two's complement) and `TextEncoder` UTF-8 oracles. Every mismatch reports `seed=<N>` for deterministic replay. Includes 4 negative controls (`neg_oracle_tamper`, `neg_cross_pkg_type_error` `E0301@2`, `neg_move_after_use` `E0407@5`, `neg_mut_immutable` `E0405@4`).
- `bench/v008/conformance/q02_campaign.sh`: 15-stage campaign runner (smoke default or `--full`) recording per-stage exit status, wall seconds, and log path in `summary.tsv` without stopping early.
- `crates/slime-lower/tests/q02_jit_reverify_last_use.rs`: regression suite for JIT reverification idempotency, `loop_last_use`, `entry_last_use`, `move_last_use` control, and use-after-move negative control.

## Results

### Full campaign (`55d0bee3...`, 15/15 exit `0`, 847s stage sum)

| Stage | Exit | Time | Result / digest |
| --- | ---: | ---: | --- |
| `conformance_full` | 0 | 479s | `seed=539361288`, `100,000` positive, `10,000` negative (`E0301:2500, E0405:2500, E0306:2500, E0409:2500, E0407:2`), `0` duplicates, `6` curated, `400,112` backend execs, `7` edge sources / `96` edge execs, `110,013` unique sources, digest `2db13ce97911e3bb69848ca65c51b078e504a0d378dba3af85aef61be9f72bab`, `verdict=pass` |
| `conformance_full_audit` | 0 | 24s | `110013 unique source records checked` |
| `mixed_full` | 0 | 77s | `seed=9384449`, `24` pos / `24` refusals, `4,020` backend execs, corpus `d4ac3e958862aa5c3e23060aaaadd81a56357e76fa498e9a2e278ee7d7aae667` |
| `mixed_full_audit` | 0 | 0s | `Verified 4020 mixed backend executions` |
| `channels_full` | 0 | 7s | `64` channel cases × `8` executions (incl. parked Wasm) |
| `channels_full_audit` | 0 | 0s | `512` observations verified + tamper controls passed |
| `boundary_full` | 0 | 36s | `seeds=[2148059665, 181526536]`, `32` sources, `3,072` observations |
| `boundary_full_verify` | 0 | 0s | `32` sources, `3,072` observations verified |
| `q02_matrix_full` | 0 | 157s | `seed=537264130`, `64` cases × `5` variants = `320` probes × `8` modes + `64` single-package controls; fresh == cached `liblib.o` SHA-256 `fe3f9975181afbd0c8d05ad500a2c1320d6f336ae674e85d0f0b3cf6d83bd104` (`274ms` dbg fresh, `345ms` rel fresh, `372ms` rel cached); Wasm `178,154 B` debug / `53,047 B` release; 4/4 negative controls caught |
| `semantics` | 0 | 24s | `33` sources, `109` checks |
| `float_oracle` | 0 | 14s | `seed=9397249`, `150` probes, `600` backend execs, `observations.jsonl` SHA-256 `f06f6266aa8429d736429c4e99bf7ccdda52d4e348ba96b0b5795b30cec4407c` |
| `float_audit` | 0 | 0s | `PASS 150 probes across 4 backends, 15 wrong-result controls` |
| `text` | 0 | 13s | `256` backend checks + `1,114,113` native/Wasm sweep |
| `text_audit` | 0 | 1s | `2,228,482` UTF-8 backend observations verified |
| `v007_cross_backend` | 0 | 15s | `seed=0x20260007`, `4` batches × `320` fns = `1,280` generated + `60` curated = `5,360` backend execs, `0` failures |

### Post-fix smoke campaign (`ddd78c56...`, 15/15 exit `0`, 104s stage sum)

| Stage | Exit | Time | Result / digest |
| --- | ---: | ---: | --- |
| `conformance_smoke` | 0 | 18s | `45` unique sources, digest `d7002b550c0dedb85e9264e101c19372de620f9d376934cdb14dfe697da7d341`, `verdict=smoke` |
| `conformance_smoke_audit` | 0 | 0s | `45 unique source records checked` |
| `mixed_smoke` / `mixed_smoke_audit` | 0 / 0 | 6s / 0s | `2` pos / `2` refusals, `344` backend execs verified |
| `channels_smoke` / `channels_smoke_audit` | 0 / 0 | 3s / 0s | `4` cases × `8` execs = `32` observations verified + tamper controls |
| `boundary_selftest` / `boundary_smoke` | 0 / 0 | 0s / 6s | `4` sources, `384` observations |
| `q02_matrix_smoke` | 0 | 5s | `seed=537264130`, `20` probes, `4` single-pkg controls, fresh == cached, Wasm `13,498 B` dbg / `3,492 B` rel, 4/4 negative controls |
| `semantics` | 0 | 27s | `33` sources, `109` checks |
| `float_oracle` / `float_audit` | 0 / 0 | 14s / 0s | `150` probes, `600` execs, `observations.jsonl` SHA-256 `f06f6266aa8429d736429c4e99bf7ccdda52d4e348ba96b0b5795b30cec4407c`, `15` wrong-result controls |
| `text` / `text_audit` | 0 / 0 | 11s / 1s | `2,228,482` UTF-8 backend observations verified |
| `v007_cross_backend` | 0 | 13s | `5,360` backend execs, `0` failures |

Additional audit test: `python3 -B bench/v008/conformance/test_conformance_audit.py <smoke_out>/conformance-smoke` passed **5/5** (`0.769s`).

### `slime-mir` & `slime-gpu` Metal suites (`706a95cc` baseline, plus post-fix borrow/ownership suites)

- `slime-mir` release tests: **25/25 passed** — `b03_planted_faults` 1/1 (`2.99s`, 300 planted wrong optimizations), `c01_review_trusted_inventory_adversarial` 4/4 (`8.09s`), `c01_trusted_inventory` 5/5 (`0.61s`), `l13_verify_trust` 6/6 (`0.00s`), `semantics_matrix` 2/2 (`0.00s`), `v01_op_table` 7/7 (`0.09s`).
- `slime-gpu` Metal release tests: **17/17 passed** — `g05_metal_lifecycle` 1/1 (`5.01s`), `g06_metal_execution` 5/5 (`34.01s`), `m01_exact_and_tolerance` 7/7 (`0.02s`), `metal_capabilities` 1/1 (`5.06s`), `metal_readback` 3/3 (`4.72s`).
- Note: `metal_readback` built `slime_gpu_vulkan` as an explicit unsupported stub (no Vulkan headers on macOS); no Vulkan/D3D12/CUDA/ROCm hardware ran here.

### C runtime contracts, ABI, schedule, and sanitizer checks

- `runtime/contracts/test_contracts.py`: passed.
- `runtime/contracts/run_sanitizers.py --selftest`: `address`, `thread`, and `undefined` selftests all passed.
- `runtime/contracts/run_sanitizers.py` on `slime-rt-c` (`test_slime_rt`, `c01_swap_frame_tls_proof`, `test_l11_bump_zst`, `test_l11_memory`, `test_l13_primitives`) + `slime-rt-abi` (`test_p04_abi_v1`, `p04_review_abi_adversarial`): **7/7 TSan PASS**, **7/7 UBSan PASS**. ASan via `run_sanitizers.py` failed 7/7 solely because `detect_leaks=1` is unsupported on Darwin arm64 Clang (`AddressSanitizer: detect_leaks is not supported on this platform`).
- `runtime/contracts/run_sanitizers.py` on `slime-rt-tasks` (`test_slime_tasks_nested`, `c8_nested_reduce`, `s07_worker_lifetime`): **3/3 TSan PASS**, **3/3 UBSan PASS**.
- Direct Clang `clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fno-omit-frame-pointer -fno-sanitize-recover=all -fsanitize=address,undefined` with `ASAN_OPTIONS=detect_leaks=0:halt_on_error=1`: **9/9 PASS** (`c01_swap_frame_tls_proof`, `c8_nested_reduce`, `p04_review_abi_adversarial`, `s07_worker_lifetime`, `test_l11_bump_zst`, `test_l11_memory`, `test_l13_primitives`, `test_p04_abi_v1`, `test_slime_rt`).
- `bash tools/check_jit_asan.sh`: exit `1` on macOS (`Executable mapping checks require Linux with readable /proc/self/maps.`).

### Historical failure corpus & everyday suite (`ddd78c56...`)

- `bench/v010/failure-corpus/run_corpus.py self-test`: OK (`19` public cases, `4` rejected patterns, `10` sealed holdout cases, `1,167` missing Linux originals listed, `40` everyday entries in 3 separate sets).
- `bench/v010/failure-corpus/run_corpus.py run`: **19/19 passed, 0 failed** (flipped from 17/19).
- `bench/v010/failure-corpus/check_everyday.py --slime`:
  - `original_16`: `0/16` present (`not_scored_external_people_check`)
  - `reconstructed_original_16`: `12/16` `first_try_all3` and `first_try_check` (failed: `03_dates`, `04_environment`, `07_web_page`, `12_threads`)
  - `new_24`: `19/24` `first_try_all3`, `20/24` `first_try_check` (failed: `33_roman_numerals`, `37_bracket_matcher`, `38_mini_template`, `39_http_loopback`, `40_zlib_roundtrip`)
  - Identical counts on pre-fix `55d0bee3...` and post-fix `ddd78c56...` (`frozen_manifest_sha256: f0a90bab0a0b77ab254d1c79c61f4abd6e384de7a0ff96080c71cc192b086088`).

## Trusted components & independent references

- **Trusted components inventory:** `crates/slime-mir/src/trusted/inventory.tsv` — **805 rows** verified by `c01_trusted_inventory` (5/5) and `c01_review_trusted_inventory_adversarial` (4/4), holding core C budget `< 8,000` lines and ratchets:
  - `57` `core_tcb`
  - `76` `sys_primitive`
  - `19` `obligation`
  - `648` `host_capability`
  - `5` `rust_unsafe`
- **Independent reference oracles used in Q02:**
  - JavaScript `BigInt` exact 32-bit/64-bit two's-complement arithmetic oracle (`bench/v008/conformance/q02_matrix.mjs`)
  - JavaScript `TextEncoder` UTF-8 byte sequence oracle (`q02_matrix.mjs`, `text.mjs`)
  - Python `float_oracle.py` / `float_audit.py` IEEE-754 oracle with 15 wrong-result controls
  - Pure-integer IEEE-754 oracle inside `slime-gpu/tests/m01_exact_and_tolerance.rs`
  - Independent `audit.py`, `mixed_audit.py`, `channels_audit.py`, `boundary.py --verify`, and `test_conformance_audit.py` checkers
  - Frozen `bench/v010/failure-corpus/` manifest and counterparts

## Exact reproduction commands

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="$PWD/.target-q02"

cargo build --locked --offline --release -p slime-cli
cargo test --locked --offline --release -p slime-mir --lib borrow -- --test-threads=1
cargo test --locked --offline --release -p slime-mir \
  --test l02_mir_borrow --test l02_place_model --test l02_review_mir \
  --test d07_cleanup_proof --test r18_ownership_order --test r18_ownership_exits \
  --test r04_edge_alloc --test r04_sparse_cfg --test c7_review_ownership_flow \
  --test b03_planted_faults --test c01_review_trusted_inventory_adversarial \
  --test c01_trusted_inventory --test l13_verify_trust \
  --test semantics_matrix --test v01_op_table -- --test-threads=1
cargo test --locked --offline --release -p slime-lower --test q02_jit_reverify_last_use -- --test-threads=1
cargo test --locked --offline --release -p slime-gpu \
  --test g05_metal_lifecycle --test g06_metal_execution \
  --test m01_exact_and_tolerance --test metal_capabilities --test metal_readback -- --test-threads=1
cargo clippy --locked --offline -p slime-mir --lib -- -D warnings
cargo clippy --locked --offline -p slime-lower --test q02_jit_reverify_last_use -- -D warnings

SLIME="$CARGO_TARGET_DIR/release/slime"
bash bench/v008/conformance/q02_campaign.sh "$SLIME" "$CARGO_TARGET_DIR/campaign-smoke"
bash bench/v008/conformance/q02_campaign.sh "$SLIME" "$CARGO_TARGET_DIR/campaign-full" --full
python3 -B bench/v008/conformance/test_conformance_audit.py "$CARGO_TARGET_DIR/campaign-smoke/conformance-smoke"
python3 -B bench/v010/failure-corpus/run_corpus.py self-test
python3 -B bench/v010/failure-corpus/run_corpus.py run --slime "$SLIME"
python3 -B bench/v010/failure-corpus/check_everyday.py --verify-only
python3 -B bench/v010/failure-corpus/check_everyday.py --slime "$SLIME"

python3 -B runtime/contracts/test_contracts.py
python3 -B runtime/contracts/run_sanitizers.py --selftest
python3 -B runtime/contracts/run_sanitizers.py --sanitizer thread
python3 -B runtime/contracts/run_sanitizers.py --sanitizer undefined
bash tools/check_jit_asan.sh
```

## Still blocked, unrun, or unmet (honest open gaps)

Q02 is **not** claiming closure of any item below:

1. **Linux-only memory & JIT checks blocked on macOS host:**
   - `tools/check_jit_asan.sh` requires Linux with readable `/proc/self/maps` (`exit 1` on Darwin).
   - LeakSanitizer (`ASAN_OPTIONS=detect_leaks=1`) is unsupported by Darwin arm64 Clang; only `detect_leaks=0` ASan (9/9) plus TSan (10/10) and UBSan (10/10) ran locally.
2. **Other required platforms & device paths unrun on this host:**
   - Linux x86-64, Linux ARM64, Windows x86-64 MSVC, macOS x86-64, physical mobile devices, and bare-metal boards.
   - Non-Apple GPUs (`A32` requires six makers: Apple Metal ran here; NVIDIA, AMD, Intel, Qualcomm, and ARM did not run; `slime_gpu_vulkan` built only as an explicit unsupported stub).
3. **Raised bars and larger campaigns not run here:**
   - `A03` raised bar: 1,000,000 rotating distinct conformance cases (`--million`).
   - `A34`: 10,000,000-program ownership proof + 10,000,000 planted errors.
   - `A01` / missing historical originals: `1,167` missing Linux ownership originals and `16` missing original everyday tasks.
   - `check_everyday.py` failures remain open: `reconstructed_original_16` `12/16` (`03_dates`, `04_environment`, `07_web_page`, `12_threads`) and `new_24` `19/24` `first_try_all3` (`33_roman_numerals`, `37_bracket_matcher`, `38_mini_template`, `39_http_loopback`, `40_zlib_roundtrip`).
   - Post-fix `ddd78c56...` ran the 15-stage smoke campaign, `run_corpus.py` (19/19), `check_everyday.py`, `q02_jit_reverify_last_use`, and 57/57 `slime-mir` borrow/ownership/cleanup tests; `conformance_full` (100k/10k) and `q02_matrix_full` (64 cases) were executed on `55d0bee3...` prior to the 2-file `liveness.rs`/`drops.rs` fix.
4. **Other scorecard gates listed on Q02 (`A07, A10, A17, A18, A19, A20, A21, A22, A23, A25, A26, A43`):**
   - `b03_planted_faults` (300 planted faults) ran for `A43` and `c01_trusted_inventory` (805 rows) ran for `A26`. Performance/soak/study/adoption gates (`A07` W5, `A10` GPU p99/joules, `A17` F100/1M, `A18` W7/CI, `A19` 7-family peer comparison, `A20` paid agent trials, `A21` external adoption, `A22` 7,200s soak, `A23` 20 first-time devs, `A25` reason-to-switch) are not closed by Q02 and remain with their owning orders and final qualification (`Q10`/`Z06`).

## Wave 1I Addendum (9 Open `check_everyday.py` Tasks Diagnosis & Parity)

- **Branch:** `v0.1.0/feat/w1i-q06-packages-q02-everyday` (base `9d753c4b`)
- **Compiler:** release `slime 0.0.10` (SHA-256 `d9be0000fb53ed2b3c9ddb5773f10d3ece380a071e11eb8b0222fa21d3fa86b8`)
- **Frozen integrity:** `check_everyday.py --slime` verified `frozen_manifest_sha256: f0a90bab0a0b77ab254d1c79c61f4abd6e384de7a0ff96080c71cc192b086088` unchanged (`reconstructed_original_16: 12/16`, `new_24: 19/24` `first_try_all3` / `20/24` `first_try_check`, `original_16: 0/16` missing external originals). No frozen files under `bench/v009/everyday/` were edited, and none of the 9 failures are `std/` defects (all 9 are first-draft syntax/API mismatches in `bench/v009/everyday/orig/`).

| Task | Frozen `orig/` failure | `idiomatic/` fix | `vm` / `jit` / `native` on `idiomatic/` |
| --- | --- | --- | --- |
| `03_dates` | `E0406`: missing call-site `mut` on `d` in `add_days(d1, 2)` | Uses `std.time.{CivilDate, civil_from_days, day_of_year, days_from_civil, is_leap_year}` | PASS / PASS / PASS |
| `04_environment` | `E0310`: `Env.get` (capability `Env` has no built-in `get`) | `uses { Process }` + `Process.env(...)` (`SLIME_EXAM_APP=slime_cli`) | PASS / PASS / PASS |
| `07_web_page` | `E0423`: `@linear` `TcpListener` captured by `spawn` | Connects into listen backlog before `accept` (run with `--grant-net loopback`) | PASS / PASS / PASS |
| `12_threads` | `E0424`: `spawn` in `for` loop requires `tasks(max: N)` | `tasks(max: 8) { for ... { spawn { ... } } }` | PASS / PASS / PASS |
| `33_roman_numerals` | `E0405`: `fn to_roman(mut n: i32)` rejects immutable arg | `fn to_roman(n_in: i32)` with `let mut n = n_in` | PASS / PASS / PASS |
| `37_bracket_matcher` | `E0302`: unescaped `{` in `"({[]})"` | Escaped `"({{[]}})"` | PASS / PASS / PASS |
| `38_mini_template` | Compiles cleanly; prints `{name}` instead of `{{name}}` (brace escape) | Quadrupled braces `"Hello {{{{name}}}}..."` | PASS / PASS / PASS |
| `39_http_loopback` | `E0423`: `@linear` `TcpListener` captured by `spawn` (plus unescaped `{` in JSON literal) | Backlog connect + escaped JSON braces (run with `--grant-net loopback`) | PASS / PASS / PASS |
| `40_zlib_roundtrip` | `E0310`: `Vec<u8>` has no `as_mut_ptr` (plus top-level `extern "c" fn`) | `extern "c" { ... }` block + `mut comp` / `src` slices | PASS / PASS / PASS |

- **Honest status:** `bench/v009/everyday/orig/` stays untouched because `check_everyday.py` SHA-256-freezes it as the historical first-draft benchmark (`12/16` and `19/24` stay honest). All **9/9** `bench/v009/everyday/idiomatic/` counterparts pass across VM, JIT, and native with zero `std/`, `crates/`, or `runtime/` changes needed.
