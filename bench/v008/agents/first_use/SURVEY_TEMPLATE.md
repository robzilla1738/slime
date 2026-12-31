# T09 First-Use Developer Study — Facilitator & Participant Sheet

> **External check (`OWNER-LIST.md`):** Real human participants across Rust, Blood, and scripting backgrounds have **not** been recruited or run yet. Do **not** commit participant PII or invented results.

## Cohorts (Target per `A23`: >= 20 total first-time developers)

| Track | Background | Task Directory | Core Concepts |
| --- | --- | --- | --- |
| `rust_dev` | Rust | `bench/v008/agents/first_use/rust_dev/` | `@linear` must-consume handle, `Result` error flow, explicit `uses` |
| `blood_dev` | Blood | `bench/v008/agents/first_use/blood_dev/` | Lexical `with { Clock.Fixed(...) }` provider, capability propagation, `@linear` token |
| `scripting_dev` | Python/JS/Lua/etc. | `bench/v008/agents/first_use/scripting_dev/` | Explicit integer widths, `Option`/`Result` without null, strict collection/slice handling |

## Timed Steps (record minutes + pass/fail per participant)

1. **Create / open** the package using only public docs (`docs/v0.0.7-tutorial.md`, `docs/spec/`).
2. **One meaningful edit** implementing the task described in `TASK.md`.
3. **Run tests** via `slime test <dir> --offline`.
4. **Repair the diagnostic** surfaced by `slime check <dir> --grouped --json` without modifying `verify.slime`.
5. **Package / build** with `slime build <dir> --target native --release` (or `--target web` for offline export).

## Anonymized Result Row Schema (JSONL)

```json
{"participant_id":"P01","track":"rust_dev","created_ok":true,"edit_ok":true,"test_ok":true,"diag_repair_ok":true,"package_ok":true,"elapsed_s":0,"stuck_notes":""}
```
