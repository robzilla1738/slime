# Slime v0.1.0 Stabilization Dashboard — Candidate #3

> **Hard merge freeze active on `v0.1.0/integration` at Candidate #3 `f5646d35facf6738202c7e4f43ab40d6a540588f`.**
> Candidate #3 fast-forwarded `dcf92ece -> f5646d35` with **46 `--no-ff` merges + 1 glue commit** (`72` total stabilization PRs across Cand #2 + Cand #3). Do **not** merge to `v0.1.0/integration`, push to `v0.1.0/integration`, or cancel any Candidate #3 run until the coordinator lifts the freeze.
>
> **Owner Decision (`2026-12-30T18:24:19-06:00`):** Closing previously missed or provisionally accepted targets is authorized **ONLY** once their **ORIGINAL requirements** are demonstrably met, independently verified, and supported by reproducible evidence. Zero waiving, weakening, redefining, or lowering of any target is permitted.

**Snapshot metadata**

| Field | Value |
| --- | --- |
| Frozen candidate SHA (`origin/v0.1.0/integration`) | `f5646d35facf6738202c7e4f43ab40d6a540588f` (**Candidate #3**: 46 PRs `#213–#258` + glue commit `f5646d35` atop Cand #2 `dcf92ece`) |
| Ledger tip (`origin/v0.1.0/ledger`) | `25ee7605f7ac` (unchanged pending Cand #3 CI & owner-authorized reconciliation) |
| Dashboard branch | `v0.1.0/stabilization-dashboard` (draft [PR #190](https://github.com/robzilla1738/slime/pull/190); worktree `slime-v100-stab-dash`; **not merged during freeze**) |
| Audit timestamp | `2026-12-31T08:02Z` (`2026-12-31T02:02-06:00`) |
| Candidate #3 verified metrics (E2B `slime-linux-x64-v2` + macOS local guards) | `COMPILER_BYTES=36,983,848 B` (**3.74 MB under `40,722,312 B`**), `CORE=4,151 / 8,000`, `FULL=46,181` (**tightened `-428L` from `46,609`**!), `inventory.tsv=800` (`643` `host_capability`), workspace `clippy --all-targets -- -D warnings` **0w/0e**, `docs_codeblocks` **99/99**, `tools/tests/*.test.mjs` **43/43**, `test_audit` **8/8**, `validate_editor` **PASS**, `slimefall` `shaders` **22**, `conformance` **0 errors**, `cli_command_goldens` **2/2**, `reproducible_locks` **1/1** |
| Safety / compute policy | Zero `boat.dev` calls (ban active), zero ungranted Mac Cargo builds, zero edits to `tools/ci_perf_baseline.json`, zero `SLIME_PERF_OVERRIDE`, zero `strip = "symbols"` / sidecars |

---

## 1. Honest Progress Counts (Provisional ≠ Finished)

Provisional acceptances with open checks or missed targets are **never** counted as finished. All 44 provisional orders remain open in the ledger until live Candidate #3 CI verifies them and any remaining original requirements/owner escalations clear.

| Category | Count | Share of 177 | Notes |
| --- | ---: | ---: | --- |
| **Fully Accepted** (no open checks / no missed target) | **90** | 50.8% | Accepted strictly per `swarm.py status` |
| **Provisional Open — `MISSED TARGET`** | **28** | 15.8% | `B05, C01, C05, D06, D09, G07, L12, M01, M02, P05, P07, P08, R18, S04, S05, S07, T02, T07, V02, V04, W01, X02, X03, X04, X10, Y05, Y08, Z01` |
| **Provisional Open — `EXTERNAL/OTHER`** | **16** | 9.0% | `C06, D05, E01, E08, G01, G04, G06, G11, R02, R12, R19, S06, V03, X07, Y01, Y02` |
| **Provisional Closed** (under `2026-12-30T18:24:19-06:00` Decision) | **0** | 0.0% | **`3 READY_AFTER_CAND3_CI` (`P05`, `D06`, `C05` w/ `#271`)** — awaiting Cand #3 cross-OS CI + Cand #4 merge + owner closure authorization! |
| **In Review / Active** | **0 / 0** | 0.0% | `9` unstarted unlocked (`6` together: `P09 P06 P10 Q07 X05 P03`); held behind stabilization-first pivot |
| **Remaining (unstarted / blocked downstream)** | **43** | 24.3% | `177 - 90 - 44 = 43` |
| **Total Roadmap Orders** | **177** | 100.0% | Verified against `docs/v0.1.0/plan.json` and `docs/v0.1.0/swarm.py status` |

---

## 2. Live Candidate #3 CI Runs (`f5646d35facf6738202c7e4f43ab40d6a540588f`)

**Do NOT cancel any of the 4 live Candidate #3 runs below:**

| Workflow | Run | Status (`07:21Z`) | Key Watches / Current State |
| --- | --- | --- | --- |
| **CI** (`ci.yml`) | [52918612778](https://github.com/robzilla1738/slime/actions/runs/52918612778) | `in_progress` | **SUCCESS:** **`P05 nightly rustdoc JSON (73/73!)`** ([163833086280](https://github.com/robzilla1738/slime/actions/runs/52918612778/job/163833086280)), `Cross-compile`, all 4 `CI self-check`s. **Flags:** `Desktop pkg` `failure` (`combase.dll` -> fixed in Cand #4 **PR #265**), `Win clean-machine` cascaded `failure`; `WinMSVC` in Step 13 (`clippy`), `Linux` in Step 12 (`kit`) + Step 15 (`conformance`), `MacARM64` in Step 10 (`kit`) + Step 14 (`7 apps`), `MacIntel` `in_progress`. |
| **Linux performance comparison** (`r18-performance.yml`) | [52918612767](https://github.com/robzilla1738/slime/actions/runs/52918612767) / [52921103548](https://github.com/robzilla1738/slime/actions/runs/52921103548) | `completed/failure` (runner variance) | **`f5646d35` both runs hit `paired reference verdict: []` (0 misses!)** (`52921103548` hit `1.19x` slow runner, `shop.check_ms +19.0%`). **Both `PR #259` (`7d44e8c7`) [52919381648](https://github.com/robzilla1738/slime/actions/runs/52919381648) AND `PR #261 R2` (`eec373ef`) [52921707796](https://github.com/robzilla1738/slime/actions/runs/52921707796): `completed/success` — `frozen []` (17/17!) AND `paired []` (0 misses!)**. |
| **Linux candidate qualification** (`qualify-linux.yml`) | [52918615247](https://github.com/robzilla1738/slime/actions/runs/52918615247) | `in_progress` | Dispatched with `-f candidate=f5646d35facf6738202c7e4f43ab40d6a540588f` — watch Step 14 -> **`controls-0..7`**. |
| **v0.1.0 plan** (`v010-plan.yml`) | [52918612679](https://github.com/robzilla1738/slime/actions/runs/52918612679) | `completed/success` | `Plan, no nerfs and claims` **PASS** (`06:50:46Z`). |

### Candidate #2 Final Reference Outcomes (`dcf92ece`, Superseded by Cand #3)
- `v0.1.0 plan` [52894363297](https://github.com/robzilla1738/slime/actions/runs/52894363297): **SUCCESS**; `E06 Windows` [52894363279](https://github.com/robzilla1738/slime/actions/runs/52894363279): **SUCCESS**.
- `R18` [52894363316](https://github.com/robzilla1738/slime/actions/runs/52894363316): **`frozen reference verdict: []` (17/17 PASS!)**, `compiler_bytes=36,618,744 B` (`-10.08%` vs `40,722,312 B`); only 2 paired misses remained (`order_service.check_ms +3.5%`, `order_service.release_build_ms +7.3%`) — both targeted by Cand #3 PRs `#240` & `#230`!
- `CI` [52894363294](https://github.com/robzilla1738/slime/actions/runs/52894363294): **SUCCESS** on `P05 nightly rustdoc JSON (58/58)`, `Cross-compile`, all 4 `CI self-check`s, and **`MacARM64` 7 apps + `release perf gate` + byte-identical `order_policy.wasm`**; test-count trends improved to **`WinMSVC 197 -> 163`** and **`Linux 74 -> 62`** (remaining failures, `Desktop pkg` dummy DLL, and `Win clean-install` targeted by Cand #3 `#218/#246/#248/#250/#251/#255/#257/#258`). `macOS Intel` timed out/cancelled (`180m`).
- `QL` [52894455518](https://github.com/robzilla1738/slime/actions/runs/52894455518): `completed/failure` (`controls-0..7` skipped).

---

## 3. Candidate #3 Composition (46 Merged PRs `#213–#258` + Glue `f5646d35`)

Merged sequentially `--no-ff` onto `dcf92ece` -> **`f5646d35facf6738202c7e4f43ab40d6a540588f`** (`0` skipped; `#213/#214/#216/#242/#243/#249/#251` remain `[OPEN]` on GitHub only because their exact head SHAs were merged manually via `--no-ff` and should be closed after reconciliation).

| Area / Order | PRs (Exact Merged Head SHAs) | Summary of Landed Closure Work |
| --- | --- | --- |
| **`C01`** (`-948L` pure C) | `#220` (`dea9b43e`), `#224` (`16b3f304`), `#226` (`937020e0`), `#235` (`fd578b03`), `#238` (`24cae3ea`) | PR-3a..3e dedup: HTTP/WS (`-135L`), `slime_io.c` (`-244L`), `slime_tasks.c` (`-272L` + `send_waiters` `memmove` fix), ABI/`io_v1`/`child_scope` (`-258L`), store/a11y/desktop/streams (`-39L`); full ratchet tightened **`46,609 -> 46,181`**. |
| **`C05`** (Z3 4.8.12) | `#217` (`1ff47ca4`), `#242` (`d116c9dc`) | Proved `map.erase_index` & `split_cents <= 9s` + home-distance ordering `<= 8s`, scoped `ProbeDist0` guard, honest assert fallback. |
| **`S07`** | `#213` (`f21d960c`), `#216` (`dde13421`) | `tasks(deadline:)`, contextual `race`, owned `Chan` transfers in Cranelift; contextual `select { ... }` zero-poll waits across all 4 backends (Wasm32, Win `WSAPoll`, `slime-replay` `Select(chans)`). |
| **`T07`** | `#214` (`f74ab15a`) | Release DWARF audit alignment (`apps/notes` `-O3` **`90.35%`**), `snapshot.rs` callee `ret_block` fix (`t07_100` dev `100/100`), synthetic `conc` params `is_temporary` (`t07_100` rel `88.26%`). |
| **`T02` / `record-perf`** | `#221` (`f12c63dc`), `#249` (`3b09f034`) | `HEAP_MARK`/`FREE_GEN` TLS live set, zero-copy slab swap, inline allocator (`-8L`); `REC_TAG_BATCH=1` compact ring frames + packed TLS hot path. |
| **`R18`** | `#230` (`00e75bda`), `#240` (`26959b3a`) | Omit dead non-worker LLVM IR twins (`-43%` `order_service` IR, `-9.9%` release build); skip unused `PackageInterface::from_graph` in `slime check`. |
| **`B05` / `D06` / `M02`** | `#227` (`dd465caa`), `#223` (`d9148b84`), `#219` (`7d062415`) | `B05`: gate `-lm` on math refs, fix `release_size`/sweep/goldens. `D06`: transitive feature `enables`/conflicts, real `@!when` spans, stacked `@when`. `M02`: terminator shadow scan, `p40`/`p41` VM exec, scalar frame budget accounting. |
| **`P05` / `P07` / `P08`** | `#225` (`26ace503`), `#228` (`2a97116f`), `#222` (`4a4a318c`) | `P05`: wire 4 missing tests into `p05-rustdoc` CI + external default-type bounds. `P07`: `bind --cpp` CLI, Kotlin rich struct fields, Go `Array/Str/Slice` returns & composites. `P08`: `--link`, `canonical_datalayout` delegation, trimmed reuse key, compiler content digest. |
| **`S04` / `S05` / `V04` / `D09`** | `#232` (`187a6bc1`), `#229` (`e2b2a557`), `#254` (`c39dd18c`), `#256` (`2bfe7554`) | `S04`: Wasm VM task parking/seeded parity, 1M Rust parked test, README fixes. `S05`: `TlsStream.poll_ready`, `TcpStream.peer_addr`, phased DNS connect (+3 conformance rows in glue). `V04`: `SLMRUN02` `target_triple`, `SLMRUN01` extraction, worker/C-runtime PGO, CGU parity. `D09`: pure-Slime PNG/DEFLATE/JPEG decode speedups & paired benchmark. |
| **`X02` / `Y05` / `Z01`** | `#243` (`f09b7763`), `#245` (`d45ce9fc`), `#241` (`31bf481f`) | `X02`: `ScrollView` a11y role + `1024 B` `SET_VALUE`/event buffer (`SLMD v2`). `Y05`: 20 real compiled profiler programs, GPU tie-break, `relay` verified. `Z01` W4: zero `SLIME-26` `E01xx`, sound inference, sibling cycle breakers. |
| **`EXT/OTHER` fixes** | `#231` (`D05`), `#233` (`G04`), `#234` (`R12`), `#236` (`C06`), `#237` (`Y01`), `#239` (`V03`), `#247` (`X07`), `#252` (`G01`) | `D05`: `Secret<T>` zero-on-drop, incremental dedup, `t14b`, `E0611`. `G04`: Safari WebDriver, `slime_host.d.mts` parity, `web_compute` 4/4. `R12`: headless clipboard/save parity, orphan temp cleanup. `C06`: registry SQLite tx + counts. `Y01`: `examples.mjs` sync, `reference.md` (`56 std / 253 codes`). `V03`: split `tables.rs` & `v03_simd_matrix.rs`. `X07`: `fx` golden parity, Wasm/f32 zero-array `memset`. `G01`: `@gpu`/`@cpu_gpu` caps/IO/FFI/recursion enforcement. |
| **CI / ABI / Compiler / Tests** | `#215`, `#218`, `#244`, `#246`, `#248`, `#250`, `#251`, `#253`, `#255`, `#257`, `#258` | `v05_stdlib` `@no_alloc` scope (`#215`), WinMSVC 35+ fixes (`#218`), split 5 `>1500L` files under H09 (`#244`), Win64 aggregate ABI/`uwtable(sync)`/CodeView (`#246`), PR-D clippy/editor/`SKILL.md`/lock/PE/`WinMSVC` (`#248`), 9 `E0315` `uses { Console }` (`#250`), SysV `Vec3`/Win64 small-struct/`Slice`/`extern_c` (`#251`), 4 `@gpu(compute)` guards (`#253`), `SlimeDb::update_file` stack `460KB->32KB` (`#255`), PR-E Slimefall/H04/`fiber_cache`/`r13` (`#257`), wrong-arity builtin check (`#258`). |

**Glue commit `f5646d35` (11 files, `+201/-12`):** ratchet `46_609 -> 46_181`, `stream_parser/slime.lock`, `guide/json.txt` (`6168 -> 5814`), `size/help.txt`, and 3 `S05` conformance rows (`12` cells × `4` backends: `7 works, 5 refused:TRAP_14`). **3 merge conflicts resolved cleanly:** `completions/output.txt` (`#227×#228`), `ops/module.rs` (`#216×#230`), `build/mod.rs` (`#222×#254`).

---

## 4. Exact 6 Owner Escalations (Decisions Needed — Zero Waivers Assumed)

| # | Topic | Exact Evidence / Numbers | Decision Required |
| --- | --- | --- | --- |
| 1 | **`boat.dev` ban vs E2B conflict** | `#1347` hard `boat.dev` ban remains active; all Swarm runs use E2B `slime-linux-x64-v2` (`MAX_CONCURRENT=6`, auto-kill). | Clarify whether `boat.dev` stays banned permanently or may resume for extra Linux capacity. |
| 2 | **`C01` `< 8,000` whole-runtime C vs `4,151L` core** | Core `runtime/slime-rt-c/` = **`4,151L` (`< 8,000` PASS)**; full counted `runtime/` = **`<= 46,181L`** after **`-948L`** Cand #3 PR-3a..3e cuts (OS/3P drivers alone ~35k–40kL). | Rule whether `< 8,000` applies strictly to core `slime-rt-c/` or requires rewriting all OS/subsystem drivers in Slime/Rust. |
| 3 | **`R18` / `P08` offline kits vs `10 MB`** | **`PR #273 R2` (`#2200`) proved `<= 10 MB` impossible without dropping compiler code/features:** stripped **`bin/slime` alone is `12.09 MB` gz9** (Cand #2 total kits: `macos-arm64` `11.40 MB`, `linux` `13.62 MB` vs decimal `10,000,000 B`). | Explicitly approve a revised offline-kit budget (none assumed) or authorize major compiler-feature/binary split. |
| 4 | **`R18` `8684357a` baseline provenance** | Cand #2 `R18 52894363316` already hit **`frozen reference verdict: []` (17/17 PASS!)**; `8684357a` source-blob mismatch remains documented in `R18/README.md`. | Confirm whether to keep `8684357a` as hard cap (now beaten on frozen!) or re-baseline against current equivalent source blobs. |
| 5 | **`M01` `k19–k30` pure-`u32` GPU `< 1.3x` floor** | PR #199 R2 (`5d362dcb`) verified `0` diffs/`0` ULPs on M5 Max Metal 4 (`6B`+`4.29B`+`14.68M`), `-15.8%..-42.9%` on 7/12; `17/30` (`18/30` w/ `k13`) meet `< 1.3x`. | Authorize/supply 6-vendor GPU hardware runs for `ChipProofCertificate` native fast paths, or keep `k19–k30` honestly open as hardware-gated. |
| 6 | **`C06` `0.0.10 -> 0.1.0` version bump, signing key & security contact** | `Cargo.toml:35` stays `0.0.10` while `docs/security/advisories/index.json` marks `affected: "<0.0.11"` (`slime upgrade --check` exits 1); `SECURITY.md:12-15` is `OPEN`; `SLIME_RELEASE_SIGNING_KEY` absent (`.github/workflows/release.yml:147,182-201`). | Authorize `0.0.10 -> 0.1.0` release bump, designate private security contact + address, and provision `SLIME_RELEASE_SIGNING_KEY` + pinned pubkey. |

---

## 5. Complete 44-Provisional-Order Matrix (Post-Candidate #3 `f5646d35`)

All entries cite **Owner Decision `2026-12-30T18:24:19-06:00`**. All 44 ledger lines now require post-Cand #3 refresh (`LED`) once `CI 52918612778`, `R18 52918612767`, and `QL 52918615247` complete.

### 5A. `MISSED TARGET` Orders (28 Open)

| Order | Cand #3 PR(s) | Remaining Gaps / Verification Post-Cand #3 (`f5646d35`) | Bucket |
| --- | --- | --- | --- |
| **B05** | `#227` (+ Cand #4 **`#273`**) | `-lm` gated, `release_size`/sweep/goldens fixed; **PR #273 R2 verified `hello 4,600 B / 93 B` & `b05_size_attribution 6/6` (`#2200`)**. Left: compiler ICF/cold/shared/on-demand opts, PR cause-diff CI job, showcase HTML rebuild, stripped `.text`, first-run manifest, post-#227 `ci_perf.json`, cross-OS (`#840`). | `ENG/VER/LED/EXT` |
| **C01** | `#220,#224,#226,#235,#238` | **`-948L` pure C cut!** `FULL=46,181` (down from `46,609`), `CORE=4,151`, `inventory=800` (`0` legacy contract-only). Left: whole-runtime `< 8,000` (owner escalation #2), `slime_safe_core.slime` standalone, Cand #3 CI `runtime-contracts`, Win `c01_trusted_fence`. | `ENG/VER/LED/EXT` |
| **C05** | `#217,#242` (+ Cand #4 **`#271`**) | **`READY_AFTER_CAND3_CI` w/ PR #271 (`7cbed11a`, `20/20 <= 10s` strict!)** — dropped last `20s` test timeouts & refreshed C05 evidence! Left: Cand #4 merge, `slime-verify` CLI `--contracts` wiring, Mac Z3 5.5.0 & cross-OS runs. | `VER/LED/EXT` |
| **D06** | `#223` | Transitive `enables`/conflicts, real `@!when` spans, stacked `@when` fixed. Left: active inline `when` `linked_bytes: null`, `MAX_SOLVER_FEATURES=12`, proposed syntax, Win/bare-metal/WASI native exec, `D06/README.md` R1 stats. | `ENG/VER/LED/EXT` |
| **D09** | `#256` | Pure-Slime PNG/DEFLATE/JPEG decode speedups & paired bench merged. Left: missing codecs (AV1/VP8/ANMF/MP3/Opus waveform/video/OpenType), SVG `<style>/<text>`/gradients, unwired `gpu.slime` 8 kernels, `<= 1.2x` target check, `1B` fuzz, PNGSuite/Opus/FLAC, Win/Mac runs. | `ENG/VER/LED/EXT` |
| **G07** | *(Cand #2 `#188`)* | Left: "ordinary function calls build a graph", full Slime-emitted multi-stage `g07_native_bench` (`fused/hand_plain >1.10x`), write-never `0` transfer metrics, 256B alignment mismatch, `synthesize_fused_mir` skips, physical GPU/multi-GPU. | `ENG/VER/LED/EXT` |
| **L12** | *(Cand #2 `#202`)* | Left: `slime fix --edition 0.5` auto-bump `slime.toml`, `{{`+`\` strings, inline `mod`/`@when` `pub fn`, standalone `tests/*.slime`, 77-manifest runtime sweep, `lexer.rs:622-625` `\u{7b}`, `docs/spec/reference/08..11.md` promotion (unblocked by `#186`!), Cand #3 Mac/Win CI. | `ENG/VER/LED` |
| **M01** | *(Cand #2 `#186,#199`)* | Left: `k19–k30` pure-`u32` GPU floor (`17/30` / `18/30` `< 1.3x`, owner escalation #5), M5 Max R2 re-check of `5d362dcb`, runtime `GPUM` probe, `MinMax`/`Rounding`, `2^32` 14-transcendental sweeps, 5 non-Apple GPU families. | `ENG/VER/LED/EXT` |
| **M02** | `#219` (+ Cand #4 **`#274`**) | Terminator shadow scan, `p40`/`p41` VM exec, scalar frame budget fixed (`E0319` fixed in `#196`); **Cand #4 PR #274 (`139fca1e`) wires `grad(f)(args...)` surface syntax!** Left: multi-loop `MemoryBudget::Bytes`, `projectile_50` ratio, `M02/README.md:89` `D06` misattribution, Cand #3/#4 CI. | `VER/LED` |
| **P05** | `#225` | **`READY_AFTER_CAND3_CI` (`#2178`) — `p05-rustdoc` PASSED `73/73` GREEN on `f5646d35` (`163833086280`)!** Raised bar `45/50` substantive crates (`0` derive-only, `22/22` cdylib/staticlib, `0` fake stubs), `--features`, `ForeignWakeHook`, DWARF, Linux LSan. Awaits Cand #3 cross-OS CI + Owner Decision `2026-12-30T18:24:19-06:00`. | `VER/LED` |
| **P07** | `#228` | `bind --cpp` CLI, Kotlin rich struct fields, Go `Array/Str/Slice` returns & composites merged! Left: `tinyxml2` zero-copy `string_view`/`vector`, thread affinity default, Mac Seatbelt + R5b, vendored C compiler approval, Win x64, Linux `swiftc`, scorecards. | `ENG/VER/LED/EXT` |
| **P08** | `#222` | `--link`, `canonical_datalayout` delegation, trimmed reuse key, compiler content digest merged! Left: bundled cross-sysroots (`P08_MISSING_TOOLCHAIN`), `slime.graph.json` multi-node execution, metadata-only profiler, `package_toolchain.sh --verify`, real target machines + Mac/Win signing IDs. | `ENG/VER/LED/EXT` |
| **R18** | `#230,#240` | **`PR #259` (`7d44e8c7`, Cand #3 + BSD `ar`) PASSED `r18-performance.yml` (`52919381648`): `frozen []` (17/17) + `paired []` (0 misses)!** (`f5646d35` `52918612767`: `paired []`, slower-runner variance on `dispatch`/`shop` `check_ms`). Left: `macos-arm64` (`11.40 MB`) & `linux` (`13.62 MB`) offline kits vs `10 MB` (owner #3), `8684357a` provenance (owner #4). | `VER/LED/EXT` |
| **S04** | `#232` (+ Cand #4 **`#268`**) | Wasm VM task parking/seeded parity, 1M Rust parked test, README fixes merged; **Cand #4 PR #268 (`e3097115`) adds freestanding wasm32 cooperative heap-frame coroutines!** Left: LLVM/Cranelift growable frames, post-C03/C04 1M/`parked_readers`/perf, 100k live sockets multi-host, Win MSVC, scorecards. | `ENG/VER/LED/EXT` |
| **S05** | `#229` | `TlsStream.poll_ready`, `TcpStream.peer_addr`, phased DNS connect + 3 conformance rows merged! Left: HTTP/3 & QUIC, bulk slice I/O (`/plaintext 0.88x`, `/json 0.87x`), C05 parser proofs, W05 fault matrix, `live_https_sites`, cross-OS/Wasm. | `ENG/VER/LED` |
| **S07** | `#213,#216` | `tasks(deadline:)`, `race`, owned `Chan`, and contextual `select { ... }` all 4 backends merged! Left: handle-bearing `par for`, Wasm32 task parking, native C `par_for` pool, formal C `>= 3.60x`, Mac/Win/ARM64 runs, scorecards. | `ENG/VER/LED` |
| **T02** | `#221,#249` | `HEAP_MARK`/`FREE_GEN`, zero-copy slab swap, `REC_TAG_BATCH=1` compact ring frames, packed TLS hot path merged! Left: re-measure `w5`/`shop` `< 50 MB/10 min` & quiet 30-pair `>= 98%`/`>= 88%`, default-on `--record`, standalone game binary, cross-OS. | `ENG/VER/LED` |
| **T07** | `#214` | `apps/notes` `-O3` **`90.35%`**, `t07_100` dev **`100/100`**, rel **`88.26%`**! Left: final `1.74pp` on `t07_100` rel (LLVM 23 `#dbg_value`), `apps/slime_editor` DAP, `Q08` 50 ms, Mac `.dSYM`/Win/ARM64 runs. | `ENG/VER/LED` |
| **V02** | *(Cand #2 `#205`)* | Left: re-measure Mac M5 Max v4 60-kernel suite (`behind_ovf>2%=9` pre-#205), `bounds_hoist` `TrapOrder`, `private_layout`, `retain_filter` `nsw/nuw`, `R18 52918612767`. | `ENG/VER/LED` |
| **V04** | `#254` (+ Cand #4 **`#275`**) | `SLMRUN02` `target_triple`, `SLMRUN01` extraction, worker/C-runtime PGO, CGU parity merged; **Cand #4 PR #275 (`a4e9cde4`) maps CGU-renamed symbols in `pgo.order` & uses `-Os` for C-runtime PGO!** Left: verify `>= 10%` speedup + `<= 2%` A16 size delta on both services, `shop_workload` replays, `A07`/`A33`, cross-OS. | `ENG/VER/LED` |
| **W01** | *(Cand #1 `#153` + Cand #4 **`#270`**)* | **Cand #4 PR #270 (`f4732a25`, `APPROVED` `#2225`) wires native `SLMMCRR1` per-core sync logging into `slime-rt-tasks/record`** (`FULL_RUNTIME_RATCHET_LINES 46,181 -> 46,399`, `slime-rt-c 4,151/8,000`)! Left: Cand #4 merge + register C test in `run_sanitizers.py`, cross-OS (`#840`), quiet 64-core machine (`w01_multicore_replay`), pre-existing `05b_channels_ops_close.inc:303,499` & `slime_record.c:676` follow-ups. | `VER/LED/EXT` |
| **X02** | `#243` | `ScrollView` a11y role + `1024 B` `SET_VALUE`/event buffer (`SLMD v2`) merged! Left: `std/ui.slime` scalar cursor, macOS `offscreen` SDL3, Linux X11/Wayland + Win + LSan exec, physical keyboards/CJK IME/screen readers + 1 ms stream. | `ENG/VER/LED/EXT` |
| **X03** | *(Cand #2 `#185`)* | `--debug` `fmt_u64_owned` fixed (`#198`), `ticket28_package` PE fixture fixed (`#248`), `stream_parser` lock synced (`f5646d35`)! Left: `< 5 MB` Mac app (`7.44 MB` Homebrew dylibs), cold-start first sample, Win `08_picker_files.inc` `HKCU` `StateId` & Win NSIS exec, Linux `.AppImage` & `0.1.1` `.deb`, ad-hoc `spctl`, physical desktops. | `ENG/VER/LED/EXT` |
| **X04** | *(Cand #2 `#193`)* | Left: Android SDK/Gradle/NDK/emulator, in-tree `slime run --device`, full iOS sim `.app` link, remaining Android JNI bindings, physical iPhone + Android + developer accounts. | `ENG/VER/LED/EXT` |
| **X10** | *(Cand #2 `#197`)* | All 4 code defects closed in Cand #2 (`93549375`). Left: physical Safari/Chrome/Firefox run of `web_host/index.html`, macOS/Win C fallback exec, minor `makeImports` key mismatch (`plugin_host.rs:656,691,819`) & non-`"memory"` export (`:838`). | `ENG/VER/LED` |
| **Y05** | `#245` | 20 real compiled profiler programs, GPU tie-break, `relay` verified merged! Left: quiet-host zero-code-change native `< 1%` overhead (with `T02`), PMU/GPU timestamps (`G10`), live container/cloud host, cross-OS, `A23–A26`. | `ENG/VER/LED` |
| **Y08** | *(Cand #2 `#192`)* | Left: Win native `child_run_piped` (`NotSupported`) & `argv[0]` override, Win/Mac/ARM64 exec, distinct-host notebook replay, full `check_contracts.py` clang check, `A23–A25`/`A01`/`A26`. | `ENG/VER/LED` |
| **Z01** | `#241` | **Wave 4 merged: ZERO `SLIME-26` `E01xx`, sound inference, sibling cycle breakers!** Left: record Wave 4 `SLIME-26`/`OPEN-100` M-clean & whole-pkg pass counts, close remaining gap to `>= 90%` (`E0211`/`E0208` traits), Mac ARM64 parity rerun. | `ENG/VER/LED` |

### 5B. `EXTERNAL/OTHER` Orders (16 Open — Post-Cand #3 Delta)

| Order | Cand #3 PR | Remaining Non-External Gaps / Verification | External Owner-Only Requirement |
| --- | --- | --- | --- |
| **C06** | `#236` | Registry SQLite tx + counts merged. Left: `Cargo.toml:35` `0.0.10` vs advisory `< 0.0.11`, inherited C01/D05, Mac R2, paired perf, cross-OS, `A01/A26`. | Private security contact (`SECURITY.md:12-15`) + `SLIME_RELEASE_SIGNING_KEY`. |
| **D05** | `#231` | **`Secret<T>` zero-on-drop, incremental dedup, `t14b`, `E0611` closed!** Left: Linux 1M `x25519`, dudect/Wycheproof, cross-OS, ledger refresh (`2dbbf8bf`, C06 closures). | Funded third-party crypto audit (`std/crypto/AUDIT.md`). |
| **E01** | — | `run_experiment.sh` Metal+WebGPU only, M01 `k19–k30`, quiet thermal rerun, `A32`, reviewer note. | Physical NVIDIA/AMD/Intel/Qualcomm/ARM GPUs. |
| **E08** | — | `harness.m` Metal-only, no resident GPU, 9/30 stencils, `A11` negative result, quiet rerun, `plan.json` wording. | 2nd physical host & discrete/non-Apple GPU. |
| **G01** | `#252,#253` | **`@gpu`/`@cpu_gpu` caps/IO/FFI/recursion enforced + 4 storage guards!** Left: `compile_to_mir` `@gpu`, full 55 `std` sweep, quiet perf, `A10–A14, A19`. | Non-Apple physical GPUs (Metal 4 already ran). |
| **G04** | `#233` | **Safari WebDriver, `slime_host.d.mts` parity, `web_compute` 4/4 merged!** Left: FF Nightly headless `null`, optional npm `webgpu`, `tsc`, Safari/FF WebGPU, `maps.wasm`, `A10–A15, A19`. | Real macOS Safari + iPhone Safari. |
| **G06** | *(Cand #2 `#194`)* | Honest D3D12 `PROBE` + PTX `12/14` merged. Left: Win D3D12 `DISPATCH`/buffer/HLSL, Vulkan `storage_textures` & 16-slot cap, `v007_ops.toml` `Gpu.*`, FF Playwright, `radix_*`, `dxc` SM 6.0, quiet perf, Safari UI. | Discrete Metal, hardware Vulkan, Win D3D12, CUDA `sm_80`. |
| **G11** | — | OS RT scheduling unwired, `clap-validator`, Win/ARM64, `l06_*` R2, stale README `44,062`. | Hardware-clocked DAC/ADC 1M-block run. |
| **R02** | — | Dup analysis blocked on originals, Linux corpus run, `README:264` vs `"garnet"`. | Original 1,167 + 16 cases; move `holdout/` out of Git. |
| **R12** | `#234` | **Headless clipboard/save parity + dead-PID orphan temp cleanup merged!** Left: `PickedFile` name accessor, Linux/Win exec, `tools/ci.sh`. | Physical Mac kbd + 2nd IME + OS pickers + power-loss test. |
| **R19** | — | **Watch live Cand #3 `QL 52918615247` + `CI 52918612778`!** Left: 9-run same-SHA raised bar, Win ASan/UBSan, `#[cfg(unix)]` test, missing `r19_cedar_fiber_recording_flush.test.mjs`, stale `3d0dca12` ledger. | Owner R18 ruling + hosted Mac same-SHA runs. |
| **S06** | — | W5 paired perf FAIL vs `rust_order`, `std/http.slime:2508` empty body, Shop serial accept, `live_postgres_*`, `A07/A08/A09/A19/A22`, stale README. | Physical switched-PDU DUT, 1,000 power cuts. |
| **V03** | `#239` | **`tables.rs` & `v03_simd_matrix.rs` split under 1,500L + README refreshed!** Left: `--strict-nan >=80%` miss (`znver5` `19/20`, M5 Max `13/20`), R2 M5 Max NEON, Win/ARM64, stale AVX-512 ledger note. | Physical **SVE** & **RVV** silicon (`znver5` AVX-512F ran). |
| **X07** | `#247` (+ Cand #4 **`#273`**) | **`fx` golden parity, Wasm/f32 zero-array `memset`, README refreshed; PR #273 R2 verified `x07_audio_hosts_e2e 2/2` (`#2186`)!** Left: `SCHED_OTHER` glitches, `slime_audio_synth` size, `clap-validator`, Mac/Win/ARM64, real WebGPU, wrong ledger commit `9ca44dc8`. | Physical DAC/ADC + real DAW @ 64 samples. |
| **Y01** | `#237` | **`examples.mjs` synced, `reference.md` (`56 std / 253 codes`), guide golden refreshed!** Left: Linux R2 rerun, quiet `check_ms`, fresh-agent walkthrough, remaining uncataloged `explain.rs` codes. | 20 first-time devs (`>=18/20` zero-hint, offline, `390px`). |
| **Y02** | *(Cand #2 `#201`)* | `onSubmit()` vs `navigate()` race fixed (`0f7a2ba9`); Mac 3/3 browsers PASS (`7,624 B` gz). Left: confirm `#201` regression in Cand #3 CI / Mac rerun. | Physical slow phone + iPhone Safari (`< 10 KB` island). |

---

## 6. Verbatim 19-Order Provisional Closure Audit (`@p05-closure-lead`, `#2178`)

Audited verbatim against `docs/v0.1.0/work/<ID>.md`, `OWNER-LIST.md`, and `docs/v0.1.0/evidence/orders/<ID>/README.md` on Cand #3 `f5646d35` (zero waiving/weakening): **`3 READY_AFTER_CAND3_CI`** (`P05, D06`, plus `C05` w/ Cand #4 `#271`), **`8 ENGINEERING_REMAINING`**, **`8 EXTERNAL_ONLY`** (pre-`#271` baseline was `2 / 9 / 8`).

| Order | `#2178` Class | Cand #3 SHAs & Exact Evidence / Remaining Gap |
| --- | --- | --- |
| **`P05`** | **`READY_AFTER_CAND3_CI`** | `26ace503`, `9ddb7ef8`, `e9b8ba82`, `977db59f`. Raised bar `45/50` substantive crates (`0` derive-only, `22/22` cdylib/staticlib, `0` fake stubs), `--features`, `ForeignWakeHook`, DWARF, Linux LSan; **`163833086280` nightly rustdoc JSON `73/73` GREEN on `f5646d35`**. Awaits Cand #3 cross-OS CI + Owner Decision `2026-12-30T18:24:19-06:00`. |
| **`D06`** | **`READY_AFTER_CAND3_CI`** | `8a1a7627`, `607c9d95`. `420` feature pairs (`413` built, `7` conflict-refused), `0 B` unused branch, cross-target typing error caught on host (`MAX_SOLVER_FEATURES=12` fails closed; syntax marked proposed). Awaits Cand #3 cross-OS CI (bare-metal hardware stays optional/`P09`). |
| **`C05`** | **`READY_AFTER_CAND3_CI`** *(w/ Cand #4 **`#271`**)* | `81601b26`, `874aabb6`, `#217`, `#242`, **Cand #4 PR #271 (`7cbed11a`)**. Drops last `20s` test timeouts and refreshes evidence for **`20/20` strict `<= 10s`** on Z3 `4.8.12`. Awaits Cand #3 CI + Cand #4 merge + Owner Decision `2026-12-30T18:24:19-06:00`. |
| **`T02`** | **`ENGINEERING_REMAINING`** | `c5cbf6dd`, `4beade3f`. Live C ring hits `56.47 MB` (`w5 c=1`) / `68.89–69.27 MB` (`shop`) vs `< 50 MB/10 min`; wire `CompactRingWriter` dict+delta into `runtime/slime-rt-record/`; game binary bench missing; `--record` opt-in; quiet 30-pair `>= 98%` unrun. |
| **`S07`** | **`ENGINEERING_REMAINING`** | `6776e052`, `f21d960c`, `dde13421`. `S07/README.md` stale vs `#213`/`#216`; real gaps: non-`@copy`/handle-bearing `par for` (`E0422`), `select_recv` untimed external cancel wake, Wasm32 task parking. |
| **`M02`** | **`ENGINEERING_REMAINING`** | `5961b048`, `7d062415`. Reverse ratios pass (`poly_deg6 3.00x`, `projectile_50 2.88x`), **but** proposed surface syntax `let (loss, slope) = grad(simulate)(launch_angle)` unwired. *(Active builder: `v0.1.0/fix/m02-grad-syntax` `#2180`.)* |
| **`P07`** | **`ENGINEERING_REMAINING`** | `c697de45`, `2a97116f`. Raised bar `"Ship a C compiler so no other tool is needed"` unmet (owner vendoring approval); R6 Kotlin rich fields & Go `Array/Str/Slice` live JVM `-Xcheck:jni` + `GODEBUG=cgocheck=2` skipped on E2B. |
| **`B05`** | **`ENGINEERING_REMAINING`** | `3d95e7e8`. Raised Bar compiler items (ICF, cold-path split, shared panic/layout/drop helpers, on-demand feature load, PR size-change-by-cause CI comment) unimplemented; verify `hello <= 14,504 / 181 B` & every app `< 0.0.10`. |
| **`V04`** | **`ENGINEERING_REMAINING`** | `0952e010`, `c39dd18c`. Slime-only PGO `<= 2%` (`shop -0.20%`, `order_service +0.71%`), **but** `>= 10%` wall speedup missed (SQLite `fsync`), C-PGO adds `+2.47%/+2.84%`, `pgo_order_path` skips `__slime_cgu_*` symbols. *(Active builder: `v0.1.0/fix/v04-cgu-order-and-cpgo` `#2179`.)* |
| **`Y05`** | **`ENGINEERING_REMAINING`** | `d45ce9fc` (`20/20` compiled + `relay` Chrome). Live native `< 1%` recording overhead unmet (depends on `T02`; `topology.mjs` `+18.20%/+10.08%`); live container/cloud host & GPU/PMU counters (`G10`) open. |
| **`D05`** | **`ENGINEERING_REMAINING` + `EXTERNAL_ONLY`** | `cd62705a`, `3061b2aa`. **External:** outside crypto audit (`std/crypto/AUDIT.md`). **Remaining R2:** `yield_gen.rs` `split_generator_cfg` drops `secret_locals`, `EnumShorthand` `.Some/.Ok/.Err`, `panic_with_cleanup`/worker/unnamed temps, heap `Secret<String\|Vec>` & pre-overwrite zeroing. *(Active builder: `v0.1.0/fix/d05-secret-r3` `#2179`.)* |
| **`X02`** | **`EXTERNAL_ONLY`** | `4a79a686`, `caa3d2ef`. Physical keyboards, Japanese/Chinese IME, screen readers on Mac/Win/Linux (minor: `ScrollView -> ROLE_LIST`, cross-OS + LSan CI). |
| **`X07`** | **`EXTERNAL_ONLY`** | `81014bc7`. Physical audio interface & real DAW host (follow-up: rerun `x07_audio_hosts_e2e` for `inR`, `clap-validator` absent). |
| **`Y01`** | **`EXTERNAL_ONLY`** | `e21f1bc2` + R3 (`253` cataloged codes, `sync_onboarding_examples.mjs`). `>= 20` first-time developers (`user-study-protocol.md` ready). |
| **`Y02`** | **`EXTERNAL_ONLY`** | `a3ca842c`, `0f7a2ba9`. Slow phone + iPhone Safari (note Mac/WebKit/Firefox rerun after final `aria-busy`/`navSeq` edit). |
| **`R12`** | **`EXTERNAL_ONLY`** | `4ed81b95`, `9be68db5`. Mac physical keyboard + 2nd input language (minor: `PickedFile` basename, physical picker, Linux/Win runtime). |
| **`G04`** | **`EXTERNAL_ONLY`** | `9f261b4d`, `9f96cf48`. Physical Mac/iPhone Safari (`--safari` WebDriver harness ready; `tsc` & optional npm `webgpu` absent). |
| **`V03`** | **`EXTERNAL_ONLY`** | `c1cb8065`. `znver5` AVX-512F + M5 Max NEON passed (`20/20` bit-exact; default `20/20 >= 80%`). Only physical **SVE + RISC-V vector silicon** remain external (`--strict-nan k08 69.6%` disclosed). |
| **`G01`** | **`EXTERNAL_ONLY`** | `234ca482`, `8bded564`. Apple M5 Max Metal 4 passed; non-Apple **NVIDIA/AMD/Intel GPUs** remain external (`slime_mir::check_gpu` inspects CPU `mir.functions` only). |

---

## 7. Candidate #4 Queue (**`17/17` APPROVED, `0` IN REVIEW, `0` CONFLICTS!**)

Pre-flight `16/16` (`521198e0a34b`, `#2224`) + **PR #270 (`W01`)** all clean — **hold merges during Cand #3 freeze:**

| PR | Head SHA | Summary |
| --- | --- | --- |
| **PR #259** | `7d44e8c7` | BSD `ar` deterministic `mtime`/`uid`/`gid=0` (**`R18 52919381648` `SUCCESS`: `frozen [] + paired []`!**) |
| **PR #260 R2** | `b74c3078` | Align `extern_fn` declares, Win64 `Vec2`/`sret`/`&[T]`, `app_adapter` `uwtable` |
| **PR #261 R2** | `eec373ef` | Wire all 42 unlisted C runtime tests into `run_sanitizers.py` (**`R18 52921707796` `SUCCESS`: `frozen [] + paired []`!**) |
| **PR #262 R2** | `74f77ac1` | Parallelize macOS tests & shard `macOS Intel` across 2 runners (PR-G) |
| **PR #263** | `58077716` | `test(p08)` WinMSVC exe names/sha256 + ambient leak context |
| **PR #264** | `8068bbe9` | `Call dst` effects, isolate `#0`, preserve adapted mut-borrow calls (`#2171`) |
| **PR #265** | `f646d649` | Recognize `combase.dll` as inbox Windows system DLL (`#2172`, fixes Cand #3 `Desktop pkg`!) |
| **PR #266** | `9c155c72` | `C03` depth-guard effects, `B03` notes mod inlining, `D03` x86-64 parity (`#2173`) |
| **PR #267** | `00454d3a` | PR-F: macOS test portability, native-reuse trap-line contract, `SLIME_TOOLCHAIN_ID` |
| **PR #268 R2** | `e3097115` | `S04` PR-2: freestanding wasm32 cooperative heap-frame coroutines |
| **PR #269** | `f2389ff6` | Gate Unix-only imports & `pid_alive` in `y08_scripting_e2e` |
| **PR #270** | `f4732a25` | `W01`: native `SLMMCRR1` per-core sync logging (`FULL_RUNTIME_RATCHET_LINES 46,181 -> 46,399`, `slime-rt-c 4,151/8,000`; `#2225`) |
| **PR #271** | `7cbed11a` | `C05`: drop last `20s` test timeouts -> **`20/20 <= 10s` strict!** |
| **PR #272 R2** | `afda8525` | `D05` R3: generator `secret_locals`, `EnumShorthand`, reassign & temp-arg zeroing |
| **PR #273 R2** | `11ae3ef9` | `P08`/`B05`/`X07` evidence (`hello 4,600 B / 93 B`, `b05_size_attribution 6/6`, `x07_audio_hosts_e2e 2/2`, `bin/slime` alone `12.09 MB` gz9!) |
| **PR #274 R2** | `139fca1e` | `M02`: wire `grad(f)(args...)` surface syntax onto reverse-mode autodiff |
| **PR #275** | `a4e9cde4` | `V04`: map CGU-renamed symbols in `pgo.order` & use `-Os` for C-runtime PGO |

**Pre-existing bugs spotted (queued post-Cand #4):**
- `runtime/slime-rt-tasks/parts/slime_tasks/05b_channels_ops_close.inc:303,499`: `slime_chan_{recv,send}_wait_blocking` omit `fib->pool == chan->pool` check (cross-pool deadlock caught in `#2225`).
- `runtime/slime-rt-record/slime_record.c:676`: `slime_mcr_encode_raw` theoretical overflow guard (`total > SIZE_MAX - 16u` before subtraction, `#2225`).

### Immediate Follow-Up Actions
1. **Monitor Cand #3 `CI 52918612778` & `QL 52918615247` (`controls-0..7`!) to completion** — upon green + Cand #4 merge (`#271`), **`P05`**, **`D06`**, and **`C05`** become eligible for owner-authorized closure under `2026-12-30T18:24:19-06:00`!
2. **Integrate Cand #4 (`17/17` PRs `#259–#275`)** once freeze lifts (+ register W01 C test in `run_sanitizers.py` & bump `FULL_RUNTIME_RATCHET_LINES` `46,181 -> 46,399`).
3. **Close stale GitHub PR stubs** already merged by exact SHA in Cand #3 (`#213, #214, #216, #242, #243, #249, #251`).
4. **Refresh stale ledger notes** (only with verified Cand #3/#4 CI facts — zero premature closures!) across all 44 provisional orders.
5. **Resolve the 6 Owner Escalations (Section 4)** to unblock final closure rulings on `C01`, `R18`/`P08`, `M01`, `C06`, and compute policy.
