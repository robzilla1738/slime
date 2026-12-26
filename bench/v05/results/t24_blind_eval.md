# T24 Phase B: Held-Out Blind Zero-Context Evaluation (`H01..H10`)

- **Date:** 2026-12-25 (`base_commit: 03f1229`, branch `swarm/t24-t25-live-eval`)
- **Model:** `gemini-helium-xhigh` (fresh isolated zero-context conversations; **single-provider local sandbox**)
- **Isolation:** Every `/tmp/t24-blind-<id>-<nonce>/` directory contained ONLY `spec.md` (with public API signatures only — zero bodies, zero `@copy` hints, zero test values) and `./slime`. `accept.slime` and `oracle.slime` were strictly withheld until post-run grading. All `20/20` transcript audits (`10` pre-pilot + `10` post-pilot) recorded **`isolation_ok: true` (`0` violations)**.
- **Contamination discipline:** `skills/slime/SKILL.md` was updated **strictly from `T25` 10-task pilot Slime transcripts** (`G01..G03`, `R01..R03`, `B01..B04`) *before* opening `t24_results.json`. `H01..H10` failures/solutions were never read during `SKILL.md` editing.

## Pre-Pilot vs Post-Pilot Summary (`H01..H10`)

| Metric | Pre-Pilot (`SKILL.md` 4,848 tok) | Post-Pilot (`SKILL.md` 5,070 tok) | Preregistered Bar (`H4`) |
| :--- | ---: | ---: | :--- |
| Hidden acceptance pass | **10/10** (CI [0.7225, 1.0]) | **10/10** (CI [0.7225, 1.0]) | `>= 9/10` |
| First compile/test cycle pass | 7/10 (CI [0.3968, 0.8922]) | **10/10** (CI [0.7225, 1.0]) | **`>= 9/10` (PASS)** |
| `<= 3` non-finish tool calls | 3/10 | **9/10** (`10/10` at `<= 4`) | `10/10` (1 task used 4) |
| Isolation audit (`0` violations) | 10/10 | 10/10 | `10/10` |
| Median turns | 6.0 | 4.0 | — |
| Median non-finish tool calls | 5.0 | 3.0 | — |
| Median uncached tokens | 37660 | 23142 | — |
| Median task-delta tokens | 20720 | 13262 | — |
| Median output tokens | 4861 | 3191 | — |
| Median agent wall (ms) | 28638 | 22750 | — |
| Median grade latency (ms) | 14.37 | 15.62 | — |

### `SKILL.md` Changes Derived Strictly from `T25` Pilot (`G01..G03, R01..R03, B01..B04`)

1. Fixed line 14 contradiction recommending `Option.None` — clarified bare `Some(v)`, `None`, `Ok(v)`, `Err(e)` (or `.Some`/`.None` in `match`) vs `MyEnum.Variant` (pilot `B04` hit `E0323`/`E0320`).
2. Noted `--jit-verify` requires `--backend jit` on `slime test` and `slime run` (pilot hit exit 2 seven times across `G01`, `G02`, `G03`, `B01`, `B02`).
3. Added `E0108` (no chained comparisons without parentheses or `&&`, pilot `G01`), `@copy` for value copy/`==`, `usize` array indices/`0usize..len`, `u32` shift counts, and standalone single-file `use` note (pilot `B04`).
- Verified post-edit: `cargo test -p slime-cli guide` PASS, `tools/check_docs_codeblocks.sh` **`30/30` PASS**, embedded guide size **`5,070` est. tokens** (`< 6,000` budget).

## Per-Task Post-Pilot Runs (`H01..H10`)

| Task | Grade | 1st Compile | Turns | Tools | Checks | Uncached Tok | Task-Delta Tok | Output Tok | Wall (ms) | Iso | Conv |
| :--- | :---: | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | :--- |
| `H01_collatz_steps` | PASS | PASS | 3 | 3 | 1 | 26777 | 9782 | 3229 | 21362 | ok | `5a9f4b7d` |
| `H02_hamming_dist` | PASS | PASS | 4 | 3 | 1 | 30575 | 13595 | 2978 | 22390 | ok | `79f35680` |
| `H03_is_power_of_two` | PASS | PASS | 4 | 3 | 1 | 29919 | 12928 | 2742 | 23411 | ok | `eaf165df` |
| `H04_dot_product_2d` | PASS | PASS | 4 | 3 | 1 | 14640 | 12148 | 2375 | 19775 | ok | `f7346181` |
| `H05_sat_counter` | PASS | PASS | 4 | 3 | 1 | 33084 | 16099 | 5465 | 36088 | ok | `25225671` |
| `H06_enum_traffic_next` | PASS | PASS | 4 | 3 | 1 | 29509 | 12519 | 2541 | 19115 | ok | `b326013b` |
| `H07_safe_div_result` | PASS | PASS | 4 | 3 | 1 | 17600 | 15113 | 4851 | 27476 | ok | `57f3b49a` |
| `H08_median_of_three` | PASS | PASS | 4 | 3 | 1 | 16154 | 14043 | 3153 | 22615 | ok | `ea6d54bc` |
| `H09_weighted_checksum` | PASS | PASS | 5 | 4 | 1 | 19506 | 17406 | 5148 | 29793 | ok | `c4376dc9` |
| `H10_range_count` | PASS | PASS | 4 | 3 | 1 | 14556 | 12458 | 3526 | 22884 | ok | `93e26a97` |

## Per-Task Pre-Pilot Runs (`H01..H10`)

| Task | Grade | 1st Compile | Turns | Tools | Checks | Uncached Tok | Task-Delta Tok | Output Tok | Wall (ms) | Iso | Conv |
| :--- | :---: | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | :--- |
| `H01_collatz_steps` | PASS | PASS | 3 | 2 | 1 | 28502 | 11566 | 4236 | 23706 | ok | `e2b7c44e` |
| `H02_hamming_dist` | PASS | FAIL | 7 | 6 | 2 | 40865 | 23935 | 5921 | 34346 | ok | `2498c162` |
| `H03_is_power_of_two` | PASS | FAIL | 6 | 5 | 2 | 36667 | 19724 | 3771 | 28294 | ok | `6df7f79f` |
| `H04_dot_product_2d` | PASS | PASS | 4 | 3 | 1 | 29575 | 12633 | 2597 | 16751 | ok | `0161a9d2` |
| `H05_sat_counter` | PASS | PASS | 6 | 5 | 1 | 40989 | 24064 | 6632 | 33939 | ok | `5b535035` |
| `H06_enum_traffic_next` | PASS | PASS | 4 | 3 | 1 | 30615 | 13682 | 4250 | 24837 | ok | `01a5f8e3` |
| `H07_safe_div_result` | PASS | FAIL | 7 | 6 | 3 | 43079 | 26148 | 4982 | 30903 | ok | `917a0da4` |
| `H08_median_of_three` | PASS | PASS | 6 | 5 | 2 | 38652 | 21715 | 4740 | 27446 | ok | `73c3ae11` |
| `H09_weighted_checksum` | PASS | PASS | 5 | 4 | 2 | 36632 | 19707 | 5241 | 28982 | ok | `cfd37251` |
| `H10_range_count` | PASS | PASS | 8 | 7 | 4 | 44831 | 27904 | 5500 | 35777 | ok | `758f4cc9` |

## Limitations & Disclosures

- Single model family (`gemini-helium-xhigh`) in one local sandbox; external multi-provider replication remains open.
- Post-pilot met `>= 9/10` on first compile/test cycle (`10/10`, `100%`) and `10/10` final acceptance; on the `<= 3` non-finish tool-call stretch target, `9/10` finished in `<= 3` and `H09_weighted_checksum` used `4` non-finish tool calls (so reported honestly as `9/10` at `<= 3`, `10/10` at `<= 4`).
- Each agent turn carries ~18k system-prompt base tokens inside `input_tokens`; both raw `uncached_tokens` and `task_delta_tokens` (excluding turn-1 system-prompt base) are reported above.
- Raw per-run JSON archive: [`t24_blind_eval.json`](./t24_blind_eval.json).
