# Slime v0.3 handoff

**Resume on [`codex/v0.3`](https://github.com/robzilla1738/slime/tree/codex/v0.3) · [draft PR #1](https://github.com/robzilla1738/slime/pull/1) · `0.3.0-dev.2` · RC code `f194a48`**

**Current state** — All five release-candidate qualification streams are complete (`f194a4814884a0beb48b7a7bd528f4ec88a841e0`, docs base `f88b811`), and all three Boat.dev Linux x86-64 VMs (`bx_ujsgzmaw`, `bx_g2ycqhu4`, `bx_chaw59fq`) are stopped cleanly. See the [final RC report](docs/v0.3-report.md) for the complete Ticket 01–22 evidence index, decimal byte ledger, before/after tables, failures, and permitted **Two-Way Workload Result** wording. Remaining open items are listed in [v0.3-remaining.md](docs/v0.3-remaining.md) (sealed private draw `35b72202…`, external human studies W8 / Ticket 19, Blood comparator, W7/W9 private re-registrations, `8aa21c1` Linux `sig`/`recovery` variance, W5 `c=16/32` fsync / `writerHeap` trough creep, 2 CI KVM timing/burst gates, and unavailable hardware).

- [Final RC report](docs/v0.3-report.md) — Ticket 01–22 index, byte ledger, Linux + macOS tables, honest disclosures, and Roadmap §10 claim boundaries.
- [Completion checklist](docs/v0.3-remaining.md) — checked ONLY where verified evidence closes an item; external/hardware/custody gates remain unchecked.
- [Development verification](docs/v0.3-dev2-verification.md) · [Roadmap](docs/v0.3-roadmap.md#12-release-and-publication) · [Platform matrix](docs/v0.3-platforms.md) · [Apex comparison](docs/v0.3-apex-comparison.md) · [Compat & migration](docs/v0.3-compat.md).

## Start from GitHub

Use a fresh directory. The PR base `origin/main` lacks this work. Compare commit IDs before continuing.

```fish
git clone --branch codex/v0.3 https://github.com/robzilla1738/slime.git slime-v03
cd slime-v03
git rev-parse HEAD origin/codex/v0.3
git status --short
tools/check_env.sh --verify
cargo build --locked -p slime-cli
```

Both hashes should match and status should be empty before edits. Use the [Linux preflight](docs/v0.3-linux-preflight.md) for toolchain setup (note `f194a48` prevents Clang 18 from silently auto-invoking `wasm-opt -Oz` on `wasm32` links when `binaryen` is installed, and `7fddde5` supports versioned `ld.lld-18..23` / `wasm-ld-18..23`). The [Linux kit](docs/v0.3-install.md) archive for `f194a48` is `slime-0.3.0-dev.2-f194a4814884-linux-x86_64.tar.gz` (`7,117,960 B`, SHA-256 `426303168f4470a63ea6ddc57a699ffaae38b1a74001a31b0936a5266a81b4f8`). Use commit `70c5170` for the v0.2.0 reference. Keep the PR draft and push further approved changes to `HEAD:refs/heads/codex/v0.3`.

## Ticket status (`f194a48` / `f88b811`)

| Ticket | Current state | Open work / disclosures |
| --- | --- | --- |
| 01 | **PASS** — provenance, blockers, and byte-identical replay verified (`70c5170` vs `0dc706d`) | `slime build` lacks `--target-cpu`; keep `public_development` / `formal_claims: false`. |
| 02 | **PASS** — 32/32 compiled-WASM gate, 10/10 negative controls | Retained in CI. |
| 03 | **Dev parity PASS** — `550` cases / `55,569,504` words, `18/18` W4 VM + `22` inputs, `225` groups / `68` probes | Sealed private draw `35b72202…` unopened (external custody); `blood` unavailable; W7 (`6f3c5658…`) / W9 (`e8fe8b07…`) private re-registrations open. |
| 04 | **PASS** — Linux `100k` fuzz `6/6` + `7/7`, `check_jit_asan.sh` `5/5`, 5 call-order bugs + `apex_borrow` fixed | Host ASan does not instrument emitted JIT machine code; `retain_mut` captures scalar `let mut` by value. |
| 05–07 | **Measured on Linux `0dc706d`** — **8/12** schema 5 Holm wins vs `2/12` pre-tuning (`W3` 7/8, `W2` `0.8605×` vs `rust_handle_soa`, `W4` `1.0947×`, `W6` `1.0293×`) | Two-way Slime vs Rust only (`blood` unavailable); W4 & W6 miss 10% margin; `public_development` only. |
| 08 | **PASS** — `lens_core.wasm` `33,471 B` (`0` unassigned w/ `.sym`, `734` `container_overhead`), Clang 18 `wasm-opt` fix (`f194a48`), unused-dep unchanged | `docs/v0.3-cost-api.md` still lists 6-variant `ByteCategory`; inlined bodies unattributable individually. |
| 09–10 | **PASS** — all 3 generic packages rebuilt byte-identically in `clean-dev-{1,2}` (`2,710`/`5,361`/`23,065 B`); `test_std.sh` & CI green | `Vec<Rec<T>>` non-Copy rejected (`E_BUFFER_LAYOUT`); `test_std.sh` outside checkout needs `test_streams.c`. |
| 11, 13 | **Linux PASS** — 1 GiB `slime-import` (`87,160 B`, `33,554,432` inserts, `4.24`/`4.47 MiB` RSS), clean ASan+UBSan & TSan | Unfamiliar external human run remains separate. |
| 12 | **Engineering PASS** — offline vendoring, `upgrade-diff`, `check-second-project.sh` passed in `clean-dev-{1,2}` | External developer machine trial tracked under Ticket 19. |
| 14–15 | **Correctness PASS** (`36/36` Slime & Rust on quiet `bx_g2ycqhu4`, 40/40 W5 `0` errors / `0` expired sockets, 5-min endurance `p99=4.32 ms`) | `30/40` W5 eligible (10 `p99 > 100 ms` at `c=16/32`, shared SQLite `WAL+FULL` fsync); `writerHeap` trough `+3.60 MiB` (`~66 B/req`); CI `memory-plateau.test.mjs:57` burst `+47.25 MiB`; physical power loss untested. |
| 16 | **Parity PASS** (`1,000/1,000` Linux `0dc706d` & Mac `b771b25`/`1919766`); `8aa21c1` Linux 50k leaf `33.00 ms` (`<50`), save `4.06 ms` (`<100`), M5 leaf `3.32 ms` / body `3.21 ms` | `8aa21c1` Linux AMD EPYC 50k `body` `48.54 ms`, `sig` `445.83 ms`, `recovery` `1827.03 ms` remain open; GDB `malloc_stats()` missed release symbols. |
| 17 | **Linux PASS** — GDB 15.1 + LLDB 18.1.3 + WASM maps (`symbols/debug_case` `16,120 B` + sidecar `15,328 B`) | Local macOS `(lldb) run` blocked by disabled `DevToolsSecurity`. |
| 18 | **PASS** — Linux `f194a48` & macOS `cost_parity` `3/3`, `wasm_symbols` `2/2`, offset mismatch controls rejected | None beyond `v0.3-cost-api.md` doc sync. |
| 19 | **Automated PASS** — `f194a48` Linux kit (`7,117,960 B`) + `clean-dev-{1,2}` (`18s` each, byte-identical) | Two independent **external human** clean-host exercises still open; document `test_streams.c` & `../../std` notes in `v0.3-install.md`. |
| 20 | **Apps PASS (`< 1,000,000 B`)** — Linux `lens-x11` `129,304 B` (`FONT_COVERAGE OK: U+1F680, U+1F525`), macOS `lens.html` `90,815 B` + C11/C++17 + Chrome 159 | Linux `lens.html` omitted (`esbuild` absent on VM); fresh private W9 scoring against rivals open. |
| 21 GPU | **Desktop probes PASS** — Slimefall `151/3/25`, Metal `22+2` + typed resources, Chrome 159 `device-trial.mjs`, Apex `839,674 B`, Linux `spirv-val` `1/1` (`25/25` at `30a77b2`) | No 120 Hz display (`over120HzBudget=149`), no Apple mobile, no Dawn on macOS, no `dxc` on `bx_chaw59fq`/macOS, no Vulkan/D3D12 execution. |
| 21 DSP | **Silent 30-min CoreAudio PASS** (`0dc706d`, M5 Max, `--output-gain 0.0`): `787,503` callbacks, `86,400,512` frames, `0` misses/overloads/allocs, `1.45%–1.90%` max budget, `1,788` ok/rej/drain swaps, `0.000e0` PCM err | Audible listening not performed; bare-metal Linux/Windows/WebAudio/mobile unverified; historical KVM misses preserved. |
| 22 | **Deferred (conditional preview)** — macOS arm64 verified on 1 machine | Linux x86-64 remains the only supported native desktop target; macOS arm64 experimental; Windows unsupported. |

## Next actions before tagging `v0.3.0`

1. Archive `/tmp/slime-rc-0dc706d/` and `/tmp/slime-rc-f194a48/` (plus the `7,117,960 B` Linux kit tarball) into durable release storage so ephemeral `/tmp` logs are not lost.
2. Decide whether to open sealed private draw `35b72202…` under independent external custody (and keep `blood` / W7 / W8 / W9 open items honestly disclosed if not executed before tag).
3. Close or accept remaining Linux residuals before release sign-off: `8aa21c1` AMD EPYC 50k `sig`/`trivia`/`recovery` profiling, multi-hour `endurance.mjs` writer-isolate heap snapshot (`+3.60 MiB` `writerHeap` trough), CI burst/KVM timing flakes (`2/19` gates in `f194a48` `ci.sh`), Linux `lens.html` (`esbuild`) + `dxc` rerun, and doc sync nits (`v0.3-cost-api.md`, `README.md`, `v0.3-install.md` `test_streams.c`/`../../std`).
4. Run external human exercises (W8 study, Ticket 19 two external developers) if claiming usability or external onboarding closure.

## Reproduction commands

```fish
# Focused boundary checks
node bench/test_harness.mjs
node bench/v03/test_evaluator.mjs
cargo test --locked -p slime-llvm --test differential --test codegen_opt
cargo test --locked -p slime-mir --test semantics_matrix
env SLIME_FUZZ_CASES=10000 cargo test --locked -p slime-lower --test ticket04_differential_fuzz --test word_fuzz
cargo test --locked -p slime-check --test invalid_source_corpus
# Linux JIT boundary with an ASan-capable Rust toolchain (auto-sets allocator_may_return_null=1)
env RUSTC_BOOTSTRAP=1 bash tools/check_jit_asan.sh
# Full candidate suites
env RUST_TEST_THREADS=1 SLIME_FUZZ_CASES=100000 xvfb-run -a bash tools/ci.sh
node tools/slimefall/test_metal.mjs
```

## Historical full CI at `b67e7e8`

Preserved for continuity (later Linux runs: `c47b281` `19/19`, `0dc706d` `9/19`, `f194a48` `17/19` — see [v0.3-dev2-verification.md](docs/v0.3-dev2-verification.md) and [v0.3-report.md](docs/v0.3-report.md#5-honest-disclosure-of-failures-misses--preserved-historical-records)).

The 2026-12-24 extended run used `source /tmp/env` to include the installed LLVM and Xvfb tools, followed by `RUST_TEST_THREADS=1 SLIME_FUZZ_CASES=100000 bash ./tools/ci.sh` at clean code revision `b67e7e8`. It passed **10 of 11 CI gates**. The Rust workspace recorded **193 passed, 1 failed, 0 ignored**. Strict workspace Clippy, benchmark checks, web, C and native runtime sanitizers, X11, the compiled 32-case importer and editor validation passed. The sole failed test was `ticket11_dsp_48khz_deadlines_and_live_edit_latency_audit`.

| Callback block | Budget | Worst | Misses / 300 |
| --- | ---: | ---: | ---: |
| 64 frames | 1.333 ms | 2.091 ms | 4 |
| 128 frames | 2.667 ms | 2.548 ms | 0 |
| 256 frames | 5.333 ms | 4.477 ms | 0 |

The 25-edit series had p95 14.852 ms against a 20 ms limit. An earlier attempt on the same revision omitted `/tmp/env` and lacked `clang`, `wasm-ld` and `xvfb-run`; its 4/11 result was a toolchain setup failure, not an authoritative code result.
