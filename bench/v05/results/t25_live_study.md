# T25 Phase B: Live Blind 4-Condition Study (`104` Primary + `10` Rust PATH-Fixed Sensitivity)

- **Date:** 2026-12-25 (`base_commit: 03f1229`, branch `swarm/t24-t25-live-eval`)
- **Model:** `gemini-helium-xhigh` (**single model family & single local sandbox provider** — see Disclosures)
- **Toolchain:** `./target/release/slime`, `rustc --edition 2021`, `node --test` (native TS type-stripping; `tsc` not installed)
- **Isolation:** `104/104` primary runs + `10/10` sensitivity runs audited **`isolation_ok: true` (`0` violations)**; `accept.*` and `oracle.*` strictly outside `/tmp` until grading. All `20/20` `bench/v05/tasks/B01..B20/crash.slimerun` binary `SLMRUN01` archives passed `slime open` with `0` leaked `accept.slime` assertions.

## Headline Verdict Against Preregistered Hypotheses (`PREREGISTRATION.md`)

| Hypothesis | Outcome | Key Evidence | Holm-Adjusted `p` |
| :--- | :--- | :--- | ---: |
| **H1:** Slime >= TS completion at <= 1.0x tokens | **Parity MET; `<= 1.0x` tokens NOT met** (cold-start) | `25/26` vs `25/26` (McNemar `p=1.0`); billed HL **`1.4422x`** CI `[1.1135, 1.7978]` (sign test `4/26`, `p=0.00053352`); `grade_ms` **`0.1006x`** (`13.4` vs `130.3 ms`). Fresh Slime agents spent ~4.8k tokens reading `./slime guide`. | `1.0` |
| **H2:** Slime lower compile/check latency & fewer tokens vs Rust | **Latency STRONGLY MET; tokens NOT met on PATH-fixed pilot** | Primary `grade_ms` **`13.4` vs `246.3 ms`** (HL **`0.0558x`** CI `[0.0487, 0.0617]`, sign test Slime faster `25/26`, raw `p=8e-07`). On **PATH-fixed** pilot (`n=10`), `grade_ms` HL **`0.0579x`**, while cold-start guide reads left `billed 1.5162x` CI `[1.0771, 2.0034]` and `task_delta 1.4311x` CI `[1.0048, 2.045]` (`uncached 1.2232x` CI `[0.6796, 2.1026]` spans `1.0`). | **`2e-06`** |
| **H3:** `Slime-with-slimerun` >= +15pp over `Slime-no-run` (`B01..B20`) | **NOT met (ceiling effect)** | `19/20` vs `19/20` (`+0 pp`, McNemar `p=1.0`). Agents invoked `open`+`query`+`prove` on **`20/20`** runs. Secondary: output tokens HL **`0.8167x`** CI `[0.7012, 0.9545]` (sign test `16/20`, `p=0.01181793`). | `1.0` |

*(All 4 conditions passed `25/26 = 96.2%`, failing ONLY `B14_backoff_shift_ovf` where every agent clamped shift amount to `31` while hidden `accept.*` expected `30` — a spec ambiguity in the locked corpus.)*

## Summary: All 26 Primary Tasks (`G01..G03, R01..R03, B01..B20`)

| Condition | Passed (Wilson 95% CI) | 1st Compile | Turns (p50) | Tools (p50) | Uncached Tok (p50) | Billed Tok (p50) | Task-Delta Tok (p50) | Output Tok (p50) | Wall ms (p50/p95) | Grade ms (p50/p95) | >8t | >32kU | `.slimerun` |
| :--- | :--- | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `rust` | 25/26 (96.2%, [0.8111, 0.9932]) | 0/26 | 7.0 | 7.5 | 32856 | 140480 | 21692 | 5949 | 35532/57411 | 246.3/326.2 | 0 | 13 | 0 |
| `ts` | 25/26 (96.2%, [0.8111, 0.9932]) | 13/24 | 4.5 | 5.5 | 28374 | 92438 | 13391 | 3482 | 22371/41727 | 130.3/148.9 | 0 | 7 | 0 |
| `slime-no-run` | 25/26 (96.2%, [0.8111, 0.9932]) | 24/26 | 6.0 | 7.5 | 30354 | 147925 | 23346 | 5932 | 37801/51085 | 13.4/211.8 | 0 | 12 | 0 |
| `slime-with-slimerun` | 25/26 (96.2%, [0.8111, 0.9932]) | 24/26 | 6.0 | 8.5 | 35407 | 147514 | 21406 | 4729 | 31116/54075 | 12.8/33.4 | 1 | 19 | 20 |

## Summary: 10-Task Pilot + `rust-path-fixed` Sensitivity (`G01..G03, R01..R03, B01..B04`)

| Condition | Passed (Wilson 95% CI) | 1st Compile | Turns (p50) | Tools (p50) | Uncached Tok (p50) | Billed Tok (p50) | Task-Delta Tok (p50) | Output Tok (p50) | Wall ms (p50/p95) | Grade ms (p50/p95) | >8t | >32kU | `.slimerun` |
| :--- | :--- | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `rust` | 10/10 (100.0%, [0.7225, 1.0]) | 0/10 | 7.0 | 7.0 | 29172 | 153100 | 25041 | 8778 | 46250/72311 | 233.8/289.6 | 0 | 4 | 0 |
| `ts` | 10/10 (100.0%, [0.7225, 1.0]) | 5/8 | 4.5 | 5.5 | 30148 | 93562 | 18246 | 5914 | 33416/41840 | 131.6/174.5 | 0 | 3 | 0 |
| `slime-no-run` | 10/10 (100.0%, [0.7225, 1.0]) | 9/10 | 5.5 | 8.0 | 30314 | 140316 | 24028 | 7378 | 43970/51085 | 14.3/278.6 | 0 | 4 | 0 |
| `slime-with-slimerun` | 10/10 (100.0%, [0.7225, 1.0]) | 8/10 | 6.0 | 9.0 | 40922 | 153098 | 26426 | 6596 | 38041/64385 | 13.6/33.4 | 1 | 7 | 4 |
| `rust-path-fixed` | 10/10 (100.0%, [0.7225, 1.0]) | 8/10 | 4.0 | 5.0 | 28001 | 86324 | 16620 | 5868 | 32901/52048 | 271.0/652.0 | 0 | 4 | 0 |

*Notice how fixing `/opt/homebrew/opt/rustup/bin` on `PATH` raises Rust `first_compile_ok` from `0/10` to **`8/10`**, lowers median turns from `7.0` to **`4.0`**, and lowers median uncached tokens from `29,172` to **`28001`**, removing the primary `rustc` PATH confounder!*

## Summary: Bug-Fix Suite (`B01..B20`, `n = 20`)

| Condition | Passed (Wilson 95% CI) | 1st Compile | Turns (p50) | Tools (p50) | Uncached Tok (p50) | Billed Tok (p50) | Task-Delta Tok (p50) | Output Tok (p50) | Wall ms (p50/p95) | Grade ms (p50/p95) | >8t | >32kU | `.slimerun` |
| :--- | :--- | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `rust` | 19/20 (95.0%, [0.7639, 0.9911]) | 0/20 | 7.0 | 7.5 | 32856 | 138930 | 21292 | 5230 | 34524/48495 | 246.3/430.0 | 0 | 10 | 0 |
| `ts` | 19/20 (95.0%, [0.7639, 0.9911]) | 10/20 | 4.5 | 5.5 | 26899 | 90109 | 13092 | 2672 | 20728/41727 | 129.8/148.9 | 0 | 5 | 0 |
| `slime-no-run` | 19/20 (95.0%, [0.7639, 0.9911]) | 19/20 | 6.5 | 7.5 | 30147 | 156824 | 23210 | 5743 | 37681/55349 | 12.4/211.8 | 0 | 9 | 0 |
| `slime-with-slimerun` | 19/20 (95.0%, [0.7639, 0.9911]) | 20/20 | 6.5 | 8.5 | 33690 | 141198 | 21239 | 4086 | 30598/42901 | 12.8/235.3 | 1 | 14 | 20 |

## Hodges-Lehmann Median Ratios (`10,000`-Sample Paired Bootstrap 95% CI)

| Comparison | Metric | HL Median Ratio | 95% Paired Bootstrap CI (10k) |
| :--- | :--- | ---: | :--- |
| H1 (`slime-no-run / ts`, n=26) | `uncached_tokens` | **1.0912x** | `[0.9253, 1.2646]` |
| H1 (`slime-no-run / ts`, n=26) | `total_billed_tokens` | **1.4422x** | `[1.1135, 1.7978]` |
| H1 (`slime-no-run / ts`, n=26) | `task_delta_tokens` | **1.2963x** | `[1.1156, 1.5189]` |
| H1 (`slime-no-run / ts`, n=26) | `output_tokens` | **1.4449x** | `[1.1675, 1.7821]` |
| H1 (`slime-no-run / ts`, n=26) | `agent_wall_ms` | **1.3567x** | `[1.1444, 1.5274]` |
| H1 (`slime-no-run / ts`, n=26) | `grade_ms` | **0.1006x** | `[0.0869, 0.1134]` |
| H1 (`slime-no-run / ts`, n=26) | `turns` | **1.25x** | `[1.0, 1.5]` |
| H1 (`slime-no-run / ts`, n=26) | `tool_calls_non_finish` | **1.2247x** | `[1.0, 1.3663]` |
| H2 primary (`slime-no-run / rust`, n=26) | `uncached_tokens` | **0.9221x** | `[0.7496, 1.2296]` |
| H2 primary (`slime-no-run / rust`, n=26) | `total_billed_tokens` | **0.9745x** | `[0.7433, 1.3468]` |
| H2 primary (`slime-no-run / rust`, n=26) | `task_delta_tokens` | **0.9056x** | `[0.7473, 1.2193]` |
| H2 primary (`slime-no-run / rust`, n=26) | `output_tokens` | **0.9078x** | `[0.8228, 1.0712]` |
| H2 primary (`slime-no-run / rust`, n=26) | `agent_wall_ms` | **0.9317x** | `[0.8121, 1.1766]` |
| H2 primary (`slime-no-run / rust`, n=26) | `grade_ms` | **0.0558x** | `[0.0487, 0.0617]` |
| H2 primary (`slime-no-run / rust`, n=26) | `turns` | **0.8729x** | `[0.7143, 1.1429]` |
| H2 primary (`slime-no-run / rust`, n=26) | `tool_calls_non_finish` | **0.9759x** | `[0.8333, 1.1832]` |
| H2 PATH-fixed (`slime-no-run / rust-path-fixed`, n=10) | `uncached_tokens` | **1.2232x** | `[0.6796, 2.1026]` |
| H2 PATH-fixed (`slime-no-run / rust-path-fixed`, n=10) | `total_billed_tokens` | **1.5162x** | `[1.0771, 2.0034]` |
| H2 PATH-fixed (`slime-no-run / rust-path-fixed`, n=10) | `task_delta_tokens` | **1.4311x** | `[1.0048, 2.045]` |
| H2 PATH-fixed (`slime-no-run / rust-path-fixed`, n=10) | `output_tokens` | **1.3491x** | `[0.9877, 1.7642]` |
| H2 PATH-fixed (`slime-no-run / rust-path-fixed`, n=10) | `agent_wall_ms` | **1.1603x** | `[0.9541, 1.5165]` |
| H2 PATH-fixed (`slime-no-run / rust-path-fixed`, n=10) | `grade_ms` | **0.0579x** | `[0.0378, 0.0768]` |
| H2 PATH-fixed (`slime-no-run / rust-path-fixed`, n=10) | `turns` | **1.3229x** | `[1.0, 1.6202]` |
| H2 PATH-fixed (`slime-no-run / rust-path-fixed`, n=10) | `tool_calls_non_finish` | **1.4606x** | `[1.2857, 1.6202]` |
| H3 (`slime-with-slimerun / slime-no-run`, B01..B20) | `uncached_tokens` | **1.1239x** | `[0.8539, 1.4647]` |
| H3 (`slime-with-slimerun / slime-no-run`, B01..B20) | `total_billed_tokens` | **1.0102x** | `[0.8183, 1.2778]` |
| H3 (`slime-with-slimerun / slime-no-run`, B01..B20) | `task_delta_tokens` | **1.058x** | `[0.8294, 1.4164]` |
| H3 (`slime-with-slimerun / slime-no-run`, B01..B20) | `output_tokens` | **0.8167x** | `[0.7012, 0.9545]` |
| H3 (`slime-with-slimerun / slime-no-run`, B01..B20) | `agent_wall_ms` | **0.8981x** | `[0.7048, 1.1592]` |
| H3 (`slime-with-slimerun / slime-no-run`, B01..B20) | `grade_ms` | **0.9634x** | `[0.8501, 1.1515]` |
| H3 (`slime-with-slimerun / slime-no-run`, B01..B20) | `turns` | **1.0648x** | `[0.875, 1.2677]` |
| H3 (`slime-with-slimerun / slime-no-run`, B01..B20) | `tool_calls_non_finish` | **1.1384x** | `[0.9, 1.3296]` |

## Key Confounders, Failures & Disclosures

1. **Single provider / model:** All `114` blind runs (`104` primary + `10` sensitivity) ran on `gemini-helium-xhigh` inside one local sandbox. Multi-provider replication (`PREREGISTRATION.md` §4: `>= 2` distinct-provider models × 5 runs × 60 tasks) remains future work via `bench/v05/harness/runner.mjs --agent-cmd`.
2. **`rustc` PATH confounder (primary `rust` arm):** In the primary 26 `rust` runs, `/opt/homebrew/opt/rustup/bin` was missing from the default blind shell `PATH`, so `26/26` Rust agents hit exit `127` on their first `rustc` call (`first_compile_ok: 0/26`). That inflated primary Rust turns, tools, tokens, and wall-clock by ~1 retry turn (`grade_ms` was unaffected because the grader injects `PATH`). The added 10-task `rust-path-fixed` sensitivity arm cleanly removes this confounder (`first_compile_ok: 8/10`).
3. **`B14_backoff_shift_ovf` (only failure across all 104 primary runs):** Spec says shift overflows on large attempt without stating clamp `30` vs `31`; all 4 languages clamped to `31` (`2147483648`), failing the hidden `1 << 30` (`1073741824`) assertion.
4. **H3 ceiling effect & `.slimerun` archive scope:** `B01..B20` are 1–8-line functions with bug-descriptive `spec.md` titles; `19/20` were solved even without `.slimerun`. Only `B02_overflow_midpoint` and `B14_backoff_shift_ovf` trap directly inside `starter.slime` (`slime run --save-run` enables native `slime prove` execution); the other 18 fail only via hidden `accept.slime` assertions (`slime test --save-run` records `TEST_FAIL`/`AssertFailed` with zero leaked expected assertions).
5. **Cold-start guide tax & `SKILL.md` bug caught by pilot:** Primary Slime runs executed before the pilot `SKILL.md` fix hit (a) `Option.None` doc contradiction (`B04`, `E0323`/`E0320`), (b) undocumented `--jit-verify requires --backend jit` (7 pilot hits), and (c) `E0108` chained comparisons (`G01`). Reading `./slime guide` also adds ~4.8k cold-start input tokens that Rust/TS agents do not spend; post-pilot `T24` achieved `10/10` first compile/test cycle on held-out `H01..H10`.
6. **Budget accounting & `tsc`:** `tsc --strict` was not installed (`node --test` type-stripping used). Every turn carries ~18k system-prompt base tokens in `input_tokens`; both raw `uncached_tokens` and `task_delta_tokens` (excluding turn-1 system prompt) are reported. One run (`B02`, `slime-with-slimerun`) used `9` turns (> `8`); `0` runs exceeded `120 s`. Note `R01_cart_discount` `grade_ms` showed a single scheduling spike (`slime=278.58 ms` vs `rust=228.5 ms`); Slime was faster in `25/26` tasks (`p = 8.05e-7`, Holm-adj `2e-6`).
7. **Complete machine-readable archive (with all `114` `conversation_id` links, token counts, compile checks, and isolation audits):** [`t25_live_study.json`](./t25_live_study.json).
