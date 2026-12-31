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
| Audit timestamp | `2026-12-31T06:51Z` (`2026-12-31T00:51-06:00`) |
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
| **Provisional Closed** (under `2026-12-30T18:24:19-06:00` Decision) | **0** | 0.0% | **0 `CLOSABLE_NOW`** pending Cand #3 CI & reconciliation (see Section 5 candidates closest to closing!) |
| **In Review / Active** | **0 / 0** | 0.0% | `9` unstarted unlocked (`6` together: `P09 P06 P10 Q07 X05 P03`); held behind stabilization-first pivot |
| **Remaining (unstarted / blocked downstream)** | **43** | 24.3% | `177 - 90 - 44 = 43` |
| **Total Roadmap Orders** | **177** | 100.0% | Verified against `docs/v0.1.0/plan.json` and `docs/v0.1.0/swarm.py status` |

---

## 2. Live Candidate #3 CI Runs (`f5646d35facf6738202c7e4f43ab40d6a540588f`)

**Do NOT cancel any of the 4 live Candidate #3 runs below:**

| Workflow | Run | Status (`06:49Z`) | Key Watches |
| --- | --- | --- | --- |
| **CI** (`ci.yml`) | [52918612778](https://github.com/robzilla1738/slime/actions/runs/52918612778) | `queued` | Watch all 4 OSes (`WinMSVC` `163 -> ?` after `#218/#246/#248/#251/#257`, `macOS ARM64` `11.40 MB` & `linux` `13.62 MB` kits, `Linux x86-64`, `macOS Intel`), `p05-rustdoc` (`73/73` target from `#225`!), `Desktop packaging` (valid PE fixture `#248`), `Cross-OS deterministic .wasm`. |
| **Linux performance comparison** (`r18-performance.yml`) | [52918612767](https://github.com/robzilla1738/slime/actions/runs/52918612767) | `queued` | Watch GHA `compiler_bytes` (E2B `36.98 MB`), `order_service.release_build_ms` (`#230` `-9.9%`), `order_service.check_ms` (`#240` skipped `PackageInterface::from_graph`), frozen + paired verdicts! |
| **Linux candidate qualification** (`qualify-linux.yml`) | [52918615247](https://github.com/robzilla1738/slime/actions/runs/52918615247) | `queued` | Dispatched with `-f candidate=f5646d35facf6738202c7e4f43ab40d6a540588f` — watch Step 14 -> **`controls-0..7`**. |
| **v0.1.0 plan** (`v010-plan.yml`) | [52918612679](https://github.com/robzilla1738/slime/actions/runs/52918612679) | `queued` | `Plan, no nerfs and claims`. |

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
| 3 | **`R18` offline kits `macos-arm64` `11.40 MB` & `linux` `13.62 MB` vs `10 MB`** | Cand #2 measured **`macos-arm64` `11.40 MB`** and **`linux` `13.62 MB`** vs the decimal **`10,000,000 B`** cap (recheck live Cand #3 `CI 52918612778` after `#230/#240`). | Either cut another `1.40–3.62 MB` gz (font/binary/payload) or explicitly approve a revised offline-kit budget (none assumed). |
| 4 | **`R18` `8684357a` baseline provenance** | Cand #2 `R18 52894363316` already hit **`frozen reference verdict: []` (17/17 PASS!)**; `8684357a` source-blob mismatch remains documented in `R18/README.md`. | Confirm whether to keep `8684357a` as hard cap (now beaten on frozen!) or re-baseline against current equivalent source blobs. |
| 5 | **`M01` `k19–k30` pure-`u32` GPU `< 1.3x` floor** | PR #199 R2 (`5d362dcb`) verified `0` diffs/`0` ULPs on M5 Max Metal 4 (`6B`+`4.29B`+`14.68M`), `-15.8%..-42.9%` on 7/12; `17/30` (`18/30` w/ `k13`) meet `< 1.3x`. | Authorize/supply 6-vendor GPU hardware runs for `ChipProofCertificate` native fast paths, or keep `k19–k30` honestly open as hardware-gated. |
| 6 | **`C06` `0.0.10 -> 0.1.0` version bump, signing key & security contact** | `Cargo.toml:35` stays `0.0.10` while `docs/security/advisories/index.json` marks `affected: "<0.0.11"` (`slime upgrade --check` exits 1); `SECURITY.md:12-15` is `OPEN`; `SLIME_RELEASE_SIGNING_KEY` absent (`.github/workflows/release.yml:147,182-201`). | Authorize `0.0.10 -> 0.1.0` release bump, designate private security contact + address, and provision `SLIME_RELEASE_SIGNING_KEY` + pinned pubkey. |

---

## 5. Complete 44-Provisional-Order Matrix (Post-Candidate #3 `f5646d35`)

All entries cite **Owner Decision `2026-12-30T18:24:19-06:00`**. All 44 ledger lines now require post-Cand #3 refresh (`LED`) once `CI 52918612778`, `R18 52918612767`, and `QL 52918615247` complete.

### 5A. `MISSED TARGET` Orders (28 Open)

| Order | Cand #3 PR(s) | Remaining Gaps / Verification Post-Cand #3 (`f5646d35`) | Bucket |
| --- | --- | --- | --- |
| **B05** | `#227` | `-lm` gated, `release_size`/sweep/goldens fixed. Left: compiler ICF/cold/shared/on-demand opts, PR cause-diff CI job, showcase HTML rebuild, stripped `.text`, first-run manifest, post-#227 `ci_perf.json`, cross-OS (`#840`). | `ENG/VER/LED/EXT` |
| **C01** | `#220,#224,#226,#235,#238` | **`-948L` pure C cut!** `FULL=46,181` (down from `46,609`), `CORE=4,151`, `inventory=800` (`0` legacy contract-only). Left: whole-runtime `< 8,000` (owner escalation #2), `slime_safe_core.slime` standalone, Cand #3 CI `runtime-contracts`, Win `c01_trusted_fence`. | `ENG/VER/LED/EXT` |
| **C05** | `#217,#242` | `map.erase_index`, `split_cents`, and home-distance ordering proved `<= 8–9s` on Z3 4.8.12! Left: `slime-verify` CLI `--contracts` wiring, symbolic/unrenderable `eval.rs` fallback, `ring_head_plus_count_overflow` `replay_confirmed=false`, Mac Z3 5.5.0 & cross-OS runs. | `ENG/VER/LED/EXT` |
| **D06** | `#223` | Transitive `enables`/conflicts, real `@!when` spans, stacked `@when` fixed. Left: active inline `when` `linked_bytes: null`, `MAX_SOLVER_FEATURES=12`, proposed syntax, Win/bare-metal/WASI native exec, `D06/README.md` R1 stats. | `ENG/VER/LED/EXT` |
| **D09** | `#256` | Pure-Slime PNG/DEFLATE/JPEG decode speedups & paired bench merged. Left: missing codecs (AV1/VP8/ANMF/MP3/Opus waveform/video/OpenType), SVG `<style>/<text>`/gradients, unwired `gpu.slime` 8 kernels, `<= 1.2x` target check, `1B` fuzz, PNGSuite/Opus/FLAC, Win/Mac runs. | `ENG/VER/LED/EXT` |
| **G07** | *(Cand #2 `#188`)* | Left: "ordinary function calls build a graph", full Slime-emitted multi-stage `g07_native_bench` (`fused/hand_plain >1.10x`), write-never `0` transfer metrics, 256B alignment mismatch, `synthesize_fused_mir` skips, physical GPU/multi-GPU. | `ENG/VER/LED/EXT` |
| **L12** | *(Cand #2 `#202`)* | Left: `slime fix --edition 0.5` auto-bump `slime.toml`, `{{`+`\` strings, inline `mod`/`@when` `pub fn`, standalone `tests/*.slime`, 77-manifest runtime sweep, `lexer.rs:622-625` `\u{7b}`, `docs/spec/reference/08..11.md` promotion (unblocked by `#186`!), Cand #3 Mac/Win CI. | `ENG/VER/LED` |
| **M01** | *(Cand #2 `#186,#199`)* | Left: `k19–k30` pure-`u32` GPU floor (`17/30` / `18/30` `< 1.3x`, owner escalation #5), M5 Max R2 re-check of `5d362dcb`, runtime `GPUM` probe, `MinMax`/`Rounding`, `2^32` 14-transcendental sweeps, 5 non-Apple GPU families. | `ENG/VER/LED/EXT` |
| **M02** | `#219` | Terminator shadow scan, `p40`/`p41` VM exec, scalar frame budget fixed (and `E0319` fixed in `#196`!). Left: `grad()` surface syntax, multi-loop `MemoryBudget::Bytes`, `projectile_50` ratio, `M02/README.md:89` `D06` misattribution, Cand #3 CI. | `ENG/VER/LED` |
| **P05** | `#225` | **`p05-rustdoc` PASSED `58/58` on Cand #2 + `+4` tests wired in `#225`!** Left: confirm Cand #3 `p05-rustdoc` green, `quote` offline dev-dep `trybuild`, quiet `ci_perf_guard.py`, Win/ARM64/macOS `reqwest` `system-configuration`, scorecards `A01–A03/A15/A16/A19/A21/A24–A26/A42`. *(Closest `MISSED TARGET` candidate to owner-reviewed closure once Cand #3 CI greens!)* | `VER/LED/EXT` |
| **P07** | `#228` | `bind --cpp` CLI, Kotlin rich struct fields, Go `Array/Str/Slice` returns & composites merged! Left: `tinyxml2` zero-copy `string_view`/`vector`, thread affinity default, Mac Seatbelt + R5b, vendored C compiler approval, Win x64, Linux `swiftc`, scorecards. | `ENG/VER/LED/EXT` |
| **P08** | `#222` | `--link`, `canonical_datalayout` delegation, trimmed reuse key, compiler content digest merged! Left: bundled cross-sysroots (`P08_MISSING_TOOLCHAIN`), `slime.graph.json` multi-node execution, metadata-only profiler, `package_toolchain.sh --verify`, real target machines + Mac/Win signing IDs. | `ENG/VER/LED/EXT` |
| **R18** | `#230,#240` | **Cand #2 already beat frozen (17/17)!** `#230` (`-9.9%` `order_service` release) & `#240` (skip `PackageInterface::from_graph` in `check`) target the last 2 paired misses. Watch Cand #3 `R18 52918612767` + `macos-arm64` (`11.40 MB`) & `linux` (`13.62 MB`) offline kits (vs `10 MB`, owner #3) + `8684357a` provenance (owner #4). | `VER/LED/EXT` |
| **S04** | `#232` | Wasm VM task parking/seeded parity, 1M Rust parked test, README fixes merged! Left: compiler growable heap-frame lowering (`slime-lower`/LLVM/Cranelift), post-C03/C04 1M/`parked_readers`/perf, 100k live sockets multi-host, Win MSVC, scorecards. | `ENG/VER/LED/EXT` |
| **S05** | `#229` | `TlsStream.poll_ready`, `TcpStream.peer_addr`, phased DNS connect + 3 conformance rows merged! Left: HTTP/3 & QUIC, bulk slice I/O (`/plaintext 0.88x`, `/json 0.87x`), C05 parser proofs, W05 fault matrix, `live_https_sites`, cross-OS/Wasm. | `ENG/VER/LED` |
| **S07** | `#213,#216` | `tasks(deadline:)`, `race`, owned `Chan`, and contextual `select { ... }` all 4 backends merged! Left: handle-bearing `par for`, Wasm32 task parking, native C `par_for` pool, formal C `>= 3.60x`, Mac/Win/ARM64 runs, scorecards. | `ENG/VER/LED` |
| **T02** | `#221,#249` | `HEAP_MARK`/`FREE_GEN`, zero-copy slab swap, `REC_TAG_BATCH=1` compact ring frames, packed TLS hot path merged! Left: re-measure `w5`/`shop` `< 50 MB/10 min` & quiet 30-pair `>= 98%`/`>= 88%`, default-on `--record`, standalone game binary, cross-OS. | `ENG/VER/LED` |
| **T07** | `#214` | `apps/notes` `-O3` **`90.35%`**, `t07_100` dev **`100/100`**, rel **`88.26%`**! Left: final `1.74pp` on `t07_100` rel (LLVM 23 `#dbg_value`), `apps/slime_editor` DAP, `Q08` 50 ms, Mac `.dSYM`/Win/ARM64 runs. | `ENG/VER/LED` |
| **V02** | *(Cand #2 `#205`)* | Left: re-measure Mac M5 Max v4 60-kernel suite (`behind_ovf>2%=9` pre-#205), `bounds_hoist` `TrapOrder`, `private_layout`, `retain_filter` `nsw/nuw`, `R18 52918612767`. | `ENG/VER/LED` |
| **V04** | `#254` | `SLMRUN02` `target_triple`, `SLMRUN01` extraction, worker/C-runtime PGO, CGU parity merged! Left: verify `>= 10%` speedup + `<= 2%` A16 size delta on both services, `shop_workload` replays, `A07`/`A33`, Mac/Win/ARM64 runs. | `ENG/VER/LED` |
| **W01** | *(Cand #1 `#153`)* | Unchanged by Cand #3. Left: wire `SLMMCR01` into `rt-tasks`/`rt-record` (C03/C01-C long merged), cross-OS (`#840`), quiet 64-core machine (`w01_multicore_replay`). | `ENG/VER/LED/EXT` |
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
| **X07** | `#247` | **`fx` golden parity, Wasm/f32 zero-array `memset`, README refreshed!** Left: `SCHED_OTHER` glitches, `slime_audio_synth` size, `clap-validator`, Mac/Win/ARM64, real WebGPU, wrong ledger commit `9ca44dc8`. | Physical DAC/ADC + real DAW @ 64 samples. |
| **Y01** | `#237` | **`examples.mjs` synced, `reference.md` (`56 std / 253 codes`), guide golden refreshed!** Left: Linux R2 rerun, quiet `check_ms`, fresh-agent walkthrough, remaining uncataloged `explain.rs` codes. | 20 first-time devs (`>=18/20` zero-hint, offline, `390px`). |
| **Y02** | *(Cand #2 `#201`)* | `onSubmit()` vs `navigate()` race fixed (`0f7a2ba9`); Mac 3/3 browsers PASS (`7,624 B` gz). Left: confirm `#201` regression in Cand #3 CI / Mac rerun. | Physical slow phone + iPhone Safari (`< 10 KB` island). |

---

## 6. Post-Cand #3 Active Candidate #4 Tracks & Immediate Actions
1. **Monitor Cand #3 CI to completion (`52918612778`, `52918612767`, `52918615247`, `52918612679`)** — verify `R18` paired misses (`order_service.check_ms`, `order_service.release_build_ms`), `p05-rustdoc` (`73/73` target), `WinMSVC` drop (`163 -> ?`), `macOS ARM64` (`11.40 MB`) & `linux` (`13.62 MB`) offline kits, `Desktop packaging`, and `QL` **`controls-0..7`**.
2. **Active Candidate #4 branches off `f5646d35` (`#2128`):**
   - `p08-close-builder`: `v0.1.0/fix/bsd-ar-deterministic` (`MacIntel` BSD `ar` non-zero `uid=501`/`gid=20` in `bench/v06/selection/native-publication.py:42`).
   - `c01-closure-lead`: `v0.1.0/fix/sanitizer-manifest-40` (audit & wire 40 unlisted runtime test files in `runtime/contracts/run_sanitizers.py`; keep ratchet `46,181`).
   - `win64-abi-fixer`: `v0.1.0/fix/abi-pr3-extern-decl-and-win64` (`ops/module.rs:276-281` `extern_fns`, Win64 `vec2_t`/`ret_vec3`/`&[T]`, `uwtable(sync)` on 7 `emit_app_adapter` defs).
   - `t07-s04-s05-lead`: `S04` PR-2 (growable heap-frame lowering slice for freestanding Wasm32 removing `E0426`).
   - `ci-platform-team`: `MacIntel` `180m` timeout (`cargo-nextest` / sharding) + `7` `MacIntel`-only & `8` `MacARM64` failures.
3. **Close stale GitHub PR stubs** already merged by exact SHA in Cand #3 (`#213, #214, #216, #242, #243, #249, #251`) after confirming merge provenance.
4. **Refresh stale ledger notes** (only with verified Cand #3 CI facts — zero premature closures!) across all 44 provisional orders, prioritizing **`P05`, `C01`, `C05`, `R18`, `S05`, `S07`, `T07`, `X10`, `Y02`, `Z01`, `D05`, `G04`, `G01`, `R12`, `V03`, `X07`, `Y01`**.
5. **Resolve the 6 Owner Escalations (Section 4)** to unblock final closure rulings on `C01`, `R18`, `M01`, `C06`, and compute policy.
