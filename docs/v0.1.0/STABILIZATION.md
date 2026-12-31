# Slime v0.1.0 Stabilization Dashboard — Candidate #4

> **Hard merge freeze active on `v0.1.0/integration` at Candidate #4 `d8143ce33c30d8e1b0e5ae737a8c6af78437088a`.**
> Candidate #4 fast-forwarded `f5646d35 -> d8143ce3` with **27 `--no-ff` merges (`#259–#285`) + 3 glue commits** (`99` total stabilization PRs across Cand #2 + #3 + #4!). Do **not** merge to `v0.1.0/integration`, push to `v0.1.0/integration`, or cancel any Candidate #4 run until the coordinator lifts the freeze.
>
> **Owner Decision (`2026-12-30T18:24:19-06:00`):** Closing previously missed or provisionally accepted targets is authorized **ONLY** once their **ORIGINAL requirements** are demonstrably met, independently verified, and supported by reproducible evidence. Zero waiving, weakening, redefining, or lowering of any target is permitted.

**Snapshot metadata**

| Field | Value |
| --- | --- |
| Frozen candidate SHA (`origin/v0.1.0/integration`) | `d8143ce33c30d8e1b0e5ae737a8c6af78437088a` (**Candidate #4**: 27 PRs `#259–#285` + glue `38375533`, `44bfb639`, `b7220d5e` atop Cand #3 `f5646d35`) |
| Ledger tip (`origin/v0.1.0/ledger`) | `25ee7605f7ac` (unchanged pending Cand #4 CI & owner-authorized reconciliation) |
| Dashboard branch | `v0.1.0/stabilization-dashboard` (draft [PR #190](https://github.com/robzilla1738/slime/pull/190); worktree `slime-v100-stab-dash`; **not merged during freeze**) |
| Audit timestamp | `2026-12-31T09:32Z` (`2026-12-31T03:32-06:00`) |
| Candidate #4 verified invariants | `CORE=4,151 / 8,000`, `FULL=46,399 / 46,399` (exact, post-`W01` `#270`), `703` bound exports (`gen_slime_binding.py --check` fresh), `unlisted_tests: []`, `REVIEWED_WORKFLOW=4d5aaefb53e0f5487010955ba8d97449ee578b3ac0e97286514c70dc0235e919`, `PROFRAW_LEAKS=0`, workspace `clippy --all-targets -- -D warnings` **0w/0e**, `docs_codeblocks` **99/99**, `conformance` **0 errors**, `c03_review_fibers_adversarial` **6/6**, `debugging::tests` **2/2**, `t07_composite_visibility_100` **2/2** |
| Safety / compute policy | Zero `boat.dev` calls (ban active), zero ungranted Mac Cargo builds, zero edits to `tools/ci_perf_baseline.json`, zero `SLIME_PERF_OVERRIDE`, zero `strip = "symbols"` / sidecars |

---

## 1. Honest Progress Counts (Provisional ≠ Finished)

Provisional acceptances with open checks or missed targets are **never** counted as finished. All 44 provisional orders remain open in the ledger until live Candidate #4 CI completes and owner-authorized reconciliation runs.

| Category | Count | Share of 177 | Notes |
| --- | ---: | ---: | --- |
| **Fully Accepted** (no open checks / no missed target) | **90** | 50.8% | Accepted strictly per `swarm.py status` |
| **Provisional Open — `MISSED TARGET`** | **28** | 15.8% | `B05, C01, C05, D06, D09, G07, L12, M01, M02, P05, P07, P08, R18, S04, S05, S07, T02, T07, V02, V04, W01, X02, X03, X04, X10, Y05, Y08, Z01` |
| **Provisional Open — `EXTERNAL/OTHER`** | **16** | 9.0% | `C06, D05, E01, E08, G01, G04, G06, G11, R02, R12, R19, S06, V03, X07, Y01, Y02` |
| **Provisional Closed** (under `2026-12-30T18:24:19-06:00` Decision) | **0** | 0.0% | **`3 READY_AFTER_CAND4_CI` (`P05`, `D06`, `C05` w/ `#271`)** — awaiting Cand #4 cross-OS CI + owner closure authorization! |
| **In Review / Active** | **0 / 0** | 0.0% | `9` unstarted unlocked (`6` together: `P09 P06 P10 Q07 X05 P03`); held behind stabilization-first pivot |
| **Remaining (unstarted / blocked downstream)** | **43** | 24.3% | `177 - 90 - 44 = 43` |
| **Total Roadmap Orders** | **177** | 100.0% | Verified against `docs/v0.1.0/plan.json` and `docs/v0.1.0/swarm.py status` |

---

## 2. Live Candidate #4 CI Runs (`d8143ce33c30d8e1b0e5ae737a8c6af78437088a`)

10 obsolete PR-branch runs cancelled (`#2287`). **Do NOT cancel any of the 4 live Candidate #4 runs below:**

| Workflow | Run | Status (`09:31Z`) | Key Watches |
| --- | --- | --- | --- |
| **CI** (`ci.yml`) | [52939973459](https://github.com/robzilla1738/slime/actions/runs/52939973459) | `queued` / partial `in_progress` | `Desktop pkg` (PR #265 `combase.dll`), `Win clean-machine`, `MacIntel` **2-runner shard** (PR #262 R2!), `WinMSVC` (PRs `#260,#263,#264,#266,#269,#278,#284`), `Linux` (`run_sanitizers` 42/42 PR #261!), `MacARM64` (PR #267!), `P05 nightly rustdoc JSON`. |
| **Linux performance comparison** (`r18-performance.yml`) | [52939973523](https://github.com/robzilla1738/slime/actions/runs/52939973523) | `in_progress` | Confirm `frozen []` (17/17) + `paired []` (0 misses) on `d8143ce3` (already twin-green on `#259` & `#261 R2`!). |
| **Linux candidate qualification** (`qualify-linux.yml`) | [52939969680](https://github.com/robzilla1738/slime/actions/runs/52939969680) | `in_progress` | Dispatched `-f candidate=d8143ce33c30d8e1b0e5ae737a8c6af78437088a` — watch `qualify` 14/14 + `controls-0..7` (note prior Xeon vs EPYC runner mismatch!). |
| **v0.1.0 plan** (`v010-plan.yml`) | [52939973613](https://github.com/robzilla1738/slime/actions/runs/52939973613) | `completed/success` | `Plan, no nerfs and claims` **PASS** (`09:31:04Z`). |

### Candidate #3 Final Scorecard (`f5646d35`, Superseded by Cand #4)
- **`Linux x86-64`:** **`62 -> 42`** failures (`ci_perf_guard: OK`, **`4,360/4,360` conformance**; job cancelled at `08:56Z` on Cand #4 handoff).
- **`macOS ARM64`:** **`64 -> 48`** failures (**`release perf gate` PASS**, **byte-identical `order_policy.wasm`**).
- **`Windows x86-64 MSVC`:** **`59` fixed** vs Cand #2 (`163`).
- **`P05 nightly rustdoc JSON`:** **`SUCCESS` (`73/73`)**; **`Cross-compile`:** **`SUCCESS`**; all 4 **`CI self-check`s:** **`SUCCESS`**.
- **`QL` (`52918615247`):** **`qualify` `14/14` `completed/success`** — **`T02 linux-growth 17.92 MB`** (`< 50 MB`!), **`w5 4/4 <= 10%`**, **`record_growth passed=true`**, **`tls-interop 6/6`**, **`receipt full 112,425/112,425`**. Control shards failed only due to heterogeneous Xeon vs EPYC runner CPU mismatch (`Control shard 6/8` failed, others cancelled).
- **`R18` twin greens:** **PR #259** (`7d44e8c7`) [52919381648](https://github.com/robzilla1738/slime/actions/runs/52919381648) AND **PR #261 R2** (`eec373ef`) [52921707796](https://github.com/robzilla1738/slime/actions/runs/52921707796) both **`completed/success` (`frozen []` + `paired []`)**; `f5646d35` runs [52918612767](https://github.com/robzilla1738/slime/actions/runs/52918612767) / [52921103548](https://github.com/robzilla1738/slime/actions/runs/52921103548) both hit `paired []` with slower-runner noise on `dispatch`/`shop` `check_ms`.

*(Multi-wave totals: Cand #2 = `26` PRs -> `dcf92ece`, Cand #3 = `46` PRs -> `f5646d35`, Cand #4 = `27` PRs -> `d8143ce3` = **`99` PRs landed!**)*

---

## 3. Candidate #4 Composition (27 Merged PRs `#259–#285` + 3 Glue Commits)

All 27 PRs merged `--no-ff` with zero git conflicts and all show `[MERGED]` on GitHub (`38375533`, `44bfb639`, `b7220d5e` glue).

| PR | Head SHA | Track / Summary |
| --- | --- | --- |
| **#259** | `7d44e8c7` | `P08`/`R18`: normalize BSD `ar` member `mtime`/`uid`/`gid` to zero (**`R18 52919381648` GREEN**) |
| **#260** | `b74c3078` | Win64 ABI: align `extern_fn` declares, Win64 `Vec2`/`sret`/`&[T]`, `app_adapter` `uwtable` |
| **#261** | `eec373ef` | `C01`: wire all 42 unlisted C runtime tests into `run_sanitizers.py` (**`R18 52921707796` GREEN**) |
| **#262** | `74f77ac1` | CI PR-G: parallelize macOS tests & shard `macOS Intel` across 2 runners |
| **#263** | `58077716` | `P08`: fix WinMSVC exe names/sha256 & print ambient leak context |
| **#264** | `8068bbe9` | `llvm`/`mir`: track `Call dst` effects, isolate `#0`, preserve adapted mut-borrow calls |
| **#265** | `f646d649` | `X03`/CI: recognize `combase.dll` as inbox Windows system DLL (fixes `Desktop pkg`) |
| **#266** | `9c155c72` | `C03`/`B03`/`D03`: depth-guard effects, notes mod inlining, x86-64 parity |
| **#267** | `00454d3a` | CI PR-F: macOS test portability, native-reuse trap-line contract, `SLIME_TOOLCHAIN_ID` |
| **#268** | `e3097115` | **`S04` PR-2:** freestanding wasm32 cooperative heap-frame coroutines |
| **#269** | `f2389ff6` | `Y08`: gate Unix-only imports & `pid_alive` in `y08_scripting_e2e` |
| **#270** | `f4732a25` | **`W01`:** wire native `SLMMCRR1` per-core sync logging into `slime-rt-tasks/record` (`FULL=46,399`) |
| **#271** | `7cbed11a` | **`C05`:** drop last `20s` test timeouts & refresh evidence for strict **`20/20 <= 10s`** |
| **#272** | `afda8525` | **`D05` R3:** generator `secret_locals`, `EnumShorthand`, reassign & temp-arg zeroing |
| **#273** | `11ae3ef9` | `P08`/`B05`/`X07` evidence (`hello 4,600 B / 93 B`, `b05 6/6`, `x07 2/2`, `bin/slime` `12.09 MB` gz9) |
| **#274** | `139fca1e` | **`M02`:** wire `grad(f)(args...)` surface syntax onto reverse-mode autodiff |
| **#275** | `a4e9cde4` | **`V04`:** map CGU-renamed symbols in `pgo.order` & use `-Os` for C-runtime PGO |
| **#276** | `a066d69d` | `S07`: refresh evidence for merged `#210/#213/#216` & `E0422` root cause |
| **#277** | `e4ba0f52` | CI PR-H: sync `TlsStream.poll_ready` description & pin edition in watch fixtures |
| **#278** | `588e627b` | `P05`: recognize `P05+` unmarked Rust wrappers in `rust_wrapper.rs` |
| **#279** | `8aac52ac` | `slime-check`: avoid duplicate `E0315` on callback `E0301` mismatch |
| **#280** | `87437add` | `slime-check`: split `par_for` out of `t12.rs` (`1931 -> 1308 + 629` lines) |
| **#281** | `d3f58fbe` | `lower`/`replay`: preserve byte-array bounds traps & pin `da129d8a` trap locations |
| **#282** | `36202856` | `P07`: use `GOEXPERIMENT=cgocheck2` & align nested Kotlin field test with `#228` |
| **#283** | `a84de15b` | `V04`: redirect `LLVM_PROFILE_FILE` to temp dir in PGO generate tests (`PROFRAW_LEAKS=0`) |
| **#284** | `89822cf2` | `debugging`: check PE/COFF before host-OS branches in `split_symbols` |
| **#285** | `0cf160e9` | **`T07`:** apply ELF64 `.rela.debug_*` addends & audit live `--lib` release DWARF (`539/620 = 86.94%`) |

---

## 4. Exact 6 Owner Escalations (Decisions Needed — Zero Waivers Assumed)

| # | Topic | Exact Evidence / Numbers | Decision Required |
| --- | --- | --- | --- |
| 1 | **`boat.dev` ban vs E2B conflict** | `#1347` hard `boat.dev` ban remains active; all Swarm runs use E2B `slime-linux-x64-v2` (`MAX_CONCURRENT=6`, auto-kill). | Clarify whether `boat.dev` stays banned permanently or may resume for extra Linux capacity. |
| 2 | **`C01` `< 8,000` whole-runtime C vs `4,151L` core** | Core `runtime/slime-rt-c/` = **`4,151L` (`< 8,000` PASS)**; full counted `runtime/` = **`46,399L`** exact (post-`W01` `#270` `+218L`, after `-948L` Cand #3 cuts; OS/3P drivers alone ~35k–40kL). | Rule whether `< 8,000` applies strictly to core `slime-rt-c/` or requires rewriting all OS/subsystem drivers in Slime/Rust. |
| 3 | **`R18` / `P08` offline kits vs `10 MB`** | `PR #273 R2` proved `<= 10 MB` impossible without dropping compiler code/features: stripped **`bin/slime` alone is `12.09 MB` gz9** (`macos-arm64` `11.40 MB`, `linux` `13.62 MB` vs decimal `10,000,000 B`). | Explicitly approve a revised offline-kit budget (none assumed) or authorize major compiler-feature/binary split. |
| 4 | **`R18` `8684357a` baseline provenance** | Both **`PR #259` (`52919381648`)** and **`PR #261 R2` (`52921707796`)** passed **`frozen []` (17/17) + `paired []` (0 misses)**; `8684357a` source-blob mismatch remains documented in `R18/README.md`. | Confirm whether to keep `8684357a` as hard cap (now beaten!) or re-baseline against current equivalent source blobs. |
| 5 | **`M01` `k19–k30` pure-`u32` GPU `< 1.3x` floor** | PR #199 R2 (`5d362dcb`) verified `0` diffs/`0` ULPs on M5 Max Metal 4 (`6B`+`4.29B`+`14.68M`), `-15.8%..-42.9%` on 7/12; `17/30` (`18/30` w/ `k13`) meet `< 1.3x`. | Authorize/supply 6-vendor GPU hardware runs for `ChipProofCertificate` native fast paths, or keep `k19–k30` honestly open as hardware-gated. |
| 6 | **`C06` `0.0.10 -> 0.1.0` version bump, signing key & security contact** | `Cargo.toml:35` stays `0.0.10` while `docs/security/advisories/index.json` marks `affected: "<0.0.11"`; `SECURITY.md:12-15` is `OPEN`; `SLIME_RELEASE_SIGNING_KEY` absent. | Authorize `0.0.10 -> 0.1.0` release bump, designate private security contact + address, and provision `SLIME_RELEASE_SIGNING_KEY`. |

---

## 5. Complete 44-Provisional-Order Matrix (Post-Candidate #4 `d8143ce3`)

All entries cite **Owner Decision `2026-12-30T18:24:19-06:00`**. All 44 ledger lines await post-Cand #4 refresh (`LED`) once `CI 52939973459`, `R18 52939973523`, and `QL 52939969680` complete.

### 5A. `MISSED TARGET` Orders (28 Open)

| Order | Cand #3 / #4 PR(s) | Remaining Gaps / Verification Post-Cand #4 (`d8143ce3`) | Bucket |
| --- | --- | --- | --- |
| **B05** | `#227`, **`#273`** | `-lm` gated, `hello 4,600 B / 93 B`, `b05_size_attribution 6/6`. Left: ICF/cold/shared/on-demand opts, PR cause-diff CI job, showcase HTML rebuild, stripped `.text`, first-run manifest, post-#227 `ci_perf.json`, cross-OS (`#840`). | `ENG/VER/LED/EXT` |
| **C01** | `#220,#224,#226,#235,#238`, **`#261`** | `-948L` pure C cut, all 42 unlisted C tests wired (`unlisted_tests: []`), `CORE=4,151`, `FULL=46,399` (post-`W01`), `inventory=800`. Left: whole-runtime `< 8,000` (owner #2), `slime_safe_core.slime` standalone, Cand #4 `runtime-contracts`, Win `c01_trusted_fence`. | `ENG/VER/LED/EXT` |
| **C05** | `#217,#242`, **`#271`** | **`READY_AFTER_CAND4_CI`** — `20/20 <= 10s` strict on Z3 `4.8.12`, last 20s timeouts dropped! Left: Cand #4 CI, `slime-verify` CLI `--contracts` wiring (optional/follow-up), Mac Z3 5.5.0 & cross-OS. | `VER/LED/EXT` |
| **D06** | `#223` | **`READY_AFTER_CAND4_CI`** — `420` feature pairs (`413` built, `7` conflict-refused), transitive `enables`/conflicts, real `@!when` spans, stacked `@when`. Left: Cand #4 cross-OS CI + owner closure decision. | `VER/LED` |
| **D09** | `#256` | Pure-Slime PNG/DEFLATE/JPEG decode speedups & paired bench merged. Left: missing codecs (AV1/VP8/ANMF/MP3/Opus/video/OpenType), SVG `<style>/<text>`/gradients, unwired `gpu.slime` 8 kernels, `<= 1.2x`, `1B` fuzz, PNGSuite/Opus/FLAC, Win/Mac. | `ENG/VER/LED/EXT` |
| **G07** | *(Cand #2 `#188`)* | Left: "ordinary function calls build a graph", full Slime-emitted multi-stage `g07_native_bench`, write-never `0` transfer metrics, 256B alignment, `synthesize_fused_mir` skips, physical GPU/multi-GPU. | `ENG/VER/LED/EXT` |
| **L12** | *(Cand #2 `#202`)* | Left: `slime fix --edition 0.5` auto-bump `slime.toml`, `{{`+`\` strings, inline `mod`/`@when` `pub fn`, standalone `tests/*.slime`, 77-manifest sweep, `lexer.rs:622-625` `\u{7b}`, `docs/spec/reference/08..11.md` promotion, Cand #4 Mac/Win CI. | `ENG/VER/LED` |
| **M01** | *(Cand #2 `#186,#199`)* | Left: `k19–k30` pure-`u32` GPU floor (`17/30` / `18/30` `< 1.3x`, owner #5), M5 Max R2 re-check of `5d362dcb`, runtime `GPUM` probe, `MinMax`/`Rounding`, `2^32` 14-transcendental sweeps, 5 non-Apple GPU families. | `ENG/VER/LED/EXT` |
| **M02** | `#219`, **`#274`** | **`grad(f)(args...)` surface syntax wired!** Terminator scan, `p40`/`p41` VM, scalar frame budget fixed. Left: multi-loop `MemoryBudget::Bytes`, `projectile_50` ratio, `M02/README.md:89`, Cand #4 CI. | `VER/LED` |
| **P05** | `#225`, **`#278`** | **`READY_AFTER_CAND4_CI`** — `p05-rustdoc` **`73/73` GREEN** on `f5646d35` (`163833086280`), `45/50` substantive crates, unmarked wrappers (`#278`). Left: Cand #4 cross-OS CI + owner closure decision. | `VER/LED` |
| **P07** | `#228`, **`#282`** | `bind --cpp` CLI, Kotlin rich struct fields, Go `cgocheck2` & composites merged! Left: vendored C compiler approval, `tinyxml2` zero-copy, Mac Seatbelt + R5b, Win x64, Linux `swiftc`, scorecards. | `ENG/VER/LED/EXT` |
| **P08** | `#222`, **`#259,#263,#273`** | `--link`, `canonical_datalayout`, trimmed reuse key, compiler digest, BSD `ar` (`mtime/uid/gid=0`), WinMSVC tests merged! Left: **`<= 10 MB` kit proven impossible** (`bin/slime` `12.09 MB` gz9, owner #3), bundled sysroots, `slime.graph.json` exec, real targets + signing IDs. | `ENG/VER/LED/EXT` |
| **R18** | `#230,#240`, **`#259,#261`** | **Twin `R18` greens (`52919381648`, `52921707796`: `frozen []` + `paired []`)!** Left: Cand #4 `R18 52939973523`, `10 MB` kit cap (owner #3), `8684357a` provenance (owner #4). | `VER/LED/EXT` |
| **S04** | `#232`, **`#268`** | **Freestanding wasm32 cooperative heap-frame coroutines merged (`#268`)!** Left: LLVM/Cranelift growable frames, post-C03/C04 1M/`parked_readers`/perf, 100k live sockets multi-host, Win MSVC, scorecards. | `ENG/VER/LED/EXT` |
| **S05** | `#229` | `TlsStream.poll_ready`, `TcpStream.peer_addr`, phased DNS + 3 conformance rows merged. Left: HTTP/3+QUIC, bulk slice I/O (`/plaintext 0.88x`, `/json 0.87x`), C05 parser proofs, W05 matrix, `live_https_sites`, cross-OS/Wasm. | `ENG/VER/LED` |
| **S07** | `#213,#216`, **`#276`** | `tasks(deadline:)`, `race`, owned `Chan`, `select` 4 backends, refreshed `S07/README.md` (`#276`). **Active Cand #5:** `@t07-s04-s05-lead` lifting non-`@copy` `par for` `E0422`. Left: `select_recv` untimed external cancel wake, Wasm32 task parking, native C `par_for` pool. | `ENG/VER/LED` |
| **T02** | `#221,#249` | **`QL f5646d35` hit `linux-growth 17.92 MB < 50 MB`, `w5 4/4 <= 10%`, `record_growth passed=true`!** **Active Cand #5:** `@record-perf-investigator` profiling `shop c=4/16/32` (`~0.85x` thr, `~1.16x` p99). Left: default-on `--record`, standalone game binary, quiet 30-pair `>= 98%`. | `ENG/VER/LED` |
| **T07** | `#214`, **`#285`** | ELF64 `.rela.debug_*` addends + live `--lib` release DWARF (`539/620 = 86.94%`, `#285`); `apps/notes` `-O3 90.35%`, `t07_100` dev `100/100` / rel `88.26%`. **Active Cand #5:** `@c01-closure-lead` auditing `WinMSVC` `.pdb`/CodeView `t07_*` (`os error 2` looking for `.debug`). Left: editor DAP, `Q08` 50 ms, cross-OS. | `ENG/VER/LED` |
| **V02** | *(Cand #2 `#205`)* | Left: Mac M5 Max v4 60-kernel rerun, `bounds_hoist` `TrapOrder`, `private_layout`, `retain_filter` `nsw/nuw`, `R18 52939973523`. | `ENG/VER/LED` |
| **V04** | `#254`, **`#275,#283`** | `SLMRUN02` `target_triple`, `SLMRUN01` extraction, CGU `pgo.order` + `-Os` C-runtime PGO, `PROFRAW_LEAKS=0` merged! Left: verify `>= 10%` speedup + `<= 2%` A16 size delta, `shop_workload` replays, `A07`/`A33`, cross-OS. | `ENG/VER/LED` |
| **W01** | **`#270`** | **Native `SLMMCRR1` per-core sync logging wired into `slime-rt-tasks/record` (`FULL=46,399`)!** **Active Cand #5:** `@m02-close-builder` fixing cross-pool `05b_channels_ops_close.inc:303,499` & `slime_record.c:676`. Left: cross-OS (`#840`), quiet 64-core machine. | `VER/LED/EXT` |
| **X02** | `#243` | `ScrollView` a11y role + `1024 B` `SET_VALUE`/event buffer (`SLMD v2`) merged. Left: `std/ui.slime` scalar cursor, macOS `offscreen` SDL3, Linux X11/Wayland + Win + LSan exec, physical keyboards/CJK IME/screen readers + 1 ms stream. | `ENG/VER/LED/EXT` |
| **X03** | *(Cand #2 `#185`)* + **`#265`** | **`combase.dll` fixed (`#265`)**, `--debug` fixed (`#198`), PE fixture (`#248`). Left: `< 5 MB` Mac app (`7.44 MB` Homebrew dylibs), cold-start, Win `StateId` & NSIS exec, Linux `.AppImage` & `0.1.1` `.deb`, ad-hoc `spctl`, physical desktops. | `ENG/VER/LED/EXT` |
| **X04** | *(Cand #2 `#193`)* | Left: Android SDK/Gradle/NDK/emulator, in-tree `slime run --device`, full iOS sim `.app` link, remaining Android JNI bindings, physical iPhone + Android + developer accounts. | `ENG/VER/LED/EXT` |
| **X10** | *(Cand #2 `#197`)* | All 4 code defects closed (`93549375`). Left: physical browsers on `web_host/index.html`, macOS/Win C fallback exec, minor `makeImports` (`:656,691,819`) & export (`:838`). | `ENG/VER/LED` |
| **Y05** | `#245` | 20 real compiled profiler programs, GPU tie-break, `relay` verified. Left: quiet-host zero-code-change native `< 1%` (with `T02`), PMU/GPU timestamps (`G10`), live container/cloud host, cross-OS, `A23–A26`. | `ENG/VER/LED` |
| **Y08** | *(Cand #2 `#192`)* + **`#269`** | Unix-only imports & `pid_alive` gated (`#269`). Left: Win `child_run_piped` (`NotSupported`) & `argv[0]`, Win/Mac/ARM64 exec, distinct-host replay, `check_contracts` clang check, `A23–A25`/`A01`/`A26`. | `ENG/VER/LED` |
| **Z01** | `#241` | Zero `SLIME-26` `E01xx`, sound inference, sibling cycle breakers merged. Left: record Wave 4 `SLIME-26`/`OPEN-100` M-clean & whole-pkg counts, gap to `>= 90%` (`E0211`/`E0208` traits), Mac ARM64 parity rerun. | `ENG/VER/LED` |

### 5B. `EXTERNAL/OTHER` Orders (16 Open — Post-Cand #4 Delta)

| Order | Cand #3 / #4 PR | Remaining Non-External Gaps / Verification | External Owner-Only Requirement |
| --- | --- | --- | --- |
| **C06** | `#236` | Registry SQLite tx + counts merged. Left: `Cargo.toml:35` `0.0.10` vs `<0.0.11`, inherited C01/D05, Mac R2, paired perf, cross-OS, `A01/A26`. | Private security contact (`SECURITY.md:12-15`) + `SLIME_RELEASE_SIGNING_KEY`. |
| **D05** | `#231`, **`#272`** | **`D05` R3 closed `secret_locals`, `EnumShorthand`, reassign & temp-arg zeroing!** **Active Cand #5:** `@z01-w4-builder` closing `make_secret(b).expose_secret()` + heap `Secret<String\|Vec>` design. Left: Linux 1M `x25519`, dudect/Wycheproof, cross-OS. | Funded third-party crypto audit (`std/crypto/AUDIT.md`). |
| **E01** | — | `run_experiment.sh` Metal+WebGPU only, M01 `k19–k30`, quiet thermal rerun, `A32`, reviewer note. | Physical NVIDIA/AMD/Intel/Qualcomm/ARM GPUs. |
| **E08** | — | `harness.m` Metal-only, no resident GPU, 9/30 stencils, `A11` negative result, quiet rerun, `plan.json` wording. | 2nd physical host & discrete/non-Apple GPU. |
| **G01** | `#252,#253` | `@gpu`/`@cpu_gpu` caps/IO/FFI/recursion + 4 storage guards merged. Left: `compile_to_mir` `@gpu`, full 55 `std` sweep, quiet perf, `A10–A14, A19`. | Non-Apple physical GPUs (Metal 4 already ran). |
| **G04** | `#233` | Safari WebDriver, `slime_host.d.mts` parity, `web_compute` 4/4 merged. Left: FF Nightly headless `null`, optional npm `webgpu`, `tsc`, Safari/FF WebGPU, `maps.wasm`. | Real macOS Safari + iPhone Safari. |
| **G06** | *(Cand #2 `#194`)* | Honest D3D12 `PROBE` + PTX `12/14`. Left: Win D3D12 `DISPATCH`/buffer/HLSL, Vulkan `storage_textures` & 16-slot cap, `v007_ops.toml` `Gpu.*`, FF Playwright, `radix_*`, `dxc` SM 6.0, quiet perf, Safari UI. | Discrete Metal, hardware Vulkan, Win D3D12, CUDA `sm_80`. |
| **G11** | — | OS RT scheduling unwired, `clap-validator`, Win/ARM64, `l06_*` R2, stale README `44,062`. | Hardware-clocked DAC/ADC 1M-block run. |
| **R02** | — | Dup analysis blocked on originals, Linux corpus run, `README:264` vs `"garnet"`. | Original 1,167 + 16 cases; move `holdout/` out of Git. |
| **R12** | `#234` | Headless clipboard/save parity + dead-PID orphan temp cleanup merged. Left: `PickedFile` name accessor, Linux/Win exec, `tools/ci.sh`. | Physical Mac kbd + 2nd IME + OS pickers + power-loss test. |
| **R19** | — | Cand #3 `QL qualify` hit **`14/14 PASS`** (heterogeneous Xeon vs EPYC control shards); **watch Cand #4 `QL 52939969680` + `CI 52939973459`!** Left: 9-run same-SHA bar, Win ASan/UBSan, `#[cfg(unix)]` test, stale `3d0dca12` ledger. | Owner R18 ruling + hosted Mac same-SHA runs. |
| **S06** | — | W5 paired perf FAIL vs `rust_order`, `std/http.slime:2508` empty body, Shop serial accept, `live_postgres_*`, `A07/A08/A09/A19/A22`. | Physical switched-PDU DUT, 1,000 power cuts. |
| **V03** | `#239` | `tables.rs` & `v03_simd_matrix.rs` split under 1,500L + README refreshed. Left: `--strict-nan >=80%` miss (`znver5` `19/20`, M5 Max `13/20`), R2 M5 Max NEON, Win/ARM64. | Physical **SVE** & **RVV** silicon (`znver5` AVX-512F ran). |
| **X07** | `#247`, **`#273`** | `fx` golden parity, Wasm/f32 zero-array `memset`, **`x07_audio_hosts_e2e 2/2`**! Left: `SCHED_OTHER` glitches, `slime_audio_synth` size, `clap-validator`, Mac/Win/ARM64, real WebGPU, wrong ledger commit `9ca44dc8`. | Physical DAC/ADC + real DAW @ 64 samples. |
| **Y01** | `#237` | `examples.mjs` synced, `reference.md` (`56 std / 253 codes`), guide golden refreshed. Left: Linux R2 rerun, quiet `check_ms`, fresh-agent walkthrough, uncataloged `explain.rs` codes. | 20 first-time devs (`>=18/20` zero-hint, offline, `390px`). |
| **Y02** | *(Cand #2 `#201`)* | `onSubmit()` vs `navigate()` race fixed (`0f7a2ba9`); Mac 3/3 browsers PASS (`7,624 B` gz). Left: confirm `#201` regression on Cand #4 Mac/CI. | Physical slow phone + iPhone Safari (`< 10 KB` island). |

---

## 6. Active Candidate #5 Dispatches (Off `d8143ce3`, `#2288`)

| Agent | Branch / Scope | Target Gap |
| --- | --- | --- |
| `m02-close-builder` | `v0.1.0/fix/tasks-xpool-and-mcr-ovf` | Fix `05b_channels_ops_close.inc:303,499` missing `fib->pool == chan->pool` & `slime_record.c:676` overflow guard (`#2225`); keep `CORE=4,151`, `FULL=46,399`. |
| `record-perf-investigator` | Read-only profile on `d8143ce3` | Profile `shop c=4/16/32` (`~0.85x` thr, `~1.16x` p99) vs `w5 4/4` + design `CompactRingWriter` follow-up. |
| `c01-closure-lead` | Non-`runtime/` investigation | Diagnose `WinMSVC` `t07_composite_visibility_100` + 3 `t07_live_debugger` `.debug` vs `.pdb`/CodeView `os error 2` (`#2281`). |
| `t07-s04-s05-lead` | `v0.1.0/fix/s07-par-for-non-copy` | Sound Cranelift `JitHostState` detach/re-attach lifting `!elem_ty.is_copy` on disjoint `par for` writes (`E0422`). |
| `z01-w4-builder` | Non-`runtime/` `D05` PR | Close `make_secret(b).expose_secret()` unnamed receiver temp (`t13_t20_t21.rs:366`) + audit heap `Secret<String\|Vec>` zeroization. |

### Immediate Follow-Up Actions
1. **Monitor Cand #4 runs (`52939973459`, `52939973523`, `52939969680`) to completion** — upon green, **`P05`**, **`D06`**, and **`C05`** become eligible for owner-authorized closure under `2026-12-30T18:24:19-06:00`!
2. **Refresh stale ledger notes** (only with verified Cand #4 CI facts — zero premature closures!) across all 44 provisional orders.
3. **Resolve the 6 Owner Escalations (Section 4)** to unblock final closure rulings on `C01`, `R18`/`P08`, `M01`, `C06`, and compute policy.
