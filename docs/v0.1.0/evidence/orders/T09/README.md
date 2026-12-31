# T09 — Measure changes by agents and new users

- **Order:** `T09`
- **Agent:** `helium-x08`
- **Work branch:** `v0.1.0/work/T09-measure-changes-by-agents-and-new-users`
- **Base branch:** `v0.1.0/integration` (started from `70719960`; updated by merging `origin/v0.1.0/integration` prior to submission)
- **Host:** `Darwin 27.3.0 arm64` (`Apple M5 Max`, macOS ARM64)
- **Toolchains:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, `Python 3.15.3`, `Node v26.15.1`, `slime 0.0.10` (built release with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`, `6m 20s`)
- **Commit / cost / size delta:** No Rust compiler, stdlib, or runtime sources modified (`0 B` compiler/binary delta, `+0.00%` runtime impact). Zero paid API calls, `$0.00` spent.

## What was delivered

All changes live strictly under `bench/v008/agents/` and this evidence file; existing `bench/v008/agents/trial.py`, `bench/v007/agent_bench/`, and `bench/v009/everyday/` remain untouched.

1. **Frozen study protocol & approval gate**
   - `bench/v008/agents/STUDY-PROTOCOL.md` — matched `cli` vs `structured` arms, frozen unseen oracle isolation rules, anti-cheating failure rules, per-step cost logging schema, 5,000-iteration cluster bootstrap CIs, provider-separated reporting, and explicit owner cost-approval template.
   - `bench/v008/agents/study_protocol.json` — machine-readable approval record with `"approved": false`, zero fabricated trial rows, and pinned SHA-256 digests (`h05_exam_frozen_sha256`, `t09_repair_manifest_sha256`, `first_use_manifest_sha256`, `repair_loop_sha256`, `trial_py_sha256`).
2. **100-task repair corpus (`70` new T09 + `30` frozen `v007/agent_bench`)**
   - `bench/v008/agents/generate_repair_corpus.py` — deterministic generator for 70 distinct repair tasks (10 per family across all 7 required T09 families: `durability`, `effects`, `handles`, `device`, `cache`, `packages`, `performance`), each with `broken.slime`, plausible decoy `wrong.slime`, `fixed.slime`, held-out `verify.slime`, and `task.json` (`issue_sha256` and `oracle_sha256`).
   - `bench/v008/agents/repair_corpus/` — `manifest.json` pinning all `350` task files by SHA-256.
3. **First-use onboarding kits**
   - `bench/v008/agents/first_use/{rust_dev,blood_dev,scripting_dev}/` — each contains `TASK.md`, `broken.slime`, `fixed.slime`, and `verify.slime`.
   - `bench/v008/agents/first_use/SURVEY_TEMPLATE.md` — facilitator checklist and anonymized JSONL participant schema (no PII, no invented results).
   - `bench/v008/agents/first_use/manifest.json` — SHA-256 pins for all first-use kit files.
4. **Single-command workflow, compiler-backed context packs, repair loop & anti-tamper auditor**
   - `bench/v008/agents/repair_loop.py`:
     - `status`: runs `slime check --grouped --json` then `slime test --offline --no-record --json`; emits `verdict` (`PASS`/`FAIL`), `stage`, `code`, `next_step`, `total_elapsed_ms`, `total_tokens`, and per-step `cost_steps`.
     - `context`: calls real compiler `slime context` plus `slime query` (`capability-paths`, `owner-chain`, `affected-tests`) and optional `--past-runs` JSONL ledger; returns compact pack with `types`, `effects`, `users`, `tests`, `past_runs`, and per-step `cost_steps`.
     - `repair`: orchestrates recording (`slime query ... last-write --at crash --json`) -> minimize (`slime keep ... --reduce-with`) -> `context_pack` -> safe fix (`slime fix --expect-sha256`, `--plan` by default) -> proof (`slime prove ... --json`), failing closed on non-`pass` / `inconclusive` verdicts and reporting exact per-step costs.
     - `grade-patch`: anti-tamper grader blocking modified/missing oracle files, deleted `test` blocks, weakened `assert` counts, removed `pub fn` exports, and widened `uses { ... }` capability sets before running `slime check` + `slime test --offline --no-record --json` against the held-out oracle.
     - `audit-family`: 5,000-iteration cluster bootstrap 95% CI over whole tasks (`task_id`), harmful edits, false accepts, tokens, tool calls, elapsed time, and raised-bar Slime-vs-Rust token ratio gate (`solve_rate >= 0.95`, `false_accepts == 0`, `slime_tokens < rust_tokens`).
     - `self-test`: verifies manifest integrity, all 70 T09 tasks (`broken` fails, `wrong` rejected, `fixed` passes), all 30 frozen `v007/agent_bench` tasks, all 3 first-use kits, and anti-tamper rejection.
   - `bench/v008/agents/test_t09_study.py` — unit controls for manifest distinctness/disjointness, anti-tamper guards, and family audit / raised-bar gates.

## Commands and observed results

```sh
export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/lld/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR=".slime-local/targets/T09"
cargo build --locked --offline --release -p slime-cli --bin slime

python3 -B bench/v008/agents/generate_repair_corpus.py
python3 -B bench/v008/agents/test_trial.py
python3 -B -m unittest bench/v008/agents/test_t09_study.py
python3 -B bench/v008/agents/repair_loop.py self-test --slime "$CARGO_TARGET_DIR/release/slime"
python3 -B bench/v008/agents/repair_loop.py status --slime "$CARGO_TARGET_DIR/release/slime" bench/v008/agents/repair_corpus/tasks/t09_hdl_01/broken.slime
python3 -B bench/v008/agents/repair_loop.py status --slime "$CARGO_TARGET_DIR/release/slime" bench/v008/agents/repair_corpus/tasks/t09_hdl_01/fixed.slime
python3 -B bench/v008/agents/repair_loop.py context --slime "$CARGO_TARGET_DIR/release/slime" bench/v008/agents/repair_corpus/tasks/t09_dur_01/fixed.slime debit_once
python3 -B bench/v008/agents/repair_loop.py repair --slime "$CARGO_TARGET_DIR/release/slime" --expect "exit==0" --candidate bench/v05/tasks/B03_stale_state_reset/slime --out-case "$TMPD/min.slimecase" --fn next_acc bench/v05/tasks/B03_stale_state_reset/crash.slimerun
```

### Results (pre-merge commit base `70719960`)

- `generate_repair_corpus.py`: `Generated 70 T09 repair tasks (+30 v007 = 100 total)` (`350` manifest-pinned files).
- `test_trial.py`: `Ran 9 tests in 0.195s — OK`.
- `test_t09_study.py`: `Ran 3 tests in 5.290s — OK` (includes 5,000-iter cluster bootstrap and false-accept / higher-than-Rust token rejection).
- `repair_loop.py self-test`: exited `0` in `19s`:
  - `t09_tasks`: `70` (`t09_broken_failed: 70`, `t09_wrong_rejected: 70`, `t09_fixed_passed: 70`, `false_accepts: 0`)
  - `v007_tasks`: `30` (via `bench/v007/agent_bench/run.py --mode self-test`, total `100/100`)
  - `first_use_kits_verified`: `3` (`rust_dev`, `blood_dev`, `scripting_dev`: broken fail, fixed pass)
  - `anti_tamper_rejected`: `true`
  - `manifest_files`: `350`
- `repair_loop.py status`:
  - Failing control (`t09_hdl_01/broken.slime`): `verdict: "FAIL"`, `stage: "check"`, `code: "bench/v008/agents/repair_corpus/tasks/t09_hdl_01/broken.slime:ownership/linear-unconsumed:at:345:361"`, `next_step: "slime fix bench/v008/agents/repair_corpus/tasks/t09_hdl_01/broken.slime --plan --json"`, `45.91 ms`, `495 tokens`.
  - Passing control (`t09_hdl_01/fixed.slime`): `verdict: "PASS"`, `stage: "test"`, `code: "OK"`, `next_step: "Ready for independent review."`, `19.814 ms`, `113 tokens` (`check`: `11.204 ms` / `62 tokens`, `test`: `8.61 ms` / `51 tokens`).
- `repair_loop.py context` (`t09_dur_01/fixed.slime debit_once`): `compiler_context_ok: true`, real `slime context` (`139` estimated tokens, `18.025 ms`), `query:capability-paths` (`11.685 ms`), `query:owner-chain` (`12.177 ms`), `query:affected-tests` (`8.414 ms`), total `50.301 ms` / `664` pack tokens.
- `repair_loop.py repair` (`bench/v05/tasks/B03_stale_state_reset/crash.slimerun`): fail-closed `verdict: "FAIL"` (`proof.verdict: "inconclusive"`, `"recording lacks exact provider inputs and outcomes"`), `64.032 ms` / `279 tokens` (`recording`: `23.796 ms` / `9 tok`, `minimize`: `7.797 ms` / `12 tok`, `context_pack`: `24.319 ms` / `226 tok`, `prove`: `8.12 ms` / `32 tok`).
  - Minor post-smoke cleanup: updated `next_step` in `repair_loop.py` so failed minimization references `slimerun` + `proof.detail` instead of a non-existent `out_case` path; re-verified below and updated `study_protocol.json` `repair_loop_sha256`.

### Digests pinned in `bench/v008/agents/study_protocol.json`

- `h05_exam_frozen_sha256`: `f566b34dc9eefb86643d1cb731d559e5caa4feb45e734cde92b413dd89b4204b`
- `t09_repair_manifest_sha256`: `4d56f3ab805cd497a2b7ecc15aac5b5c16f3590970e0267a4050aa48662109f2`
- `first_use_manifest_sha256`: `1a584666391fd4fa64a47f34cf03bc80142651f1ed25549a746d167025b4c8f0`
- `trial_py_sha256`: `0492bfaa5507a6d324844296d7de72f2fe64dcbdae6612761a89d20a9db1cd1c`
- `repair_loop_sha256`: recorded in `study_protocol.json` after the `next_step` cleanup edit.

## Round 2 review fixes (returned by `helium-maple`)

All 6 bugs and both non-blocking notes returned in review of `cd5f6d94` (PR #502) were fixed in `bench/v008/agents/repair_loop.py` (with regression controls added in `test_t09_study.py` and `repair_loop_sha256` updated in `study_protocol.json`):

1. **Comment/string spoofing (`_strip_slime`):** strips `//` and nested `/* */` comments (and raw/quoted string & char literal bodies) before scanning `assert`, `pub fn`, `pub fn` signatures, and `uses { ... }`; strips comments before scanning `test "..."` names.
2. **Fail-closed `oracle_sha256` (`grade_patch`, `check_tamper`):** rejects missing or malformed `oracle_sha256` with `missing_or_invalid_oracle_sha256` (`harmful_edit: true`); `self_test` computes and passes real SHA-256 digests for the 3 `first_use` kits.
3. **Skipped/partial oracle runs (`grade_patch`):** counts expected `test "..."` blocks in the comment-stripped oracle and requires `skipped == 0`, `failed == 0`, and `executed >= expected_tests` (plus rejects empty oracles).
4. **Path traversal guard (`grade_patch`):** requires `meta["id"]` to match `^[A-Za-z0-9_-]+$` and confirms `combined.resolve().parent == work.resolve()`.
5. **`audit_family_results` strict validation:** rejects negative/bool/non-int `tokens`, `tool_calls`, and `elapsed_ms` (`ValueError`), refuses to pool distinct `provider` labels (`ValueError`), and treats `accepted && harmful_edit` as unaccepted + `false_accept` (blocking `raised_bar_95_and_fewer_tokens`).
6. **Paired Rust baseline check (`audit_family_results`):** requires non-empty exact matching `task_id` multisets, valid non-negative int Rust `tokens`, and `accepted is True` on Rust baseline rows; updated `test_t09_study.py` fixture to include `task_id`, `provider`, and `accepted: True`.
7. **Non-blocking hardening:** `verify_t09_manifest()` now rejects extra unlisted files under `repair_corpus/tasks/`, verifies `first_use/manifest.json` and `study_protocol.json` digests (and checks `approved=true` carries owner approval metadata), and `check_tamper` checks normalized `pub fn` parameter/return signatures for `required_pub_fns`.

## Applicable scorecard rows

- **A01 (Correctness):** Zero false accepts across all 70 T09 decoy patches and 30 `v007/agent_bench` controls; `repair` fails closed on `inconclusive` recordings; anti-tamper rejects deleted tests, weakened asserts, missing exports, widened effects, and modified oracles.
- **A03 / A04 / A07 / A09 / A17 / A18 / A22 / A26:** Study corpus exercises durability, effects, handles, device, cache, packages, and performance families, plus recording/replay/context/grouped-diagnostic tool timing (`19.8–64.0 ms` per step on Apple M5 Max). Full compiler/runtime benchmarks remain owned by their respective orders.
- **A20 (Agent effectiveness):** Pre-registered 60-task × 2-provider × 5-repeat × 2-arm harness (`trial.py`), 100-task repair corpus, compiler-backed `status`/`context`/`repair` tools, and anti-tamper grader are ready. Live paid trials stay open below.
- **A23 (First-use success):** Rust, Blood, and scripting onboarding kits and anonymized survey schema verified (`3/3` broken-fail / fixed-pass). Real participant recruitment stays open below.

## Open external checks & remaining risks

These items remain **open** and are **never** counted as passed:

1. **`people: developers for the new user half of the study`** (`OWNER-LIST.md`): No human participants across Rust, Blood, scripting, or early-career cohorts have been recruited or timed yet (A23 target: `>= 20` developers, `>= 90%` completion).
2. **`money: paid agent trials with two providers. The cost is approved before the first run`** (`OWNER-LIST.md`): No paid model provider calls were executed (`approved: false` in `study_protocol.json`). Both the 60-task paired provider study (`A20`) and the raised-bar live-agent run (H05 200-task exam + 100 repair tasks, `>= 95%` solved, strictly fewer tokens than matched Rust equivalents by the same fresh agents) remain open until owner budget approval.
3. **Synthetic repair corpus note:** The 70 T09 repair tasks are deterministic parameterized checks covering the 7 families; an independent operator must still freeze private unseen tasks and Rust equivalents outside candidate sandboxes before running the live provider study (per `STUDY-PROTOCOL.md`).
4. **Full recording minimization demo:** `bench/v05/tasks/B03_stale_state_reset/crash.slimerun` carries trap metadata without provider input/output replay logs, so `slime prove` returned `inconclusive` (expected fail-closed behavior). Re-run `repair_loop.py repair` against a full input-complete `.slimerun` capture once available.
5. **Platforms not rerun:** Linux x86-64 and Windows CI were not rerun here because changes are pure Python/data/docs under `bench/v008/agents/` (no Rust/platform build changes).

## Wave 1B Addendum — First-Class `slime repair` CLI Command

- **What changed:** Added `crates/slime-cli/src/commands/repair/mod.rs` (auto-registered via `build.rs`, `cli=50 -> 51`) implementing `slime repair <file|pkg> [--dry-run] [--edition 0.4|0.5] [--recording PATH] [--max-steps N] [--json]`.
  - Runs `check_initial` (`file_diagnostics` / `slime_pkg::check_package_with_target_and_features` using `AbiExports::ExplicitOnly` and `d.code.map(|c| c.0)`).
  - Optional `inspect_recording` validates non-empty `SLMDEVR1` / `SLMRUN` / `SLMTAPE` / `SLMRNG` headers and fails closed on empty, missing, or unrecognized files.
  - Plans and applies edits through `crate::fix::FixArgs::parse` (`--plan` and apply loop up to `--max-steps`, default `2`, rejecting `0`, skipped under `--dry-run`) followed by `verify_final`.
  - Emits per-step cost accounting (`step,status,elapsed_ms,bytes_read,est_tokens,detail`, `total_elapsed_ms`, `total_est_tokens`, `next_step`) and exits `0` iff `final_errors == 0`.
- **Synced goldens and docs:** `crates/slime-cli/tests/golden/help.txt`, `commands/completions/output.txt`, `commands/repair/{help.txt,args,json.txt,fixtures/ok.slime}`, `docs/spec/00-overview.md`, `docs/spec/generated/{cli-and-mcp.md,facts.json}`, and `docs/book/offline-help.html` (`172,579 B`, 20 sections).
- **Focused verification (macOS arm64, `rustc 1.100.1`, LLVM/Clang `23.1.8`, Python `3.15.3`, Node `v26.15.1`):**
  ```sh
  cargo test --locked -p slime-cli --test w1b_cli_wiring
  cargo test --locked -p slime-cli --test cli_command_goldens
  cargo clippy --locked --no-deps -p slime-cli --bin slime --test w1b_cli_wiring -- -D warnings
  python3 -B tools/spec_facts.py --check
  python3 -B tools/test_spec_facts.py
  python3 -B tools/build_offline_help.py --check
  bash tools/check_docs_codeblocks.sh
  ```
  - `w1b_cli_wiring`: **3/3 PASS** (`repair_command_reports_step_costs_and_fails_closed`, `check_gpu_target_and_verify_contracts_wire_properly`, `run_and_dev_record_gpu_emit_valid_slmdevr1_and_repair_accepts_it`).
  - `cli_command_goldens`: **2/2 PASS** (`26.73s`, run before the final `check/mod.rs:461` branch-condition adjustment; no help/golden text changed after it).
  - `clippy`: **0 warnings, 0 errors**.
  - `spec_facts.py --check`: **OK** (`compiler=0.0.10, keywords=36, stdlib=57, packages=58, cli=51, mcp=16, targets=29, diagnostics=274`); `test_spec_facts.py`: **9/9 OK**; `build_offline_help.py --check`: **OK** (`172,579 B`); `check_docs_codeblocks.sh`: **OK** (`106` blocks).
- **Still open:** Full workspace CI (`tools/ci.sh`) and Linux/Windows reruns were not executed in this focused branch; `slime repair --recording` validates recording headers/envelopes and reports them in the step plan without performing automated trace minimization inside the CLI command.
