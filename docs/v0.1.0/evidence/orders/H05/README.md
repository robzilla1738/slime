# H05 evidence — Freeze Slime's own final exam

- Order: H05
- Author: quill
- Base branch: `v0.1.0/integration` at `be386d0b9dade3ce6c16d885163c08ee14a66008`
- Work branch: `v0.1.0/work/H05-freeze-slime-s-own-final-exam`
- Exam freeze commit: `8f0767642e04c1a8661e1381c50fe308559ddc58`
- Evidence commit: the commit containing this README (parent/child chain on the work branch)
- Compiler build measured: base source `be386d0b9dade3ce6c16d885163c08ee14a66008`, release `slime` binary SHA-256 `4e531d7707e1550b1d0c1f1710492080a29df4e3a7dc7c83ad5db611630bd875`, version output `slime 0.0.10`
- Host: macOS 27.3 ARM64 (`macOS-27.3-arm64-arm-64bit-Mach-O`), Python 3.14.6, Rust 1.99.1, Clang/LLD 23.1.8, Node 25.6.1

## What was delivered

`exam/v010/` now contains a frozen, self-contained 200-program final exam:

| Item | Result |
| --- | ---: |
| Tasks (`T001`..`T200`) | 200 |
| Categories | 8 × 25: tools, servers, games, kernels, device_drivers, apps, data_jobs, models |
| Common Rust program shapes (`rust_shape: true`, 5 per category) | 40 |
| Public cases | 408 (≥ 2 per task) |
| Hidden cases | 642 (≥ 3 per task; 1,050 total public + hidden case checks) |
| Hidden case files, separate from public task metadata | 200 (`exam/v010/hidden/Txxx.json`) |
| Independent Python 3 hidden-output oracles | 1 file, 200 functions (`exam/v010/hidden/oracles.py`) |
| Reference Slime answer packages | 200 (`exam/v010/reference/Txxx/`) |
| Frozen files / total size | 809 frozen files (810 including `FREEZE.json`), 3.4 MiB |
| Freeze root SHA-256 | `7b93e04a2ed97575b00d24b44a792393029db721933b00bdee685dcf2b870074` |

Each task carries explicit inputs, exact expected outputs, and per-task limits on
time (`time_ms`: 1500 for tools, 2000–3000 for other categories), memory peak
RSS on native (`memory_mib`: 16 for tools/kernels/drivers, 32 for games/servers,
64 for apps/data/models), native binary size (`binary_bytes`: 300,000 for tools,
1,000,000 for others), source size (`source_bytes`: 24–40 KiB) and stdout size
(`stdout_bytes`: 64 KiB). The limits use the stricter inherited standalone
native target (A15) and tool target, and the 64 MiB RSS cap; nothing weaker was
substituted. `bench/v009/everyday` and all existing files are untouched.

Tools added under `exam/v010/tools/`: `stage.py` (public-only solver workspace),
`score.py` (freeze check + VM/JIT/native scoring + limits + build identity),
`freeze.py`, `verify_freeze.py`, `check_exam.py`, `check_isolation.py`.

## Commands and results

### Structural check and freeze

```sh
python3 -B exam/v010/tools/check_exam.py
python3 -B exam/v010/tools/check_exam.py   # after freeze
python3 -B exam/v010/tools/check_isolation.py
python3 -B exam/v010/tools/freeze.py
python3 -B exam/v010/tools/verify_freeze.py
```

Observed:

```text
OK: 200 tasks, 8 categories x 25, 40 rust_shape, 200 hidden sets, 200 reference answers
ISOLATION OK: staged 200 workspaces; top-level entries=['TASK.md', 'slime.toml', 'src/.keep']
wrote FREEZE.json root_sha256=7b93e04a2ed97575b00d24b44a792393029db721933b00bdee685dcf2b870074 files=809
FROZEN OK root_sha256=7b93e04a2ed97575b00d24b44a792393029db721933b00bdee685dcf2b870074 files=809
freeze: verified
OK: 200 tasks, 8 categories x 25, 40 rust_shape, 200 hidden sets, 200 reference answers
```

`check_exam.py` also imports `hidden/oracles.py` and recomputes every hidden
expected output from the 200 independent Python oracles; all 642 hidden cases
matched. `check_isolation.py` stages all 200 solver workspaces and verifies
each contains exactly `TASK.md`, `slime.toml`, `src/.keep`, and that `TASK.md`
equals the public task metadata render (no hidden/oracle/reference/freeze data).

### First honest score (reference answers) on this candidate

```sh
# Run in the worktree with the documented environment already sourced
# (sets PATH and CARGO_TARGET_DIR for the local SSD target cache).
python3 -B exam/v010/tools/score.py \
  --slime "$CARGO_TARGET_DIR/release/slime" \
  --answer-dir exam/v010/reference \
  --backends vm,jit,native \
  --out /tmp/exam-v010-score-final.json
```

Note: the scorer verified `FREEZE.json` before running, copied every answer to
a temp directory so frozen files were never mutated, and `verify_freeze.py`
still reported `FROZEN OK` after the run.

Observed summary:

```json
{
  "all_passed": true,
  "by_backend": {"jit": 200, "native": 200, "vm": 200},
  "by_category": {
    "apps": {"passed": 25, "total": 25},
    "data_jobs": {"passed": 25, "total": 25},
    "device_drivers": {"passed": 25, "total": 25},
    "games": {"passed": 25, "total": 25},
    "kernels": {"passed": 25, "total": 25},
    "models": {"passed": 25, "total": 25},
    "servers": {"passed": 25, "total": 25},
    "tools": {"passed": 25, "total": 25}
  },
  "cases_passed": 1050,
  "cases_total": 1050,
  "rust_shape_passed": 40,
  "rust_shape_total": 40,
  "tasks_check_failed": 0,
  "tasks_passed": 200,
  "tasks_total": 200
}
```

- Freeze verified during scoring: `root_sha256 = 7b93e04a2ed97575b00d24b44a792393029db721933b00bdee685dcf2b870074`.
- Exact build identity recorded in the score JSON: git commit
  `be386d0b9dade3ce6c16d885163c08ee14a66008`, binary SHA-256
  `4e531d7707e1550b1d0c1f1710492080a29df4e3a7dc7c83ad5db611630bd875`,
  version `slime 0.0.10`, host `macOS-27.3-arm64-arm-64bit-Mach-O`.
- Costs: score wall time 517.93 s; max native release binary 68,952 B (T050);
  max native peak RSS 2,288 KiB (T050); max single-case elapsed
  120.76 ms VM (T126), 742.00 ms JIT (T079), 170.56 ms native (T101). Every
  case is inside its task's time, memory, binary-size, source-size and
  stdout-size limits.
- Raw score JSON kept outside Git: 1,757,338 bytes, SHA-256
  `a06ab631429a190a3959245ba77dfc7f70134602e9c1b70bc290afe789fc9135`.
  Raw console log kept outside Git: SHA-256
  `87263a85c044022ec1be46233443409ae2cc2f56340c47506472ac7985775087`.

### Failing controls

1. **Tampered frozen tree must fail verification.** A copy of `exam/v010` with
   one byte appended to `tasks/T001_word_frequency_cli.json` gave
   `verify_ok=False`, errors
   `modified frozen file: tasks/T001_word_frequency_cli.json (frozen e824f7cb9814, now 119d2815a769)`
   and `root_sha256 does not match files on disk`.
2. **Planted wrong answer must fail scoring.** A copy of reference T001 with
   `println("total {total}")` changed to `println("total {total + 1}")` was
   scored with `--only T001 --backends vm`: exit status 1, output
   `[FAIL] T001 word_frequency_cli cases: public-1,public-2,hidden-1,hidden-2`.
   The frozen tree still verified afterwards.
3. **Hidden isolation control.** `check_isolation.py` confirmed no staged
   workspace contains hidden/oracle/reference/freeze files or data; staged
   files are only `TASK.md`, `slime.toml`, `src/.keep`.

### Passing controls

`verify_freeze.py` (before and after scoring), `check_exam.py` (structural
counts, limits, separation, independent-oracle reproduction of all hidden
outputs), `check_isolation.py`, and the full 200-task VM/JIT/native reference
scoring run above all pass. The frozen tree is unchanged by scoring.

## What is still not true / open

- **Hidden-test author independence is partial.** Hidden inputs/expected outputs
  and their independent Python oracles (`hidden/oracles.py`) were produced by
  the same builder (`quill`), not by a second agent. They are independent of
  the Slime reference answers and are kept out of staged solver workspaces, but
  H05's "hidden test set written by a different agent" is not literally
  satisfied by this single-builder run; independent agent review/authorship is
  needed to close that part.
- **Fresh-agent learnability score (A35) is not measured.** The 200/200 score
  above is the reference-answer score on candidate `be386d0b` (first honest
  score). The "at least 95% solved by fresh agents who have only the docs"
  measurement requires fresh agents/sessions and remains open; A35 is not
  claimed passed.
- **Single host for exam scoring.** Scoring ran on macOS ARM64 only; Linux
  x86-64 and other platforms are not measured for this exam here (R19 owns the
  full candidate matrix). VM, JIT and standalone native were compared; Wasm
  and GPU execution were not part of this exam scoring run.
- **R19 and review remain.** The exam is frozen by hash now, before R19
  acceptance, as required, but R19 is not accepted yet and this order awaits
  independent review. No merge, tag, release, publication or push to `main`
  was done.
