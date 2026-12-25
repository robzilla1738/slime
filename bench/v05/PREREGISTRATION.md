# T25 Preregistration: Slime v0.5 vs Rust vs TypeScript Agent & Engineering Benchmark

**Status:** Locked prior to live model evaluation (`Phase A`: verified executable corpus, harness, and baseline engineering metrics).  
**Corpus version:** `bench/v05` (60 main tasks × 3 languages = `180` verified oracle cells + `10` held-out blind T24 Slime tasks).

## 1. Hypotheses & Primary Endpoints

1. **H1 (Completion parity vs TypeScript at lower/equal tokens):** Slime achieves task completion rate `>= TypeScript` at `<= 1.0x` total prompt + completion + tool tokens.
2. **H2 (Compile-iteration latency & tokens vs Rust):** Slime achieves lower median compile/check iteration latency and fewer total diagnostic tokens than Rust (`rustc` / `cargo clippy`).
3. **H3 (Flight-recorder debugging lift):** On the 20 seeded bug-fix tasks (`B01..B20`), `Slime-with-slimerun` (crash provenance + `last-write` trace + `slime prove` differential verification) achieves `>= +15` percentage points higher solve rate than `Slime-no-run`.
4. **H4 (Held-out blind T24 zero-context bar):** Fresh agents with zero external Slime prompt context solve `>= 9 / 10` held-out tasks (`H01..H10`) on the first compile/test cycle using only the `slime` binary (`>= 10 / 10` within 3 tool calls).

## 2. Task Corpus (Locked)

All tasks carry identical natural-language specifications, deterministic hidden acceptance suites, wall-clock limits, and token budgets across languages. Zero `todo!()` stubs are permitted in any starter or oracle file.

### Main Suite (60 tasks × 3 languages)

| Category | IDs | Count | Description |
| :--- | :--- | ---: | :--- |
| Greenfield builds | `G01..G20` | 20 | Self-contained algorithms, checksums, parsers, state machines, and numeric kernels written from spec alone. |
| Multi-file feature refactors | `R01..R20` | 20 | 2-module workspaces (`model` + `logic`). Starters compile cleanly with base behavior and **must fail** the hidden new-feature acceptance tests until extended. |
| Seeded bug-fix-from-failure | `B01..B20` | 20 | Realistic overflow, off-by-one, state-reset, idempotency, modulo, quorum, precedence, and protocol bugs. Starters compile cleanly and **must fail** the hidden acceptance suite; paired with `crash.slimerun.json` provenance metadata. |

### Held-Out Blind T24 Suite (10 Slime-only tasks)

`bench/v05/tasks/held_out/H01..H10`: strictly isolated from `skills/slime/SKILL.md`, `slime guide`, and compiler diagnostics tuning. Pilot failure patterns may **never** be derived from `H01..H10`.

## 3. Experimental Conditions

| Condition | Toolchain & Feedback Loop |
| :--- | :--- |
| `Rust` | `rustc --edition 2021` (and `cargo clippy` / `cargo test` in full Cargo harness) + backtrace |
| `TypeScript` | Strict TypeScript (native Node `--test` type-stripping; `tsc --noEmit --strict` when installed) |
| `Slime-no-run` | `slime check` + `slime test` without `.slimerun` crash/provenance artifacts |
| `Slime-with-slimerun` | `slime check` + `slime test` + `crash.slimerun.json` (`last-write` provenance / failing inputs) + `slime prove` |

Each condition shares identical:
- wall-clock cap per task (`120 s`),
- maximum tool/iteration turns (`8` turns),
- total token budget (`32,000` tokens),
- binary pass/fail hidden acceptance grading (zero partial credit).

## 4. Cost-Capped Pilot & Full Sweep Matrix

- **Pilot subset (10 tasks):** `G01, G02, G03, R01, R02, R03, B01, B02, B03, B04`. Run across all 4 conditions on 2 distinct-provider frontier models (`10 × 4 × 2 × 1 = 80` runs) to validate fairness, tool parsing, and API spend before authorizing the full sweep.
- **Full evaluation matrix:** `60 tasks × 4 conditions × >= 2 distinct-provider frontier models × 5 independent runs per cell = 2,400 runs` (baseline roadmap estimate `>= 2,000` runs).
- **Randomization & isolation:** Fresh ephemeral temp directory per run; task order shuffled with recorded seed; hidden acceptance tests withheld from agent workspace until grading.

## 5. Accounting & Statistical Analysis Plan

- **Token accounting:** Report both API-billed tokens (live runs) and deterministic offline estimates (`ceil(bytes / 3.5)` and lexical identifier/symbol count) for baseline corpus metrics.
- **Latency accounting:** Median (`p50`) and `p95` wall-clock milliseconds per compile/check+test cycle measured in-process with identical subprocess invocation structure across toolchains.
- **Statistical tests:**
  - Completion rates: paired McNemar exact test (`alpha = 0.05`) + Wilson 95% confidence intervals per condition.
  - Token & latency ratios: Hodges-Lehmann median ratio + 10,000-sample paired bootstrap 95% CI.
  - Multiple comparisons: Holm-Bonferroni correction across `H1`, `H2`, `H3`.
- **Full-disclosure commitment:** Every raw transcript, compile log, token count, latency measurement, and residual bug count is archived under `bench/v05/results/` and reported verbatim regardless of direction or statistical significance.

## 6. Phase A Baseline Scope & Limitations

`node bench/v05/harness/runner.mjs --verify-all` validates:
1. All `180` oracle cells (`60 × 3`) + `10` held-out Slime oracles compile and pass 100% of hidden acceptance tests.
2. All `40 × 3 = 120` `R01..R20` and `B01..B20` starter workspaces fail the hidden acceptance suite pre-fix/pre-refactor.
3. Empirical offline compile/check latency, LOC, and token counts across all `180` reference solutions (`bench/v05/results/baseline_corpus_metrics.{json,md}`).

Live frontier-model completions (`--agent-cmd`), `tsc --strict` typechecking (when `tsc` is installed), and binary `.slimerun` replay via `slime prove` execute in Phase B once `t-cli-unify` lands. Note that baseline Rust/TS oracles use compact 1–2 line formatting while Slime oracles are multi-line formatted; primary token comparisons use bytes/3.5 and lexical tokens. All `B01..B20/crash.slimerun.json` files contain strictly unspoiled runtime crash metadata captured by executing the starter against hidden inputs (no root-cause fix hints and no expected oracle assertions).
