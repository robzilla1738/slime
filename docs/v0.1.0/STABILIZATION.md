# Slime v0.1.0 Stabilization Dashboard — Candidate 8 verification

> **Hard merge freeze active on `v0.1.0/integration` at Candidate #6 `6788a5b27a52cc5809d277e7c8baacfcb5461771`.**
> Candidate #6 fast-forwarded `ed61c669 -> 6788a5b2` with **10 `--no-ff` merges (`#303–#312`) — zero conflicts, zero glue needed, zero C lines changed** (**`126` total stabilization PRs** across Cand #2 `26` + Cand #3 `46` + Cand #4 `27` + Cand #5 `17` + Cand #6 `10`!). Do **not** merge to `v0.1.0/integration`, push to `v0.1.0/integration`, or cancel any Candidate #6 run until the coordinator lifts the freeze.
>
> **Owner Decision (`2026-12-30T18:24:19-06:00`):** Closing previously missed or provisionally accepted targets is authorized **ONLY** once their **ORIGINAL requirements** are demonstrably met, independently verified, and supported by reproducible evidence. Zero waiving, weakening, redefining, or lowering of any target is permitted.

**Snapshot metadata**

| Field | Value |
| --- | --- |
| Frozen candidate SHA (`origin/v0.1.0/integration`) | `6788a5b27a52cc5809d277e7c8baacfcb5461771` (**Candidate #6**: 10 PRs `#303–#312`, 0 glue, atop Cand #5 `ed61c669`) |
| Ledger tip (`origin/v0.1.0/ledger`) | `25ee7605f7ac` (unchanged pending a green revision and evidence review) |
| Dashboard branch | `v0.1.0/stabilization-dashboard` (draft [PR #190](https://github.com/robzilla1738/slime/pull/190); worktree `slime-v100-stab-dash`; **not merged during freeze**) |
| Audit timestamp | `2026-12-31T15:07Z` (`2026-12-31T09:07-06:00`) |
| Candidate #6 verified invariants | `CORE=4,151 / 8,000`, `FULL=46,397 / 46,397`, `703` bound exports (`gen_slime_binding` fresh), `unlisted_tests: []`, `REVIEWED_WORKFLOW=4d5aaefb53e0f5487010955ba8d97449ee578b3ac0e97286514c70dc0235e919`, `PROFRAW_LEAKS=0`, workspace `clippy --all-targets -- -D warnings` **0w/0e**, `spec_facts.py --check` **OK**, `amalgamate` **10 fresh**, `gen_trusted_wrappers` fresh, `check-snapshots` **PASS**, `conformance --validate-only` **0 error(s)**, `test_verdicts` **8/8**, `docs_codeblocks` **99/99**, `validate_editor` **PASS**, `node --test` **44/44**, `test_audit` **8/8**, `h09_split_guard` **3/3**, `h10_split_layout` **1/1**, **`p05_*` `91/91` (18 suites, `RUSTUP_AUTO_INSTALL=0`)** |
| Safety / compute policy | Zero `boat.dev` calls (ban active), zero ungranted Mac Cargo builds, zero edits to `tools/ci_perf_baseline.json`, zero `SLIME_PERF_OVERRIDE`, zero `strip = "symbols"` / sidecars |

---

## 1. Honest Progress Counts (Provisional ≠ Finished)

All 44 provisional orders remain open pending evidence against their original requirements, independent review and green checks on the combined revision.

| Category | Count | Share of 177 | Notes |
| --- | ---: | ---: | --- |
| **Fully Accepted** (no open checks / no missed target) | **90** | 50.8% | Accepted strictly per `swarm.py status` |
| **Provisional Open — `MISSED TARGET`** | **28** | 15.8% | `B05, C01, C05, D06, D09, G07, L12, M01, M02, P05, P07, P08, R18, S04, S05, S07, T02, T07, V02, V04, W01, X02, X03, X04, X10, Y05, Y08, Z01` |
| **Provisional Open — `EXTERNAL/OTHER`** | **16** | 9.0% | `C06, D05, E01, E08, G01, G04, G06, G11, R02, R12, R19, S06, V03, X07, Y01, Y02` |
| **Provisional Closed** (under `2026-12-30T18:24:19-06:00` Decision) | **0** | 0.0% | **`3 READY_AFTER_CAND6_CI` (`P05`, `D06`, `C05`)** — awaiting Cand #6 cross-OS CI + owner closure authorization! |
| **In Review / Active** | **0 / 0** | 0.0% | `9` unstarted unlocked (`6` together: `P09 P06 P10 Q07 X05 P03`); held behind stabilization-first pivot |
| **Remaining (unstarted / blocked downstream)** | **43** | 24.3% | `177 - 90 - 44 = 43` |
| **Total Roadmap Orders** | **177** | 100.0% | Verified against `docs/v0.1.0/plan.json` and `docs/v0.1.0/swarm.py status` |

---

## 2. Candidate 6 results and verification branches

Integration remains frozen at `6788a5b2`. [Candidate 7](https://github.com/robzilla1738/slime/tree/v0.1.0/candidate/7-check) at [505e61a0](https://github.com/robzilla1738/slime/commit/505e61a07aa4ad8b0563323b126a8a2ae8771973) combines 37 proposed changes for testing. No provisional orders have closed.

| Candidate 6 run | Final result |
| --- | --- |
| [Full CI](https://github.com/robzilla1738/slime/actions/runs/52966968345) | Failed. Linux timed out after workspace failures. Windows, Apple Silicon and Intel Mac workspace tests failed. The Linux kit measured 14,136,708 bytes and the Apple Silicon kit measured 11,789,446 bytes. Both exceeded 10,000,000 bytes. |
| [Linux performance](https://github.com/robzilla1738/slime/actions/runs/52966968203) | Failed the frozen comparison. The paired comparison passed. Both must pass. |
| [Linux qualification](https://github.com/robzilla1738/slime/actions/runs/52966967053) | Primary job passed. Control shard 6 received a different processor and qualification failed. [PR #332](https://github.com/robzilla1738/slime/pull/332) retries allocation before sampling and keeps the full measurement requirements. |
| [Plan verification](https://github.com/robzilla1738/slime/actions/runs/52966968233) | Passed. All 177 orders, 45 gates and 28 inherited tickets remain in the plan. |

### Verification checkpoints

- At `2884ef5e`, strict workspace Clippy passed. A focused rerun passed 76 tests in 19 binaries, including checks for archive recovery, Win64 slice layout, duplicate wakeups and replicated state.
- At `931cf8e0`, 52 CI self-tests passed but the runtime exceeded its ceiling by 42 lines. At `505e61a0`, strict workspace Clippy, the plan check, spec facts and full runtime contracts passed locally. The runtime now measures **4,151 core and 46,387 total lines** against ceilings of 8,000 and 46,397. All 705 functions, 11 services and 10 generated amalgamations passed.
- [Candidate 7 CI](https://github.com/robzilla1738/slime/actions/runs/52983421106) is running. Cross-target compilation, desktop packaging, clean Windows installation and removal, rustdoc and Windows Clippy passed. Linux failed the kit and conformance steps.
- [Candidate 8](https://github.com/robzilla1738/slime/tree/v0.1.0/candidate/8-combined) at [8cecbca3](https://github.com/robzilla1738/slime/commit/8cecbca38288065645d00e22ec1e40e3cb26321c) combines 51 proposed changes. [Linux performance](https://github.com/robzilla1738/slime/actions/runs/52987505981) is running on this revision. Integration and ledger remain unchanged.
- Contract validation, the plan and generated spec facts passed at this revision. The runtime measures 4,151 core and **46,386 total C lines**. Five Metal tests passed on physical Apple Silicon. The hosted virtual GPU lacks required features, so the hosted hardware check remains open.
- [Conformance](https://github.com/robzilla1738/slime/pull/366) now requires eight previously refused array and slice sorting cells to execute successfully. All 30 conformance unit tests and 20 focused cells passed locally. The full 4,360 cells still need a fresh run.
- [S07](https://github.com/robzilla1738/slime/pull/368) replaces #315 without increasing the C ceiling. Linux x86-64 under emulation passed 22 sanitizer checks during development. The final atomic PID change passed the fork and nested reduction controls under ASan and UBSan. macOS LeakSanitizer still hangs in a standalone fork control. No alarm was extended.
- [S04](https://github.com/robzilla1738/slime/pull/345) supersedes #314. [V04](https://github.com/robzilla1738/slime/pull/353) supersedes #316. The full 100,000-edit replay has passed 53,260 edits so far.
- [Offline SDK](https://github.com/robzilla1738/slime/actions/runs/52984972704) at `c8148e5e` produced a 10,975,876-byte Linux archive. Apple Silicon produced 8,946,748 bytes locally. The Linux kit still needs to shrink by at least 975,877 bytes. #363 is outside Candidate 8.
- [M02](https://github.com/robzilla1738/slime/pull/370) fixes uncounted tape allocations found in #317. The 3× reverse-mode cost requirement still fails independent cases. Both changes remain outside Candidate 8.
- [Build tracking](https://github.com/robzilla1738/slime/pull/369) was returned after a new dependency build script produced a stale incremental compiler digest. The independent reproducer is at `980ab276`.

- Promotion requires green checks on the combined revision, performance and size evidence, and individual independent acceptance. Keep the 10,000,000-byte kit limit and the existing runtime ceiling.

### Reproduce the local checks

Start at the revision named above with LLVM 23 first on PATH and the locked dependencies available.

```sh
git diff --check 6788a5b2 HEAD
python3 -B docs/v0.1.0/swarm.py verify --against 6788a5b2
python3 -B tools/spec_facts.py --check
node --test --test-reporter=tap tools/tests/*.test.mjs
cargo clippy --locked --offline --keep-going --workspace --all-targets -- -D warnings
cargo test --locked --offline --no-fail-fast \
  -p slime-cli --test c7_review_archive_member --test c7_review_clap_init --test c7_audit_format_braces --test c7_coff_repro --test c7_vendor_cache_review --test c7_wasm_reuse_paths \
  -p slime-tasks --test c7_review_parked_bursts --test s04_scale_and_fairness \
  -p slime-llvm --test c7_win_slice_review --test win64_slice_roundtrip --test codegen_opt --test differential \
  -p slime-db --test c7_review_stack --test diagnostic_scopes \
  -p slime-check --test expression_stack \
  -p slime-lower --test c7_lock_cb_siblings \
  -p slime-replay --test c7_review_store_retention --test c7_snapshot_oracle --test w05_world_sim -- --test-threads=1
python3 -B runtime/contracts/check_contracts.py
cargo test --locked --offline -p slime-gpu --test g06_metal_execution -- --test-threads=1
cargo test --locked --offline -p slime-cli --test ticket21_http twenty_line_http_server_holds_1000_open_conns_with_slow_client_isolation -- --exact --nocapture
python3 -B -m unittest discover -s conformance -p 'test_*.py'
cargo build --locked --offline -p slime-cli --bin slime
python3 -B conformance/verify.py --slime target/debug/slime --report-gates --jobs 2 --row sort_by_key --row builtin.Secret.
```

On Linux x86-64 with Clang 23, run the task runtime checks from the same verification branch.

```sh
python3 -B runtime/contracts/run_sanitizers.py --test slime-rt-tasks/test_slime_tasks --test slime-rt-tasks/tests/s07_worker_lifetime --test slime-rt-tasks/tests/s07_reduce_bench --sanitizers address,undefined
clang -std=c11 -Wall -Wextra -Werror -pedantic -O1 -g -fsanitize=address,undefined -fno-sanitize-recover=all -pthread runtime/slime-rt-tasks/tests/c8_nested_reduce.c runtime/slime-rt-tasks/slime_tasks.c -lm -o target/c8_nested
timeout 25 target/c8_nested
```


### Candidate #5 Final Scorecard (`ed61c669`, Superseded by Cand #6)
- **`Linux` (`163950853860`):** **FIRST-EVER `conformance` `100% SUCCESS` on `v0.1.0/integration` (`4,360` cells + `30/30` Python checks, `#2398`)** AND Step 16 dropped **`74 -> 62 -> 42 -> 28` FAILED (`#2426`; `7` already fixed in Cand #6: `#305` `no_owned_crate_file_exceeds_1500_lines` + `#310` `6` `aggregate_drop` -> heading toward `~21`!)**. Step 12 offline kit failed (`> 10 MB`, owner #3); cancelled post-Step 16 on Cand #6 supersede.
- **`Desktop packaging` (`163950854001`):** **`SUCCESS`** · **`Windows clean-machine` (`163958598258`):** **`SUCCESS`** · **`P05 nightly rustdoc JSON` (`163950853890`):** **`SUCCESS`** · **`Cross-compile` (`163950853944`):** **`SUCCESS`** · **`4/4 CI self-check`s (`linux`, `windows`, `macos-intel`, `macos-arm64`):** **`SUCCESS`** · **`v0.1.0 plan` [52954168381](https://github.com/robzilla1738/slime/actions/runs/52954168381):** **`SUCCESS`**.
- **`WinMSVC` (`163950853456`):** **`186 -> 152 -> 104` (`4,069 passed`, `49 FIXED`, `1` env-only `NEW`, `97.5%` pass rate; `clippy` + `slime-wasm` + `COFF` GREEN; `#2399`)** — `31+` of the `104` (`#306 R2`, `#307–#310`) land in Cand #6!
- **`R18` [52954168395](https://github.com/robzilla1738/slime/actions/runs/52954168395) (`163950852367`):** **`paired []` (0 misses)**, `compiler_bytes = 38,327,152 B (-5.88%)`, `dispatch.check_ms = 15.16 (< 15.34)`, `order_service -3.4% chk / -6.2% rel / 120,704 B cache / 335,280 B`; missed only `frozen shop.check_ms 21.01 -> 24.815 (+18.1%)` on a **`1.22x` slow runner** (`audit shop.check_ms 41.41` vs `33.775` on Cand #4 green `52939973523`).
- **`QL` [52954166438](https://github.com/robzilla1738/slime/actions/runs/52954166438) (`163950853159`, `AMD EPYC 7763`):** **`shop c=16 PASS`** (`PR #292`: `thr [0.9090, 0.9410]`, `p99 [1.0532, 1.0986]`), `c=1` `p99 [1.0520, 1.0927]` / `thr [0.8975, 0.9457]` (`-0.0025` shy), `c=4`/`c=32` close; `w5` `c=1` `1.0681` / `c=4` `1.0914` / `c=32` `1.0299` PASS (`c=16` `1.1212` jitter); **`record_growth passed: true`**; `tls-interop 6/6`; `validate_editor PASS`. Step 14 hit only `snapshot_capacity.c:27` missing `NULL` (fixed in Cand #6 `#311`); `L2867` also logged `Qualification failed in services`.
- **`MI-parent` (`163950853813`):** `perf gate`, `order_policy.wasm` (`734 B`), `slime-wasm`, `docs`, plain `host-check` **14/14** GREEN; 2 failures: `host-check --reuse-link` `'bypass'` (fixed in Cand #6 `#312`) and `apps/dispatch/desktop/build.sh:21` `exit 134` headless Intel Metal VM. `MI-s2` (`163950853995`, `48m`): `2,156 passed, 25 failed` (`14 FIXED`, incl. all `7` `p05 adv_*`). `MI-s1` & `MacARM64` cancelled on supersede; `macOS Intel (merged tests + build result)` finishing.

---

## 3. Candidate #6 Composition (10 Merged PRs `#303–#312` — 0 Conflicts, 0 Glue)

All `10/10` PRs merged `--no-ff` and show **`MERGED`** on GitHub (`0` open reviews, `0` C lines changed). *(Prior waves: Cand #2 `26` PRs, Cand #3 `46` PRs `#213–#258`, Cand #4 `27` PRs `#259–#285`, Cand #5 `17` PRs `#286–#302`.)*

| PR | Head SHA | Review | Track / Summary |
| --- | --- | --- | --- |
| **#303** | `6660bdcd` | `APPROVED` (`#2384`) | `R19`/`spec`: `python3 tools/spec_facts.py --write` (`00-overview.md` `1087->1090`, `cli-and-mcp.md`, `facts.json`: `3,984 works / 376 refused`) |
| **#304** | `8c8bdb5c` | `APPROVED` (`#2387`) | `G04`/`P07`: `ts_emit.rs:46` `/// <reference lib="esnext.disposable" />` in `.d.ts`/`.d.mts` only (fixes `TS2550`) |
| **#305** | `0a6b29b9` | `APPROVED` (`#2391`) | `H09`/`M02`: pure 6-way split of `crates/slime-mir/src/autodiff/reverse.rs` (`4,387L -> <= 1,123L`, `h09_split_guard 3/3`, `0` files `>1,500L` left!) |
| **#306 R2** | `ead228c6` | `APPROVED` (`#2394`) | **`P05`:** all **13** `p05_*` nightly probes check `rustup toolchain list` + `RUSTUP_AUTO_INSTALL=0` (`ci.yml:1774` still fails closed!) |
| **#307** | `35b9f50c` | `APPROVED` (`#2403`) | `D05`/`W01`/`Win`: `5` `WinMSVC` test-harness fixes (`d05_secret_closure` portable `memcmp` + `!cfg!(windows)` ASan, `w01_native_mcr` `-D_CRT_SECURE_NO_WARNINGS`, `llvm_p0_review_struct_array_blind`, `g11_review_host_abi_adversarial`) |
| **#308** | `8a4e6ce2` | `APPROVED` (`#2406`) | **`Win64`/`S05`/`Y02`:** `task_failure.rs:358-370` `worker_return_zero` respects `abi::return_abi`/`return_header` + `sroa_enum_rets` (**`8` `WinMSVC` E2E tests!**) |
| **#309** | `3d894cc3` | `APPROVED` (`#2409`) | `S07`/`Z01`/`Y01`/`Win`: `5` `.exe` suffix lookups (`SystemRoot` under `env_clear()`) + `3` `s07_*` `-D_CRT_SECURE_NO_WARNINGS` & `-I ../win32-compat` |
| **#310** | `a14c9b8a` | `APPROVED` (`#2412`) | **Cross-OS drop soundness:** `borrow/checks.rs:1262-1264` `Statement::Drop` `add_partial_move` (`6` `aggregate_drop` tests; `Branch(false)` `45->54`) + `5` `d03_full_parity` Win `.exe`/ASan guards |
| **#311** | `4b25abb7` | `APPROVED` (`#2416`) | `T02`/`QL`: `bench/v008/cases/snapshot_capacity.c:27` pass `NULL` (`record_scan_t *scan`) — unblocks `QL` Step 14! |
| **#312** | `66b8f76c` | `APPROVED` (`#2420`) | `MacIntel`/`CI`: `tools/native_link.py:42-45` accept `clang version` on `darwin` + `ld` (unblocks `host-check --reuse-link`!) |

*(Cand #6 E2B `cand6-verify` `i38a306f3731ykllipr0e`: `aggregate_drop 12/12`, `d03_full_parity 5/5`, `d05_secret_closure 7/7`, `w01_native_mcr 1/1`, `win64_abi_uwtable 9/9`, `m02_autodiff 9/9`, `m02_ad_alias_and_adj 1/1`, `s07_deadline_race 6/6`, `s07_select 7/7`, `z01_differential_parity 3/3`, `p05_* 91/91` across 18 suites, `h09_split_guard 3/3`, `h10_split_layout 1/1`, `check-snapshots PASS`.)*

---

## 4. Exact 7 Owner Escalations (Decisions Needed — Zero Waivers Assumed)

| # | Topic | Exact Evidence / Numbers | Decision Required |
| --- | --- | --- | --- |
| 1 | **`boat.dev` ban vs E2B conflict** | `#1347` hard `boat.dev` ban remains active; all Swarm runs use E2B `slime-linux-x64-v2` (`MAX_CONCURRENT=6`, auto-kill). | Clarify whether `boat.dev` stays banned permanently or may resume for extra Linux capacity. |
| 2 | **`C01` `< 8,000` whole-runtime C vs `4,151L` core** | Core `runtime/slime-rt-c/` = **`4,151L` (`< 8,000` PASS)**; full counted `runtime/` = **`46,397L`** exact (OS/3P drivers alone ~35k–40kL). | Rule whether `< 8,000` applies strictly to core `slime-rt-c/` or requires rewriting all OS/subsystem drivers in Slime/Rust. |
| 3 | **`R18` / `P08` offline kits vs `10 MB`** | `PR #273 R2` proved `<= 10 MB` impossible without dropping compiler code/features: stripped **`bin/slime` alone is `12.09 MB` gz9** (Cand #4 `MacARM64`: `11,724,148 B`, `Linux`: `14,062,219 B`; Cand #5 `Linux` Step 12 failed `> 10 MB` vs decimal `10,000,000 B`). | Explicitly approve a revised offline-kit budget (none assumed) or authorize major compiler-feature/binary split. |
| 4 | **`R18` `8684357a` baseline provenance** | Cand #4 **`R18 52939973523`** passed **`frozen []` (17/17) + `paired []`** (`shop.check_ms 20.495 < 21.01`); Cand #5 `52954168395` passed `paired []` + `compiler_bytes 38,327,152 B` (missed only `frozen shop.check_ms` on `1.22x` slow runner). `8684357a` source-blob mismatch remains documented. | Confirm whether to keep `8684357a` as hard cap (beaten on Cand #4!) or re-baseline against current equivalent source blobs. |
| 5 | **`M01` `k19–k30` pure-`u32` GPU `< 1.3x` floor** | PR #199 R2 (`5d362dcb`) verified `0` diffs/`0` ULPs on M5 Max Metal 4 (`6B`+`4.29B`+`14.68M`), `-15.8%..-42.9%` on 7/12; `17/30` (`18/30` w/ `k13`) meet `< 1.3x`. | Authorize/supply 6-vendor GPU hardware runs for `ChipProofCertificate` native fast paths, or keep `k19–k30` honestly open as hardware-gated. |
| 6 | **`C06` `0.0.10 -> 0.1.0` version bump, signing key & security contact** | `Cargo.toml:35` stays `0.0.10` while `docs/security/advisories/index.json` marks `affected: "<0.0.11"`; `SECURITY.md:12-15` is `OPEN`; `SLIME_RELEASE_SIGNING_KEY` absent. | Authorize `0.0.10 -> 0.1.0` release bump, designate private security contact + address, and provision `SLIME_RELEASE_SIGNING_KEY`. |
| 7 | **`QL` `Control shard 0/8..7/8` homogeneous Linux runner pool** (`#2380`) | `40` rounds (`RUNS=20 × 2 controls`) = **`19,200` arms** @ `2.78 s/arm` (`Step 12` = `26.00m`, `qualify` excl. controls `57.55m`/`69.72m`) = **`~961m` (`~16.0h`) seq (`2.67×` GH's `360m` cap; `~111m`/shard)**. Mixed Xeon `6975P-C`/EPYC `9V74` on `ubuntu-24.04` yields **`0.39%`** (`1/256`) match chance at 50/50 (`13.4%` at 80/20); `0` historical completed runs. | **Recommended:** Provision a **dedicated homogeneous Linux runner pool** (`qualify-linux.yml:28,203`) keeping `RUNS=20`, `PAIRS=30`, and strict `cpu_identity()`. *(Alternative only if GH-hosted is mandatory: explicitly authorize shrinking `RUNS`/`PAIRS`, altering statistical power — zero weakening assumed.)* |

---

## 5. Complete 44-Provisional-Order Matrix (Post-Candidate #6 `6788a5b2`)

All entries cite **Owner Decision `2026-12-30T18:24:19-06:00`**. Ledger (`25ee7605f7ac`) awaits post-Cand #6 refresh (`LED`) once `CI 52966968345`, `R18 52966968203`, and `QL 52966967053` complete.

### 5A. `MISSED TARGET` Orders (28 Open)

| Order | Key Cand #2–#6 PR(s) | Remaining Gaps / Verification Post-Cand #6 (`6788a5b2`) | Bucket |
| --- | --- | --- | --- |
| **B05** | `#168,#227,#273,#309` | `-lm` gated, `hello 4,600 B / 93 B`, `b05 6/6`, Win `.exe` (`#309` `b01`/`b02`). Left: ICF/cold/shared/on-demand opts, PR cause-diff CI job, showcase HTML rebuild, stripped `.text`, first-run manifest, post-#227 `ci_perf.json`, cross-OS. | `ENG/VER/LED/EXT` |
| **C01** | `#191,#207,#211,#212,#220–#238,#261,#295` | `-948L` pure C cut, 42/42 C tests wired (`unlisted_tests: []`), `CORE=4,151`, `FULL=46,397`, `703` exports. Left: whole-runtime `< 8,000` (owner #2), `slime_safe_core.slime` standalone, cross-OS `runtime-contracts`, Win `c01_trusted_fence`/`c01_review_audit_trusted_adversarial` (`pthread.h`). | `ENG/VER/LED/EXT` |
| **C05** | `#217,#242,#271` | **`READY_AFTER_CAND6_CI`** — `20/20 <= 10s` strict on Z3 `4.8.12`, last 20s timeouts dropped! Left: Cand #6 CI, optional `slime-verify` CLI `--contracts`, Mac Z3 5.5.0 & cross-OS. | `VER/LED/EXT` |
| **D06** | `#179,#186,#223` | **`READY_AFTER_CAND6_CI`** — `420` feature pairs (`413` built, `7` conflict-refused), transitive `enables`/conflicts, real `@!when` spans, stacked `@when`. Left: Cand #6 CI + owner closure decision. | `VER/LED` |
| **D09** | `#155,#256` | Pure-Slime PNG/DEFLATE/JPEG decode speedups & paired bench merged. Left: missing codecs (AV1/VP8/ANMF/MP3/Opus/video/OpenType), SVG `<style>/<text>`/gradients, unwired `gpu.slime` 8 kernels, `<= 1.2x`, `1B` fuzz, PNGSuite/Opus/FLAC, Win/Mac. | `ENG/VER/LED/EXT` |
| **G07** | `#188` | Left: "ordinary function calls build a graph", full Slime-emitted multi-stage `g07_native_bench`, write-never `0` transfer metrics, 256B alignment, `synthesize_fused_mir` skips, physical GPU/multi-GPU. | `ENG/VER/LED/EXT` |
| **L12** | `#202,#310` | Cross-OS `Statement::Drop` `add_partial_move` (`#310`: `aggregate_drop 12/12` + `d03_full_parity 5/5`!). Left: `slime fix --edition 0.5` auto-bump `slime.toml`, `{{`+`\` strings, inline `mod`/`@when` `pub fn`, standalone `tests/*.slime`, 77-manifest sweep, `lexer.rs:622-625` `\u{7b}`, `docs/spec/reference/08..11.md`, cross-OS CI. | `ENG/VER/LED` |
| **M01** | `#186,#199` | Left: `k19–k30` pure-`u32` GPU floor (`17/30` / `18/30` `< 1.3x`, owner #5), M5 Max R2 re-check of `5d362dcb`, runtime `GPUM` probe, `MinMax`/`Rounding`, `2^32` 14-transcendental sweeps, 5 non-Apple GPU families. | `ENG/VER/LED/EXT` |
| **M02** | `#219,#274,#293,#305` | **`grad(f)(args...)` + aliases/borrows + `reverse.rs` 6-way split (`h09_split_guard 3/3`, `0` files `>1,500L` left!) merged!** Left: multi-loop `MemoryBudget::Bytes`, `projectile_50` ratio, `M02/README.md:89`, Cand #6 CI. | `VER/LED` |
| **P05** | `#195,#200,#206,#225,#278,#306` | **`READY_AFTER_CAND6_CI`** — `p05-rustdoc` GREEN on Cand #3–#5; **Cand #6 PR #306 R2 (`ead228c6`)** guards all **13** `p05_*` nightly probes (`RUSTUP_AUTO_INSTALL=0`, `91/91` across 18 suites, `ci.yml:1774` still fails closed!). Confirm Cand #6 MacARM64/MacIntel! | `VER/LED` |
| **P07** | `#228,#282,#291,#299,#304` | `bind --cpp`, Kotlin JNI hardening (`#291`), Go `cgocheck2` (`#282`), Win clang/DLL/JNI ASan (`#299`), TS `esnext.disposable` (`#304`). Left: vendored C compiler approval, `tinyxml2` zero-copy, Mac Seatbelt + R5b, `go`/`swiftc` on E2B, Win `zlib.h` (`p07_ecosystems_e2e:198`), scorecards. | `ENG/VER/LED/EXT` |
| **P08** | `#222,#259,#263,#273,#295,#312` | `--link`, `canonical_datalayout`, trimmed reuse key, compiler digest, BSD `ar`, unused macOS `LC_RPATH` stripped (`#295`), **Clang 23 + Apple `ld` link-reuse (`#312`)!** Left: **`<= 10 MB` kit impossible** (`bin/slime` `12.09 MB` gz9, owner #3), bundled sysroots, `slime.graph.json` exec, real targets + signing IDs. | `ENG/VER/LED/EXT` |
| **R18** | `#209,#230,#240,#259,#261` | Cand #4 `52939973523` `SUCCESS` (`frozen []` + `paired []`); Cand #5 `paired []` + `compiler_bytes 38.33 MB` (`1.22x` slow runner on `shop.check_ms`). Left: confirm Cand #6 `52966968203`, `10 MB` kit cap (owner #3), `8684357a` provenance (owner #4). | `VER/LED/EXT` |
| **S04** | `#232,#268,#290,#298` | **Cand #5 `Linux` `conformance` `100% SUCCESS` (`4,360` cells + `30/30` Python checks!)** + freestanding wasm32 heap-frame coroutines + parked Wasm32 `bench/v008` parity! Left: LLVM/Cranelift growable frames, post-C03/C04 1M/`parked_readers`/perf, 100k live sockets multi-host, Win MSVC, scorecards. | `ENG/VER/LED/EXT` |
| **S05** | `#229,#308` | `TlsStream.poll_ready`, `TcpStream.peer_addr`, phased DNS, **Win64 `Sret`/`Coerced` `worker_return_zero` (`#308` — 8 `WinMSVC` E2E tests!)**. Left: HTTP/3+QUIC, bulk slice I/O (`/plaintext 0.88x`, `/json 0.87x`), C05 parser proofs, W05 matrix, `live_https_sites`, cross-OS/Wasm. | `ENG/VER/LED` |
| **S07** | `#210,#213,#216,#276,#289,#309` | **`tasks(deadline:)`, `race`, `Chan`, `select` 4 backends, non-`@copy` `par for` (`#289`), AND Win `s07_select`/`s07_deadline_race` UCRT/`win32-compat` (`#309`)!** Left: `select_recv` untimed external cancel wake, Wasm32 task parking, native C `par_for` pool, cross-OS CI. | `ENG/VER/LED` |
| **T02** | `#221,#249,#292,#311` | **Cand #5 `QL` (`#292`): `shop c=16 PASS` (`p99 1.0532–1.0986`), `record_growth passed: true`!** `snapshot_capacity.c:27` `NULL` fixed in Cand #6 (`#311`)! Left: Cand #6 `QL` Step 14 + `shop c=1/4/32` & `w5 c=16`, default-on `--record`, standalone game binary, quiet 30-pair `>= 98%`. | `ENG/VER/LED` |
| **T07** | `#198,#214,#285,#288` | ELF64 `.rela.debug_*` (`t07_100` GREEN on `MacARM64`) + pure-Rust CodeView/PDB reader for WinMSVC `dap --dwarf` (`#288`). Left: confirm WinMSVC `t07_*`, `t07_100` rel final `1.74pp`, editor DAP, `Q08` 50 ms. | `VER/LED` |
| **V02** | `#205,#301` | Relaxed proved memory effects for `sret`/indirect ABI params (`#301`). Left: Mac M5 Max v4 60-kernel rerun, `bounds_hoist` `TrapOrder`, `private_layout`, `retain_filter` `nsw/nuw`, `R18 52966968203`. | `ENG/VER/LED` |
| **V04** | `#254,#275,#283` | `SLMRUN02` `target_triple`, `SLMRUN01` extraction, CGU `pgo.order` + `-Os` C-PGO, `PROFRAW_LEAKS=0`. Left: verify `>= 10%` speedup + `<= 2%` A16 size delta, `shop_workload` replays, `A07`/`A33`, cross-OS. | `ENG/VER/LED` |
| **W01** | `#270,#286,#307` | Native `SLMMCRR1` per-core sync logging + cross-pool/overflow guards (`#286`) + Win `w01_native_mcr` `-D_CRT_SECURE_NO_WARNINGS` (`#307`). Left: cross-OS (`#840`), quiet 64-core machine (`w01_multicore_replay`). | `VER/LED/EXT` |
| **X02** | `#184,#243` | `realpath`, `ScrollView` role + `1024 B` `SET_VALUE`/event buffer (`SLMD v2`). Left: `std/ui.slime` scalar cursor, macOS `offscreen` SDL3, Linux X11/Wayland + Win + LSan exec, physical keyboards/CJK IME/screen readers + 1 ms stream. | `ENG/VER/LED/EXT` |
| **X03** | `#185,#265` | **`Desktop pkg` + `Windows clean-machine` both `SUCCESS` on Cand #4 & Cand #5!** Left: `< 5 MB` Mac app (`7.44 MB` Homebrew dylibs), cold-start, Win `StateId` & NSIS exec, Linux `.AppImage` & `0.1.1` `.deb`, ad-hoc `spctl`, physical desktops. | `ENG/VER/LED/EXT` |
| **X04** | `#193` | Left: Android SDK/Gradle/NDK/emulator, in-tree `slime run --device`, full iOS sim `.app` link, remaining Android JNI bindings, physical iPhone + Android + developer accounts. | `ENG/VER/LED/EXT` |
| **X10** | `#197` | All 4 code defects closed (`93549375`). Left: physical browsers on `web_host/index.html`, macOS/Win C fallback exec, minor `makeImports` (`:656,691,819`) & export (`:838`). | `ENG/VER/LED` |
| **Y05** | `#245` | 20 real compiled profiler programs, GPU tie-break, `relay` verified. Left: quiet-host zero-code-change native `< 1%` (with `T02`), PMU/GPU timestamps (`G10`), live container/cloud host, cross-OS, `A23–A26`. | `ENG/VER/LED` |
| **Y08** | `#192,#269` | Unix-only imports & `pid_alive` gated. Left: Win `child_run_piped` (`NotSupported`) & `argv[0]`, Win/Mac/ARM64 exec, distinct-host replay, `check_contracts` clang check, `A23–A25`/`A01`/`A26`. | `ENG/VER/LED` |
| **Z01** | `#241,#309` | Zero `SLIME-26` `E01xx`, sound inference, sibling cycle breakers, Win `.exe` lookups (`#309` `z01_differential_parity`/`z01_review_adversarial`). Left: Wave 4 `SLIME-26`/`OPEN-100` M-clean & whole-pkg counts, gap to `>= 90%` (`E0211`/`E0208` traits), Mac ARM64 parity rerun. | `ENG/VER/LED` |

### 5B. `EXTERNAL/OTHER` Orders (16 Open — Post-Cand #6 Delta)

| Order | Key Cand #2–#6 PR | Remaining Non-External Gaps / Verification | External Owner-Only Requirement |
| --- | --- | --- | --- |
| **C06** | `#236` | Registry SQLite tx + counts merged. Left: `Cargo.toml:35` `0.0.10` vs `<0.0.11`, inherited C01/D05, Mac R2, paired perf, cross-OS, `A01/A26`. | Private security contact (`SECURITY.md:12-15`) + `SLIME_RELEASE_SIGNING_KEY`. |
| **D05** | `#231,#272,#287,#300,#307` | `expose_secret()` temps (`#287`), heap `Secret<String\|Vec>` volatile-zero (`#300`), AND Win `d05_secret_closure` portable `memcmp` live spy (`#307`)! Left: Linux 1M `x25519`, dudect/Wycheproof, cross-OS. | Funded third-party crypto audit (`std/crypto/AUDIT.md`). |
| **E01** | — | `run_experiment.sh` Metal+WebGPU only, M01 `k19–k30`, quiet thermal rerun, `A32`, reviewer note. | Physical NVIDIA/AMD/Intel/Qualcomm/ARM GPUs. |
| **E08** | — | `harness.m` Metal-only, no resident GPU, 9/30 stencils, `A11` negative result, quiet rerun, `plan.json` wording. | 2nd physical host & discrete/non-Apple GPU. |
| **G01** | `#252,#253` | `@gpu`/`@cpu_gpu` caps/IO/FFI/recursion + 4 storage guards merged. Left: `compile_to_mir` `@gpu`, full 55 `std` sweep, quiet perf, `A10–A14, A19`. | Non-Apple physical GPUs (Metal 4 already ran). |
| **G04** | `#233,#304` | Safari WebDriver, `slime_host.d.mts` parity, `web_compute` 4/4, **`ts_emit.rs:46` `esnext.disposable` (`#304` fixes `TS2550`!)**. Left: FF Nightly headless `null`, optional npm `webgpu`, Safari/FF WebGPU, `maps.wasm`. | Real macOS Safari + iPhone Safari. |
| **G06** | `#194` | Honest D3D12 `PROBE` + PTX `12/14`. Left: Win D3D12 `DISPATCH`/buffer/HLSL, Vulkan `storage_textures` & 16-slot cap, `v007_ops.toml` `Gpu.*`, FF Playwright, `radix_*`, `dxc` SM 6.0, quiet perf, Safari UI. | Discrete Metal, hardware Vulkan, Win D3D12, CUDA `sm_80`. |
| **G11** | `#307` | Win `g11_review_host_abi_adversarial` `.exe`/`-lm` (`#307`; minor `-pthread` watch `:99`). Left: OS RT scheduling unwired, `clap-validator`, Win/ARM64, `l06_*` R2, stale README `44,062`. | Hardware-clocked DAC/ADC 1M-block run. |
| **R02** | — | Dup analysis blocked on originals, Linux corpus run, `README:264` vs `"garnet"`. | Original 1,167 + 16 cases; move `holdout/` out of Git. |
| **R12** | `#234` | Headless clipboard/save parity + dead-PID orphan temp cleanup merged. Left: `PickedFile` name accessor, Linux/Win exec, `tools/ci.sh`. | Physical Mac kbd + 2nd IME + OS pickers + power-loss test. |
| **R19** | `#303` | **`spec_facts.py --write` (`#303`) + `Linux` `conformance 4,360/4,360`!** Watch Cand #6 `QL 52966967053` (`#311`) + `CI 52966968345`. Left: `Control shard` homogeneous pool (**owner #7**, `~16.0h` seq, `0.39%` match!), `L2867` `services`, 9-run same-SHA bar, Win ASan/UBSan, stale `3d0dca12` ledger. | Owner R18 + #7 runner pool rulings + hosted Mac same-SHA runs. |
| **S06** | — | W5 paired perf FAIL vs `rust_order`, `std/http.slime:2508` empty body, Shop serial accept, `live_postgres_*`, `A07/A08/A09/A19/A22`. | Physical switched-PDU DUT, 1,000 power cuts. |
| **V03** | `#239` | `tables.rs` & `v03_simd_matrix.rs` split under 1,500L + README refreshed. Left: `--strict-nan >=80%` miss (`znver5` `19/20`, M5 Max `13/20`), R2 M5 Max NEON, Win/ARM64. | Physical **SVE** & **RVV** silicon (`znver5` AVX-512F ran). |
| **X07** | `#247,#273` | `fx` golden parity, Wasm/f32 zero-array `memset`, `x07_audio_hosts_e2e 2/2`. Left: `SCHED_OTHER` glitches, `slime_audio_synth` size, `clap-validator`, Mac/Win/ARM64, real WebGPU, Win `dlfcn.h` (`x07_*`), wrong ledger commit `9ca44dc8`. | Physical DAC/ADC + real DAW @ 64 samples. |
| **Y01** | `#237,#309` | `examples.mjs`, `reference.md` (`56 std / 253 codes`), guide golden, Win `y01_review_onboarding_adversarial` `.exe`/`SystemRoot` (`#309`). Left: Linux R2 rerun, quiet `check_ms`, fresh-agent walkthrough, uncataloged `explain.rs` codes. | 20 first-time devs (`>=18/20` zero-hint, offline, `390px`). |
| **Y02** | `#201,#308` | `onSubmit()` vs `navigate()` race fixed (`0f7a2ba9`); Mac 3/3 PASS (`7,624 B` gz); **Win64 `y02_web_stack` `sret` fix (`#308`)!** Left: confirm Cand #6 Mac/Win CI. | Physical slow phone + iPhone Safari (`< 10 KB` island). |

---

## 6. Post-Candidate #6 Watchlist (Known Non-Fixed Clusters From `#2401`, `#2404`, `#2417`)

- **Cand #5 `QL` `L2867`:** `"Qualification failed in services"` logged immediately before `snapshot_capacity.c:27` — verify exact `services` line once Cand #6 `QL 52966967053` clears Step 14!
- **Remaining `WinMSVC` real failures (post-`#306..#310`):**
  - `0xC00000FD` `STATUS_STACK_OVERFLOW` vs trap `107` (`2`: `c03_limits_parity:352`, `c03_review_llvm_adversarial:426`)
  - `0xC0000005` AV (`2`: `codegen_opt:607`, `tests_b::ticket02_slice_abi_native64_vs_wasm32_and_nested_struct`)
  - POSIX-header C harnesses (`pthread.h`: `c01_trusted_fence`, `c01_review_audit_trusted_adversarial`, `l11_review_rt_adversarial`, `p05_closure2_traits_async`; `dlfcn.h`: `x07_review_audio_adversarial`, `x07_audio_hosts_e2e`; `zlib.h`: `p07_ecosystems_e2e:198`; plus `-lpthread -ldl -lm` + `lib*.a` in `p05_closure3_hit45`, `p05_substantive_45`, `p05_pr200_review_mono_ext`)
  - Singletons (`l07_*` ×3, `v03_*` ×3, `codegen_opt:1053,1432`, `shader_*` ×2, `c01_proof_first:137` CRLF, `native_handles:7` `__chkstk`, `b04_test_cache:213` `226ms` vs `200ms`, etc.).
- **`MacIntel` headless Metal VM:** `apps/dispatch/desktop/build.sh:21` `exit 134` (`+[MTLLoader sliceIDForDevice:...]`).
