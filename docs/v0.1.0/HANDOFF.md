# Slime 0.1.0 handoff · January 2, 2027

**Consolidated Helium v2 candidate frozen on `v0.1.0/integration` at [`b5cea851e98059e8f4a3dc54c5988cc147ea5fd0`](https://github.com/robzilla1738/slime/commit/b5cea851e98059e8f4a3dc54c5988cc147ea5fd0).** Internal `Q10` decision: **`HOLD`**. Publication authorized: `false`. Do not merge to `main`, tag, or release without explicit owner authorization.

## Current consolidated state

- **21 independently reviewed Helium v2 tracks + 2 consolidation fixes (`fix-consolidate`, `fix-lsan`)** merged onto `v0.1.0/fix/helium-v2-staging` (`c820c074`, on top of `64783de0`) and promoted via normal `--no-ff` merge into `v0.1.0/integration` (`b5cea851`).
- **Ledger snapshot [`058bcb569260`](https://github.com/robzilla1738/slime/commit/058bcb569260d5cb8b0784ca8b2ad920003fc0d8):** `94` accepted, `82` provisional (`56` missed targets), `1` building (`Q10` held by `helium-candidate`), `0` in review, `0` held, `0` unclaimed.
- **Feature tracker ([FEATURES.md](FEATURES.md)):** **`172 of 177` confirmed implementations** (all Wave 2A & Wave 2B provisional software gaps closed where achievable in-tree). Four orders remain honestly **`Missing functionality`** pending raised-bar / stretch / external targets:
  - `D09`: AV1 10/12-bit + super-res + film grain, HEVC multi-tile/dep-slice/LTR/Main10/Main12, H.264 LTR/MMCO/lossless/Direct_4x4, VP9 P1/P3/scaled, MP1/MP2 + ISO CRC-16, Opus PLC/DTX + FFT IMDCT, standalone fMP4 + misplaced `pssh` rejection, OpenType ctx 1/2 + GDEF mark sets + UAX #9 Bidi, SVG CSS3 combinators/selectors/inheritance, plus compiler `-34.07%` PNG / `-45.41%` JPEG. Open: official conformance vectors, 1B fuzz/format, `1.2x` stretch perf (Opus `1.83x` paired / `4.02x` on 20s batch), Windows/Linux media CI.
  - `Z01`: `@once const` 4-engine lazy storage, capturing `Fn`/`FnOnce`/`FnMut`, Wasm32 closure exports, `SLIME-26` `11,647/14,765` (`78.88%`, `slime-mir` `0` `E0212`/`E0210`/`E0203`/`E0202` cycles), `CRATES-20` `934/1,299` (`71.90%`). Open: `SLIME-26 >= 90%`, `slime_check_ok > 0`, dynamic `OnceLock::get_or_init(f)` surface API, `OPEN-100`.
  - `Z02`: Blood **20/20** pinned packages `100.00%` clean (`jwt` `43/43`, `jsonrpc` `40/40`, `math/dmat` `74/74`), C/Go/TS **100%** 60-module 4-engine parity, unmodified Go 1.27.5 stdlib **85.97%** (`619/720`). Open: `log`/`kv` runtime capabilities, 5 cyclic `math/constructs` tests at 512-frame cap, uncached offline `open20_{c,go,ts}_summary.json`.
  - `Z03`: standalone self-hosted `slimec` (`26 modules, 0 diags`), **cross-OS bit-identical `stage2.c == stage3.c` macOS ARM64 == Linux x86-64 (`6,440,583 B`, `fb8057b36101258c215487f5fb71db134806c334499465084d7e69423bfa8bad`)**, `04_landing_flight` 5/5 VM + 5/5 Native, `377/377` VM + `377/377` Native corpus, standalone LLVM 23 IR + WGSL/MSL GPU emitters, incremental DB + stdio LSP (`4.79 ms` warm p50 / `5.21 ms` p95 on `111,079` lines; Lane B `4.98 ms` on `6b140246`), explicit `|...| -> T` closure return types. Open: Wasm `Clock`, non-Apple GPU validation, Rust compiler replacement decision.
- **Consolidated verification (details in [Q10/README.md](evidence/orders/Q10/README.md)):**
  - **Lane A (`6b140246` + all 8 fixed in `20964489`, reviewed `5752aa8f`):** `0w/0e` workspace + `inproc` + `slime-net-ffi` (default & `secure-h3`) Clippy, `slime-wasm` `15/15`, `slime-gpu/inproc` `11/11`, `1,413` workspace bins / `5,950` passed (`8` genuine failures all fixed & re-verified; `4` env/load items all PASS standalone).
  - **Lane B (`6b140246`):** `check_contracts.py` EXIT 0 (`721` exports, `4,151/8,000` `slime-rt-c`, `46,351/46,397` full runtime), `spec_facts.py --check`, `check_docs_codeblocks.sh` (`106` blocks), `validate_editor.mjs`, `Y11` **`1,095/1,095 (100.0%)`**, `ecosystem_audit.py --strict-trusted` **`308/308` (`641` tests)**, Z03 (`stage_bootstrap.sh` + all suites), D09 (`33/33` VM + `33/33` JIT + all 15 suites incl. `46/46` blind audio), W01 cross-crate pairing.
  - **Lane C (`6b140246` / `75b58e8d` / `3336c75b` E2B Linux x86-64):** `336/336` runtime sanitizers (`0` failures; `sdl3` absent on headless image), cross-OS bit-identical `stage2.c` (`fb8057b3...`), `helium2_wave2b_llvm` `7/7`, `test_compiler.py` `5/5`, Linux ASan+LSan `23/23` (`0` leaks, `0` double-drops after `fix-lsan`).
  - **Lane D (`c820c074` solo Mac):** `tools/perf_gate.sh` **`6/6 PASS, 0 noisy`**, D09 paired **`-34.07%` PNG / `-45.41%` JPEG**, live Apple M5 Max Metal 4 `test_inproc_parity.py` PASS + `verify_gpu.mjs` **`1M@258fps`** + `verify_x09.py` `84/84`.
- **Owner decisions & remaining external work:**
  - Release `slime` binary size: `40,393,456 B` (`c820c074`) vs `64783de0` (`39,859,952 B`, **`+1.34%`** > 1% cap), vs `cdc18ee3` (`32,885,376 B`, **`+22.83%`** > 1% cap), vs `tools/ci_perf_baseline.json` (`40,722,312 B`, **`-0.81%`**).
  - Compact Linux x86-64 SDK kit `12,992,364 B` (`Q09`, unchanged `10,000,000 B` cap); `C01` full runtime `46,351` vs brief's `8,000` target; `Z01 >= 90%`; `Z06` `0/45` owner moonshot dossier; `OWNER-LIST.md` hardware/people/money/keys (untouched past candidate freeze per `verify_candidate.py` rules).

## Prior consolidated candidate (`b93a3c68` — January 1, 2027)

- **41 independently reviewed Helium branches merged** into `v0.1.0/fix/jan-progress` (`1ebe028b`) and consolidated via normal `--no-ff` merge into `v0.1.0/integration` (`b93a3c68`). `v0.1.0/development` fast-forwarded to `b93a3c68`.
- **GitHub PR hygiene:** reduced from `114` open PRs down to `1` (`#609` draft on `v0.1.0/work/Q10-decide-v0-1-0-on-one-immutable-candidate`, updated in place for this `Q10` submission).
- **Ledger snapshot [`3358f988ec0c`](https://github.com/robzilla1738/slime/commit/3358f988ec0c0b677318f8e8249f5a8f872025c6):** `94` accepted, `82` provisional (`56` missed targets), `1` building (`Q10` held by `helium-candidate`), `0` in review, `0` held, `0` unclaimed.
- **Pre-freeze verification on `b93a3c68`:** `0w/0e` workspace Clippy, `check_contracts.py` (`721` exports, `4,151/8,000` `slime-rt-c`, `46,390/46,397` full runtime), `321/321` E2B Linux ASan+LSan/TSan/UBSan (`112` entries, `unlisted=[]`), `tools/perf_gate.sh` `6/6`, `g08_hardware_matrix` `1/1` (`900` cells, `0` mismatches), `ecosystem_audit.py --strict-trusted` `308/308` (`631` tests, `0` failed), `6/6` cross-OS DDC `slimec.c` byte-identical, `tools/dist/tests` `60/60` on E2B Linux, and `bench/v010/q09/tests` `12/12`.

## Prior paused transfer point (January 1, 2027 — historical)

Work continued on [jan-progress](https://github.com/robzilla1738/slime/tree/v0.1.0/fix/jan-progress) through `11a4596d` (264 follow-ups) before the 41 Helium merges and 21 Helium v2 tracks consolidated above.

## Check commands

```sh
git fetch origin
python3 -B docs/v0.1.0/swarm.py status
python3 -B docs/v0.1.0/feature_progress.py --check
python3 -B runtime/contracts/check_contracts.py
python3 -B bench/v010/q10/verify_candidate.py --repo . --ledger-ref 058bcb569260d5cb8b0784ca8b2ad920003fc0d8
```

## Rules & continuity

- Never merge to `main`, tag, publish, release, force-push, or weaken `plan.json` / `SCORECARD.md` / `FULL_RUNTIME_RATCHET_LINES = 46_397`.
- Keep one isolated worktree and `CARGO_TARGET_DIR` per order under `.slime-local/`; set `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`.
- Always update `feature-evidence.json`, `FEATURES.md` (via `feature_progress.py`), `QUALIFICATION-BACKLOG.md`, and `HANDOFF.md` together.
- Historical stabilization notes remain in [STABILIZATION.md](STABILIZATION.md).
