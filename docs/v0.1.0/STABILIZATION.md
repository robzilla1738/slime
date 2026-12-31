# Slime v0.1.0 Stabilization Dashboard — Candidate #5

> **Hard merge freeze active on `v0.1.0/integration` at Candidate #5 `ed61c669f344f792676081c2c57663fd9ce88ae2`.**
> Candidate #5 fast-forwarded `d8143ce3 -> ed61c669` with **17 `--no-ff` merges (`#286–#302`) + 1 glue commit** (**`116` total stabilization PRs** across Cand #2 `26` + Cand #3 `46` + Cand #4 `27` + Cand #5 `17`!). Do **not** merge to `v0.1.0/integration`, push to `v0.1.0/integration`, or cancel any Candidate #5 run until the coordinator lifts the freeze.
>
> **Owner Decision (`2026-12-30T18:24:19-06:00`):** Closing previously missed or provisionally accepted targets is authorized **ONLY** once their **ORIGINAL requirements** are demonstrably met, independently verified, and supported by reproducible evidence. Zero waiving, weakening, redefining, or lowering of any target is permitted.

**Snapshot metadata**

| Field | Value |
| --- | --- |
| Frozen candidate SHA (`origin/v0.1.0/integration`) | `ed61c669f344f792676081c2c57663fd9ce88ae2` (**Candidate #5**: 17 PRs `#286–#302` + glue `ed61c669` atop Cand #4 `d8143ce3`) |
| Ledger tip (`origin/v0.1.0/ledger`) | `25ee7605f7ac` (unchanged pending Cand #5 CI & owner-authorized reconciliation) |
| Dashboard branch | `v0.1.0/stabilization-dashboard` (draft [PR #190](https://github.com/robzilla1738/slime/pull/190); worktree `slime-v100-stab-dash`; **not merged during freeze**) |
| Audit timestamp | `2026-12-31T11:24Z` (`2026-12-31T05:24-06:00`) |
| Candidate #5 verified invariants | `CORE=4,151 / 8,000`, `FULL=46,397 / 46,397` (`-2L` tightened!), `703` bound exports (`gen_slime_binding.py --check` fresh), `unlisted_tests: []`, `REVIEWED_WORKFLOW=4d5aaefb53e0f5487010955ba8d97449ee578b3ac0e97286514c70dc0235e919`, `PROFRAW_LEAKS=0`, workspace `clippy --all-targets -- -D warnings` **0w/0e**, `docs_codeblocks` **99/99**, `conformance` **0 errors**, `test_verdicts` **8/8**, `w7/host-check` **14/14**, `node --test` **44/44**, `test_audit` **8/8**, `validate_editor` **PASS** |
| Safety / compute policy | Zero `boat.dev` calls (ban active), zero ungranted Mac Cargo builds, zero edits to `tools/ci_perf_baseline.json`, zero `SLIME_PERF_OVERRIDE`, zero `strip = "symbols"` / sidecars |

---

## 1. Honest Progress Counts (Provisional ≠ Finished)

Provisional acceptances with open checks or missed targets are **never** counted as finished. All 44 provisional orders remain open in the ledger until live Candidate #5 CI completes and owner-authorized reconciliation runs.

| Category | Count | Share of 177 | Notes |
| --- | ---: | ---: | --- |
| **Fully Accepted** (no open checks / no missed target) | **90** | 50.8% | Accepted strictly per `swarm.py status` |
| **Provisional Open — `MISSED TARGET`** | **28** | 15.8% | `B05, C01, C05, D06, D09, G07, L12, M01, M02, P05, P07, P08, R18, S04, S05, S07, T02, T07, V02, V04, W01, X02, X03, X04, X10, Y05, Y08, Z01` |
| **Provisional Open — `EXTERNAL/OTHER`** | **16** | 9.0% | `C06, D05, E01, E08, G01, G04, G06, G11, R02, R12, R19, S06, V03, X07, Y01, Y02` |
| **Provisional Closed** (under `2026-12-30T18:24:19-06:00` Decision) | **0** | 0.0% | **`3 READY_AFTER_CAND5_CI` (`P05`, `D06`, `C05`)** — awaiting Cand #5 cross-OS CI + owner closure authorization! |
| **In Review / Active** | **0 / 0** | 0.0% | `9` unstarted unlocked (`6` together: `P09 P06 P10 Q07 X05 P03`); held behind stabilization-first pivot |
| **Remaining (unstarted / blocked downstream)** | **43** | 24.3% | `177 - 90 - 44 = 43` |
| **Total Roadmap Orders** | **177** | 100.0% | Verified against `docs/v0.1.0/plan.json` and `docs/v0.1.0/swarm.py status` |

---

## 2. Live Candidate #5 CI Runs (`ed61c669f344f792676081c2c57663fd9ce88ae2`)

15 leftover PR-branch runs cancelled (`#2376`). **Do NOT cancel any of the 4 live Candidate #5 runs below:**

| Workflow | Run | Status (`11:24Z`) | Key Watches |
| --- | --- | --- | --- |
| **CI** (`ci.yml`) | [52954168349](https://github.com/robzilla1738/slime/actions/runs/52954168349) | `in_progress` (GH rollup `queued`) | **`P05 nightly rustdoc JSON` + `Cross-compile` + `3/4 CI self-check`s (`linux`, `windows`, `macos-intel`): `SUCCESS`!** `in_progress`: `WinMSVC` (Step 15, `#2395`), `Linux` (Step 14), `MacIntel` (Step 12 + shard 2/2), `Desktop pkg`. `queued`: `MacARM64`, `MacIntel` shard 1/2, `CI self-check (macos-arm64)`. |
| **Linux performance comparison** (`r18-performance.yml`) | [52954168395](https://github.com/robzilla1738/slime/actions/runs/52954168395) | **`in_progress`** (`11:13Z`) | `compare` running — re-confirm **`frozen []` (17/17) + `paired []` (0 misses)** (already green on Cand #4 `d8143ce3`!). |
| **Linux candidate qualification** (`qualify-linux.yml`) | [52954166438](https://github.com/robzilla1738/slime/actions/runs/52954166438) | **`in_progress`** (`11:12Z`) | `qualify` at **Step 11** (`#2395`), dispatched `-f candidate=ed61c669f344f792676081c2c57663fd9ce88ae2` — PRs `#290/#298` clear stale `E0426` Step 14 failure! Watch `qualify 14/14` (controls remain blocked by owner #7!). |
| **v0.1.0 plan** (`v010-plan.yml`) | [52954168381](https://github.com/robzilla1738/slime/actions/runs/52954168381) | **`completed/success`** (`11:13Z`) | `Plan, no nerfs and claims` — GREEN. |

### Candidate #4 Final Scorecard (`d8143ce3`, Superseded by Cand #5)
- **`R18` [52939973523](https://github.com/robzilla1738/slime/actions/runs/52939973523):** **`completed/success` — `frozen []` (17/17!) + `paired []` (0 misses!)** (`shop.check_ms 20.495 < 21.01`!).
- **`Desktop packaging`:** **`SUCCESS`** (`combase.dll` `#265`!) · **`Windows clean-machine`:** **`SUCCESS`**!
- **`Cross-compile`:** **`SUCCESS`** · **`P05 nightly rustdoc JSON` (`73/73`):** **`SUCCESS`** · **`4/4 CI self-check`s:** **`SUCCESS`** · **`v0.1.0 plan` [52939973613](https://github.com/robzilla1738/slime/actions/runs/52939973613):** **`SUCCESS`**.
- **`WinMSVC`:** **`186 -> 152` (`70 FIXED`, `clippy` + `slime-wasm` + `COFF` GREEN)**.
- **`MacIntel` (`52939973459`):** **`4,188 passed in 52m`** (2-runner shard win!) + `MI-parent` `15/15` (`BSD ar`, `native-reuse`, `7 apps`, `perf gate`, `order_policy.wasm`); shard 1/2, shard 2/2, and merged result **`completed/failure`**.
- **`Linux` (`163903492037`, partial before cancel):** `conformance` **`4,358 / 4,360`** (ONLY `library.op.408/409 [wasm]` upgraded `refused:E0426 -> works` by `#268`, fixed in Cand #5 `#290`); `tools/spec_facts.py --check` stale (Cand #6 PR `#2379`); offline kit **`14,062,219 B > 10 MB`**.
- **`MacARM64`:** **`4,211 passed, 57 failed` (`16 FIXED`, `clippy`, `slime-wasm`, `docs`, `perf gate`, `order_policy.wasm`, `t07_100` GREEN!)**; `15+` of the 25 new failures were `p05`/rustdoc nightly env (active Cand #6 check), plus `lib.d.mts:160` `Symbol.dispose` (`#2374`). Kit: `11,724,148 B`.
- **`QL` [52939969680](https://github.com/robzilla1738/slime/actions/runs/52939969680):** **`shop c=1` PASS `<= 1.10`**, **`record_growth passed: true`**, **`tls-interop 6/6`**; Step 14 hit only stale `E0426` (fixed by Cand #5 PRs `#290/#298`!).

---

## 3. Candidate #5 Composition (17 Merged PRs `#286–#302` + Glue `ed61c669`)

All `17/17` PRs merged `--no-ff` and already show **`MERGED`** on GitHub (`0` open stubs; 2 predicted split conflicts + `#300` merge resolved cleanly).

| PR | Head SHA | Track / Summary |
| --- | --- | --- |
| **#286** | `6fa7c7a6` | `W01`/`runtime`: guard cross-pool channel waits (`05b:303,499`) & `slime_mcr_encode_raw` overflow (`:676`) |
| **#287** | `e2d10d94` | `D05`: zero unnamed `expose_secret()` receiver temps & document heap `Secret` design |
| **#288** | `7b1d663c` | `T07`/`Win`: pure-Rust CodeView/PDB reader for WinMSVC `dap --dwarf` |
| **#289** | `c45ccd88` | **`S07`:** allow non-`@copy` owned elements in disjoint `par for` writes (`E0422` lifted!) |
| **#290** | `ebec74c3` | `S04`/`QL`: conformance mark `library.op.408/409 [wasm]` as `works` |
| **#291** | `0c8c61a9` | `P07`: harden Kotlin JNI slice truncation/alignment & array `malloc` overflow |
| **#292** | `752388ba` | `T02`: heap `free_q=4096`, `128 KiB` live-frame buffer, reuse `record_scan` |
| **#293** | `e60a8559` | `M02`: support overlapping immutable aliases & reassigned borrows in autodiff |
| **#294** | `3d766101` | `H10`: split `slime-llvm` `wasm_coro`, `conc`, and `proved` below 1,500 lines |
| **#295** | `0e011caf` | `C01`/`llvm`/`P08`: inventory `805` (`703` bound), `codegen_opt` attr group, strip unused macOS `LC_RPATH` |
| **#296** | `2c353873` | `H10`: split `slime-llvm` `driver.rs` IR scan helpers below 1,500 lines |
| **#297** | `5d49e4b7` | `H09`: split `mir_lower`, `yield_gen`, `shake`, and `semantics` below 1,500 lines |
| **#298** | `051c9f98` | `S04`/`QL`: `bench/v008` verify parked Wasm32 channels & semantics after `#268` |
| **#299** | `c47cacc7` | `P07`/`Win`: fix Windows clang `-fPIC`/DLL exports & mock JNI ASan crash |
| **#300** | `2a130c6b` | **`D05`:** volatile-zero heap-backed `Secret<String\|Vec>` buffers across LLVM & Cranelift |
| **#301** | `f071e7b3` | `llvm`: relax proved memory effects for `sret` & indirect ABI params |
| **#302** | `f8f8b3b9` | `Win`/CI: `tools/native_host.py` ignore Clang's `(in-process)` `-###` marker line |

**Glue commit `ed61c669`:** tightened `FULL=46,399 -> 46,397` (`check_contracts.py` + `trusted/mod.rs`), gated `-fsanitize=address,undefined` under `!cfg!(windows)` at 4 `p07_*` sites, and prepended `dir` to `PATH` on Windows `java` run (`p07_closure_bindings.rs:412`). *(Verified E2B: `d05_secret_closure 7/7`, `s04_wasm_heap_frames 7/7`, `win64_abi_uwtable 8/8`, `m02_grad_syntax 2/2`, `t07_composite_visibility_100 2/2`, `p07` `11/13` [only `go`/`swiftc` absent in E2B], `w7/host-check 14/14`.)*

---

## 4. Exact 7 Owner Escalations (Decisions Needed — Zero Waivers Assumed)

| # | Topic | Exact Evidence / Numbers | Decision Required |
| --- | --- | --- | --- |
| 1 | **`boat.dev` ban vs E2B conflict** | `#1347` hard `boat.dev` ban remains active; all Swarm runs use E2B `slime-linux-x64-v2` (`MAX_CONCURRENT=6`, auto-kill). | Clarify whether `boat.dev` stays banned permanently or may resume for extra Linux capacity. |
| 2 | **`C01` `< 8,000` whole-runtime C vs `4,151L` core** | Core `runtime/slime-rt-c/` = **`4,151L` (`< 8,000` PASS)**; full counted `runtime/` = **`46,397L`** exact (post-`W01` + Cand #5 `-2L`; OS/3P drivers alone ~35k–40kL). | Rule whether `< 8,000` applies strictly to core `slime-rt-c/` or requires rewriting all OS/subsystem drivers in Slime/Rust. |
| 3 | **`R18` / `P08` offline kits vs `10 MB`** | `PR #273 R2` proved `<= 10 MB` impossible without dropping compiler code/features: stripped **`bin/slime` alone is `12.09 MB` gz9** (Cand #4 `MacARM64` kit: **`11,724,148 B`**, `Linux`: **`14,062,219 B`** vs decimal `10,000,000 B`). | Explicitly approve a revised offline-kit budget (none assumed) or authorize major compiler-feature/binary split. |
| 4 | **`R18` `8684357a` baseline provenance** | Cand #4 **`R18 52939973523`** (plus `#259`/`#261`) ALL passed **`frozen []` (17/17) + `paired []` (0 misses)** (`shop.check_ms 20.495 < 21.01`!); `8684357a` source-blob mismatch remains documented. | Confirm whether to keep `8684357a` as hard cap (now cleanly beaten!) or re-baseline against current equivalent source blobs. |
| 5 | **`M01` `k19–k30` pure-`u32` GPU `< 1.3x` floor** | PR #199 R2 (`5d362dcb`) verified `0` diffs/`0` ULPs on M5 Max Metal 4 (`6B`+`4.29B`+`14.68M`), `-15.8%..-42.9%` on 7/12; `17/30` (`18/30` w/ `k13`) meet `< 1.3x`. | Authorize/supply 6-vendor GPU hardware runs for `ChipProofCertificate` native fast paths, or keep `k19–k30` honestly open as hardware-gated. |
| 6 | **`C06` `0.0.10 -> 0.1.0` version bump, signing key & security contact** | `Cargo.toml:35` stays `0.0.10` while `docs/security/advisories/index.json` marks `affected: "<0.0.11"`; `SECURITY.md:12-15` is `OPEN`; `SLIME_RELEASE_SIGNING_KEY` absent. | Authorize `0.0.10 -> 0.1.0` release bump, designate private security contact + address, and provision `SLIME_RELEASE_SIGNING_KEY`. |
| 7 | **`QL` `Control shard 0/8..7/8` homogeneous Linux runner pool** (`#2380`) | `40` rounds (`RUNS=20 × 2 controls`) = **`19,200` arms** @ `2.78 s/arm` (`Step 12` = `26.00m`, `qualify` excl. controls `57.55m`/`69.72m`) = **`~961m` (`~16.0h`) sequentially (`2.67×` GH's `360m` cap; `~111m`/shard)**. Mixed Xeon `6975P-C`/EPYC `9V74` on `ubuntu-24.04` yields **`0.39%`** (`1/256`) match chance at 50/50 (`13.4%` at 80/20); `0` historical completed runs. | **Recommended:** Provision a **dedicated homogeneous Linux runner pool** (`qualify-linux.yml:28,203`) keeping `RUNS=20`, `PAIRS=30`, and strict `cpu_identity()`. *(Alternative only if GH-hosted is mandatory: explicitly authorize shrinking `RUNS`/`PAIRS`, altering statistical power — zero weakening assumed.)* |

---

## 5. Complete 44-Provisional-Order Matrix (Post-Candidate #5 `ed61c669`)

All entries cite **Owner Decision `2026-12-30T18:24:19-06:00`**. Ledger (`25ee7605f7ac`) awaits post-Cand #5 refresh (`LED`) once `CI 52954168349`, `R18 52954168395`, and `QL 52954166438` complete.

### 5A. `MISSED TARGET` Orders (28 Open)

| Order | Key Cand #2–#5 PR(s) | Remaining Gaps / Verification Post-Cand #5 (`ed61c669`) | Bucket |
| --- | --- | --- | --- |
| **B05** | `#168,#227,#273` | `-lm` gated, `hello 4,600 B / 93 B`, `b05 6/6`. Left: ICF/cold/shared/on-demand opts, PR cause-diff CI job, showcase HTML rebuild, stripped `.text`, first-run manifest, post-#227 `ci_perf.json`, cross-OS. | `ENG/VER/LED/EXT` |
| **C01** | `#191,#207,#211,#212,#220–#238,#261,#295` | `-948L` pure C cut, 42/42 C tests wired (`unlisted_tests: []`), `CORE=4,151`, `FULL=46,397`, `703` exports. Left: whole-runtime `< 8,000` (owner #2), `slime_safe_core.slime` standalone, cross-OS `runtime-contracts`, Win `c01_trusted_fence`. | `ENG/VER/LED/EXT` |
| **C05** | `#217,#242,#271` | **`READY_AFTER_CAND5_CI`** — `20/20 <= 10s` strict on Z3 `4.8.12`, last 20s timeouts dropped! Left: Cand #5 CI, optional `slime-verify` CLI `--contracts`, Mac Z3 5.5.0 & cross-OS. | `VER/LED/EXT` |
| **D06** | `#179,#186,#223` | **`READY_AFTER_CAND5_CI`** — `420` feature pairs (`413` built, `7` conflict-refused), transitive `enables`/conflicts, real `@!when` spans, stacked `@when`. Left: Cand #5 CI + owner closure decision. | `VER/LED` |
| **D09** | `#155,#256` | Pure-Slime PNG/DEFLATE/JPEG decode speedups & paired bench merged. Left: missing codecs (AV1/VP8/ANMF/MP3/Opus/video/OpenType), SVG `<style>/<text>`/gradients, unwired `gpu.slime` 8 kernels, `<= 1.2x`, `1B` fuzz, PNGSuite/Opus/FLAC, Win/Mac. | `ENG/VER/LED/EXT` |
| **G07** | `#188` | Left: "ordinary function calls build a graph", full Slime-emitted multi-stage `g07_native_bench`, write-never `0` transfer metrics, 256B alignment, `synthesize_fused_mir` skips, physical GPU/multi-GPU. | `ENG/VER/LED/EXT` |
| **L12** | `#202` | Left: `slime fix --edition 0.5` auto-bump `slime.toml`, `{{`+`\` strings, inline `mod`/`@when` `pub fn`, standalone `tests/*.slime`, 77-manifest sweep, `lexer.rs:622-625` `\u{7b}`, `docs/spec/reference/08..11.md` promotion, cross-OS CI. | `ENG/VER/LED` |
| **M01** | `#186,#199` | Left: `k19–k30` pure-`u32` GPU floor (`17/30` / `18/30` `< 1.3x`, owner #5), M5 Max R2 re-check of `5d362dcb`, runtime `GPUM` probe, `MinMax`/`Rounding`, `2^32` 14-transcendental sweeps, 5 non-Apple GPU families. | `ENG/VER/LED/EXT` |
| **M02** | `#219,#274,#293` | **`grad(f)(args...)` syntax + overlapping immutable aliases/reassigned borrows merged!** Left: multi-loop `MemoryBudget::Bytes`, `projectile_50` ratio, `M02/README.md:89`, Cand #5 CI. | `VER/LED` |
| **P05** | `#195,#200,#206,#225,#278` | **`READY_AFTER_CAND5_CI`** — `p05-rustdoc` **`73/73` GREEN** on Cand #3, Cand #4, **AND Cand #5 (`52954168349`)!** **Cand #6 PR #306 R2 (`ead228c6`) `APPROVED` (`#2394`):** guards all 13 `p05_*` nightly probes with `RUSTUP_AUTO_INSTALL=0` (`ci.yml:1774` still fails closed!). | `VER/LED` |
| **P07** | `#228,#282,#291,#299` | `bind --cpp`, Kotlin rich structs + JNI hardening (`#291`), Go `cgocheck2` (`#282`), Win clang/DLL/JNI ASan (`#299`) + glue! Left: vendored C compiler approval, `tinyxml2` zero-copy, Mac Seatbelt + R5b, `go`/`swiftc` on E2B, scorecards. | `ENG/VER/LED/EXT` |
| **P08** | `#222,#259,#263,#273,#295` | `--link`, `canonical_datalayout`, trimmed reuse key, compiler digest, BSD `ar`, unused macOS `LC_RPATH` stripped (`#295`). Left: **`<= 10 MB` kit impossible** (`bin/slime` `12.09 MB` gz9, owner #3), bundled sysroots, `slime.graph.json` exec, real targets + signing IDs. | `ENG/VER/LED/EXT` |
| **R18** | `#209,#230,#240,#259,#261` | **Cand #4 `R18 52939973523` `SUCCESS`: `frozen []` (17/17) + `paired []` (0 misses)!** Left: confirm Cand #5 `52954168395`, `10 MB` kit cap (owner #3), `8684357a` provenance (owner #4). | `VER/LED/EXT` |
| **S04** | `#232,#268,#290,#298` | **Freestanding wasm32 cooperative heap-frame coroutines + `library.op.408/409` + parked Wasm32 `bench/v008` parity!** Left: LLVM/Cranelift growable frames, post-C03/C04 1M/`parked_readers`/perf, 100k live sockets multi-host, Win MSVC, scorecards. | `ENG/VER/LED/EXT` |
| **S05** | `#229` | `TlsStream.poll_ready`, `TcpStream.peer_addr`, phased DNS + 3 conformance rows merged. Left: HTTP/3+QUIC, bulk slice I/O (`/plaintext 0.88x`, `/json 0.87x`), C05 parser proofs, W05 matrix, `live_https_sites`, cross-OS/Wasm. | `ENG/VER/LED` |
| **S07** | `#210,#213,#216,#276,#289` | **`tasks(deadline:)`, `race`, owned `Chan`, `select` 4 backends, AND non-`@copy` owned `par for` writes (`#289`) merged!** Left: `select_recv` untimed external cancel wake, Wasm32 task parking, native C `par_for` pool, cross-OS CI. | `ENG/VER/LED` |
| **T02** | `#221,#249,#292` | `QL f5646d35` `17.92 MB < 50 MB`, `w5 4/4 <= 10%`, `shop c=1 <= 1.10`, **`free_q=4096`, `128 KiB` live-frame buf, reuse `record_scan` (`#292`)!** Left: verify Cand #5 `shop c=4/16/32`, default-on `--record`, standalone game binary, quiet 30-pair `>= 98%`. | `ENG/VER/LED` |
| **T07** | `#198,#214,#285,#288` | **ELF64 `.rela.debug_*` (`t07_100` GREEN on `MacARM64` `#2375`!) + pure-Rust CodeView/PDB reader for WinMSVC `dap --dwarf` (`#288`)!** Left: confirm WinMSVC `t07_*` post-`#288`, `t07_100` rel final `1.74pp`, editor DAP, `Q08` 50 ms. | `VER/LED` |
| **V02** | `#205,#301` | Relaxed proved memory effects for `sret`/indirect ABI params (`#301`). Left: Mac M5 Max v4 60-kernel rerun, `bounds_hoist` `TrapOrder`, `private_layout`, `retain_filter` `nsw/nuw`, `R18 52954168395`. | `ENG/VER/LED` |
| **V04** | `#254,#275,#283` | `SLMRUN02` `target_triple`, `SLMRUN01` extraction, CGU `pgo.order` + `-Os` C-PGO, `PROFRAW_LEAKS=0`. Left: verify `>= 10%` speedup + `<= 2%` A16 size delta, `shop_workload` replays, `A07`/`A33`, cross-OS. | `ENG/VER/LED` |
| **W01** | `#270,#286` | **Native `SLMMCRR1` per-core sync logging + cross-pool `05b:303,499` & `slime_record.c:676` overflow guards merged (`#286`)!** Left: cross-OS (`#840`), quiet 64-core machine (`w01_multicore_replay`). | `VER/LED/EXT` |
| **X02** | `#184,#243` | `realpath`, `ScrollView` role + `1024 B` `SET_VALUE`/event buffer (`SLMD v2`). Left: `std/ui.slime` scalar cursor, macOS `offscreen` SDL3, Linux X11/Wayland + Win + LSan exec, physical keyboards/CJK IME/screen readers + 1 ms stream. | `ENG/VER/LED/EXT` |
| **X03** | `#185,#265` | **`Desktop pkg` + `Windows clean-machine` both `SUCCESS` on Cand #4 (`combase.dll` `#265`)!** Left: `< 5 MB` Mac app (`7.44 MB` Homebrew dylibs), cold-start, Win `StateId` & NSIS exec, Linux `.AppImage` & `0.1.1` `.deb`, ad-hoc `spctl`, physical desktops. | `ENG/VER/LED/EXT` |
| **X04** | `#193` | Left: Android SDK/Gradle/NDK/emulator, in-tree `slime run --device`, full iOS sim `.app` link, remaining Android JNI bindings, physical iPhone + Android + developer accounts. | `ENG/VER/LED/EXT` |
| **X10** | `#197` | All 4 code defects closed (`93549375`). Left: physical browsers on `web_host/index.html`, macOS/Win C fallback exec, minor `makeImports` (`:656,691,819`) & export (`:838`). | `ENG/VER/LED` |
| **Y05** | `#245` | 20 real compiled profiler programs, GPU tie-break, `relay` verified. Left: quiet-host zero-code-change native `< 1%` (with `T02`), PMU/GPU timestamps (`G10`), live container/cloud host, cross-OS, `A23–A26`. | `ENG/VER/LED` |
| **Y08** | `#192,#269` | Unix-only imports & `pid_alive` gated. Left: Win `child_run_piped` (`NotSupported`) & `argv[0]`, Win/Mac/ARM64 exec, distinct-host replay, `check_contracts` clang check, `A23–A25`/`A01`/`A26`. | `ENG/VER/LED` |
| **Z01** | `#241` | Zero `SLIME-26` `E01xx`, sound inference, sibling cycle breakers. Left: record Wave 4 `SLIME-26`/`OPEN-100` M-clean & whole-pkg counts, gap to `>= 90%` (`E0211`/`E0208` traits), Mac ARM64 parity rerun. | `ENG/VER/LED` |

### 5B. `EXTERNAL/OTHER` Orders (16 Open — Post-Cand #5 Delta)

| Order | Key Cand #2–#5 PR | Remaining Non-External Gaps / Verification | External Owner-Only Requirement |
| --- | --- | --- | --- |
| **C06** | `#236` | Registry SQLite tx + counts merged. Left: `Cargo.toml:35` `0.0.10` vs `<0.0.11`, inherited C01/D05, Mac R2, paired perf, cross-OS, `A01/A26`. | Private security contact (`SECURITY.md:12-15`) + `SLIME_RELEASE_SIGNING_KEY`. |
| **D05** | `#231,#272,#287,#300` | **`expose_secret()` temps (`#287`) AND heap-backed `Secret<String\|Vec>` volatile-zero across LLVM+Cranelift (`#300`) merged!** Left: Linux 1M `x25519`, dudect/Wycheproof, cross-OS. | Funded third-party crypto audit (`std/crypto/AUDIT.md`). |
| **E01** | — | `run_experiment.sh` Metal+WebGPU only, M01 `k19–k30`, quiet thermal rerun, `A32`, reviewer note. | Physical NVIDIA/AMD/Intel/Qualcomm/ARM GPUs. |
| **E08** | — | `harness.m` Metal-only, no resident GPU, 9/30 stencils, `A11` negative result, quiet rerun, `plan.json` wording. | 2nd physical host & discrete/non-Apple GPU. |
| **G01** | `#252,#253` | `@gpu`/`@cpu_gpu` caps/IO/FFI/recursion + 4 storage guards merged. Left: `compile_to_mir` `@gpu`, full 55 `std` sweep, quiet perf, `A10–A14, A19`. | Non-Apple physical GPUs (Metal 4 already ran). |
| **G04** | `#233` | Safari WebDriver, `slime_host.d.mts` parity, `web_compute` 4/4 merged. **Cand #6 PR #304 (`8c8bdb5c`) `APPROVED` (`#2387`):** `ts_emit.rs` `/// <reference lib="esnext.disposable" />` fixes `TS2550`. Left: FF Nightly headless `null`, optional npm `webgpu`, Safari/FF WebGPU, `maps.wasm`. | Real macOS Safari + iPhone Safari. |
| **G06** | `#194` | Honest D3D12 `PROBE` + PTX `12/14`. Left: Win D3D12 `DISPATCH`/buffer/HLSL, Vulkan `storage_textures` & 16-slot cap, `v007_ops.toml` `Gpu.*`, FF Playwright, `radix_*`, `dxc` SM 6.0, quiet perf, Safari UI. | Discrete Metal, hardware Vulkan, Win D3D12, CUDA `sm_80`. |
| **G11** | — | OS RT scheduling unwired, `clap-validator`, Win/ARM64, `l06_*` R2, stale README `44,062`. | Hardware-clocked DAC/ADC 1M-block run. |
| **R02** | — | Dup analysis blocked on originals, Linux corpus run, `README:264` vs `"garnet"`. | Original 1,167 + 16 cases; move `holdout/` out of Git. |
| **R12** | `#234` | Headless clipboard/save parity + dead-PID orphan temp cleanup merged. Left: `PickedFile` name accessor, Linux/Win exec, `tools/ci.sh`. | Physical Mac kbd + 2nd IME + OS pickers + power-loss test. |
| **R19** | — | **Watch Cand #5 `QL 52954166438` (Step 11; `#290/#298` fixed stale `E0426`!) + `CI 52954168349`.** `c01-closure-lead` (`#2380`) proved `Control shard` needs homogeneous runner pool (**owner #7** — `~16.0h` seq, `0.39%` Xeon/EPYC match!). Left: 9-run same-SHA bar, Win ASan/UBSan, stale `3d0dca12` ledger. | Owner R18 + #7 runner pool rulings + hosted Mac same-SHA runs. |
| **S06** | — | W5 paired perf FAIL vs `rust_order`, `std/http.slime:2508` empty body, Shop serial accept, `live_postgres_*`, `A07/A08/A09/A19/A22`. | Physical switched-PDU DUT, 1,000 power cuts. |
| **V03** | `#239` | `tables.rs` & `v03_simd_matrix.rs` split under 1,500L + README refreshed. Left: `--strict-nan >=80%` miss (`znver5` `19/20`, M5 Max `13/20`), R2 M5 Max NEON, Win/ARM64. | Physical **SVE** & **RVV** silicon (`znver5` AVX-512F ran). |
| **X07** | `#247,#273` | `fx` golden parity, Wasm/f32 zero-array `memset`, `x07_audio_hosts_e2e 2/2`. Left: `SCHED_OTHER` glitches, `slime_audio_synth` size, `clap-validator`, Mac/Win/ARM64, real WebGPU, wrong ledger commit `9ca44dc8`. | Physical DAC/ADC + real DAW @ 64 samples. |
| **Y01** | `#237` | `examples.mjs` synced, `reference.md` (`56 std / 253 codes`), guide golden refreshed. Left: Linux R2 rerun, quiet `check_ms`, fresh-agent walkthrough, uncataloged `explain.rs` codes. | 20 first-time devs (`>=18/20` zero-hint, offline, `390px`). |
| **Y02** | `#201` | `onSubmit()` vs `navigate()` race fixed (`0f7a2ba9`); Mac 3/3 browsers PASS (`7,624 B` gz). Left: confirm `#201` regression on Cand #5 Mac/CI. | Physical slow phone + iPhone Safari (`< 10 KB` island). |

---

## 6. Candidate #6 Queue (`4/4` APPROVED Off `ed61c669`, `0` Open Reviews)

| PR / Task | Head SHA / Owner | Status | Summary / Verified Checks |
| --- | --- | --- | --- |
| **#303** (`v0.1.0/fix/cand6-spec-facts`) | `6660bdcd` (`t07-s04-s05-lead`) | **`APPROVED`** (`#2384`, `s07-close-reviewer`) | `python3 tools/spec_facts.py --write` (`00-overview.md` `1087->1090`, `cli-and-mcp.md`, `facts.json`); `--check` OK, `test_spec_facts` **9/9**, `merge-tree` `3643f7ad`. |
| **#304** (`v0.1.0/fix/cand6-ts-disposable`) | `8c8bdb5c` (`ci-platform-team`) | **`APPROVED`** (`#2387`, `p08-close-reviewer`) | `ts_emit.rs:46` `/// <reference lib="esnext.disposable" />` in `.d.ts`/`.d.mts` only (fixes `TS2550`); `clippy` 0w/0e, `tsc 5.9.3` pos+neg, `merge-tree` `dae35fa7`. |
| **#305** (`v0.1.0/fix/h09-split-reverse`) | `0a6b29b9` (`win64-abi-fixer`) | **`APPROVED`** (`#2391`, `m02-close-reviewer`) | Pure 6-way split of `crates/slime-mir/src/autodiff/reverse.rs` (`4,387L -> <= 1,123L`, **0 files > 1,500L** left in `slime-lower`/`slime-mir`); `72/72` chunks exact, `h09_split_guard` **3/3**, `m02_*` PASS, `merge-tree` `01401b44`. |
| **#306 R2** (`v0.1.0/fix/p05-nightly-probe`) | `ead228c6` (`p05-closure-lead`) | **`APPROVED`** (`#2394`, `p08-close-reviewer`) | All **13** `p05_*` nightly probes check `rustup toolchain list` + `RUSTUP_AUTO_INSTALL=0` (`p05_reexports.rs:460` cargo check); `ci.yml:1774` still fails closed; `clippy` 0w/0e, `73/73` + R2 `9/9`, `merge-tree` `c6c81597`. |
| **`QL` control-shard analysis** | `c01-closure-lead` | **`DONE`** (`#2380`) | Escalated as **Owner Escalation #7** (`~16.0h` seq / `2.67×` `360m` cap, `0.39%` Xeon/EPYC match — homogeneous Linux runner pool required). |
| **Cand #5 CI monitor** | `r18-r19-qual-agent` | **Monitoring** | Tracking `CI 52954168349`, `R18 52954168395`, `QL 52954166438`, `plan 52954168381` (Cand #4 `Linux` partial log harvested in `#2378`). |
