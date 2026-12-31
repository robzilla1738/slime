# 10. Five-user pilot kit and offline verification

> **Status:** ready to run — **human pilot completion remains OPEN** (`external: people — five pilot users`). Automated verification never substitutes for real first-time human participants.

## Target rubric

Five developers who have not authored Slime internals independently complete all four tasks offline using only `docs/book/`, `docs/book/offline-help.html`, `slime explain`, and `slime guide`:

| Task | Prompt given to participant | Pass condition |
| --- | --- | --- |
| **1. Build** | Create a new project with `slime new pilot_app --template app`, run it on VM and JIT. | Runs cleanly; outputs match across engines. |
| **2. Diagnose** | Break a file with `::`, missing `mut`, or missing `uses { Clock }`; recover using only `slime explain` and `offline-help.html`. | Diagnoses exact error code and repairs without external help. |
| **3. Test** | Add one unit test and one negative boundary check (e.g., invalid stride or empty input). | `slime test --offline` passes with both cases. |
| **4. Distribute** | Build a release binary or web Wasm bundle and inspect its size with `slime size`. | Valid artifact emitted; size reported cleanly. |

Target: **>= 90%** of chapter exercises completed without unscheduled help, and every undocumented recovery step hit during the session converted into a tested instruction in Chapter 9 + `tools/q05/verify_q05.py`.

## Session log template (copy per participant)

| Field | Value |
| --- | --- |
| Participant ID (anonymous) | `P1`..`P5` |
| Prior background | Rust / Blood / scripting / early-career |
| Host OS & CPU | macOS / Linux / Windows |
| Slime revision | `<git-rev>` |
| Task 1–4 pass/fail & minutes | Build: __ / Diagnose: __ / Test: __ / Distribute: __ |
| Stumbles or missing doc steps | (record verbatim; file tested follow-up in Chapter 9) |
| Phone layout check (`offline-help.html`) | Pass / Fail (device width) |

## Reproducing the automated documentation checks

```sh
python3 -B tools/spec_facts.py --check
python3 -B tools/gen_v007_api_docs.py --check
python3 -B tools/q05/build_offline_help.py --check
bash tools/check_docs_codeblocks.sh
python3 -B tools/q05/verify_q05.py
```
