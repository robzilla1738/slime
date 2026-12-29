# Slime v0.1.0 final exam (H05)

This directory is Slime's own frozen 200-program final exam. It is the exam
referred to by work order H05 and scorecard row A35. It is independent of
`bench/v009/everyday` (the earlier 40-program everyday exam, preserved
unchanged) and of every outside benchmark.

## What is frozen

| Property | Count / rule |
| --- | ---: |
| Tasks | 200 (`T001`..`T200`) |
| Categories | 8 x 25: `tools`, `servers`, `games`, `kernels`, `device_drivers`, `apps`, `data_jobs`, `models` |
| Common Rust program shapes | exactly 40 (`rust_shape: true`, 5 per category) |
| Public cases per task | at least 2 (inputs with exact expected stdout and exit) |
| Independent hidden cases | 608 in the separately held grading bundle, at least 3 per task |
| Previously published regression cases | 650 in `hidden/Txxx.json` |
| Reference answers | 200 Slime packages under `reference/Txxx/` |
| Independent hidden-test oracles | Python 3 generators held in the grading bundle |
| Content hash freeze | `FREEZE.json` (SHA-256 per file plus `root_sha256`) |

Each task is a self-contained Slime package contract (`slime.toml` with
`edition = "0.5"`, entry `src/main.slime`). It is written from the prompt and
public cases only; a fresh agent sees `TASK.md` plus `slime.toml`, never the
hidden tests or reference answers. Every task specifies inputs, expected
outputs, and limits on time, memory, binary/source/output size:

- `time_ms`: 1500 ms (tools), 2000-3000 ms (other categories), measured outside
  the process on VM, JIT and standalone native release runs.
- `memory_mib`: 16 MiB (tools, kernels, device drivers), 32 MiB (games,
  servers), 64 MiB (apps, data jobs, models), measured as peak RSS of the
  standalone native executable. An absent or zero measurement fails grading.
  The 64 MiB cap preserves the stricter A08 cap.
- `binary_bytes`: 300,000 B for tools (stricter than the inherited
  standalone native target) and 1,000,000 B (`< 1,000,000 B` decimal) for all
  other categories, preserving the inherited A15 standalone limit.
- `source_bytes`: 24-40 KiB per answer package; `stdout_bytes`: 64 KiB.

Hidden cases include boundary values, negative values, empty/malformed input
where the contract defines an error result, and varied inputs distinct from the
public examples. Every expected output was produced by the independent Python
oracle in `hidden/oracles.py`, not by running the Slime reference answer.

## Layout

```
exam/v010/
  tasks/Txxx_slug.json      public prompt, capabilities, limits, public cases
  hidden/Txxx.json          original published regression examples
  hidden/oracles.py         original regression oracles
  CHALLENGE.json            SHA-256 commitment to the private grading bundle
  reference/Txxx/           200 Slime reference answer packages
  tools/stage.py            stage a public-only solver workspace for one task
  tools/score.py            enforce freeze and score answers on VM/JIT/native
  tools/freeze.py           write FREEZE.json
  tools/verify_freeze.py    verify the frozen tree
  tools/check_exam.py       structural checks for counts, limits and separation
  tools/check_isolation.py  verify staged workspaces expose no hidden material
  README.md
```

## Rules

- **Never edit a frozen file.** After `FREEZE.json` exists, `verify_freeze.py`
  fails on any changed, removed, or extra file. A deliberate change needs a new
  freeze commit and a new root hash recorded in the order evidence.
- **Hidden material stays out of implementation workspaces.** `stage.py` writes
  only `TASK.md`, `slime.toml` and `src/.keep`; `check_isolation.py` verifies
  this for all 200 tasks. Keep the grader checkout, sealed cases, reader
  answers and raw reports separate from all implementation workspaces.
- **Scoring checks all legal engines.** VM, JIT and standalone native release
  are scored separately; an answer passes only when all three return exact
  expected stdout/exit and satisfy the time, memory, size and output limits.
  The scorer records the compiler commit, compiler binary SHA-256, version and
  host alongside raw per-case timings and results.
- **Questions are our own.** The 40 `rust_shape` tasks name a common Rust
  program shape (for example HashMap word counts, CSV readers, a TCP server,
  game loops, allocators, linear algebra kernels) and are original Slime
  task contracts, not copies of external benchmark suites.

## Commands

Anyone can verify the public tree and its commitment to the sealed cases
with `python3 -B exam/v010/tools/verify_freeze.py`. Use `stage.py` from the
grader checkout to export a public workspace into a new directory. Provide the solver only that
workspace and the language documentation.

On the grading host set `SLIME_EXAM_PRIVATE` to the external bundle directory
containing the frozen cases and their Python generators. Structural tests
recompute the entire bundle. Scoring reads only the verified cases. Missing
or changed bundles prevent scoring. Keep raw reports private. The grader
verifies the public root and sealed commitment before and after the run.

```sh
# Structural checks and hash verification
python3 -B exam/v010/tools/test_challenge.py
python3 -B exam/v010/tools/check_isolation.py
python3 -B exam/v010/tools/check_exam.py
python3 -B exam/v010/tools/verify_freeze.py

# Stage a fresh solver workspace (contains only public task material)
python3 -B exam/v010/tools/stage.py --task T001 --out /tmp/T001-work

# Score the 200 reference answers on VM, JIT and native
python3 -B exam/v010/tools/score.py \
  --slime target/release/slime \
  --answer-dir exam/v010/reference \
  --backends vm,jit,native \
  --out target/exam-v010-score.json
```

## Provenance and open measurements

`quill` wrote the 200 questions, 400 public examples, 200 reference answers
and 650 original regression cases. A second agent, `larch`, wrote the 608
additional cases from the public contracts without consulting the reference
answers or previous oracle implementations. Each new input differs from
every prior input for that task. The scorer runs all three sets, totaling
1,658 cases per backend. The checker recomputes the independent corpus
and verifies stdout, exit status and filesystem expectations. The 650
previously published examples remain regression checks. Only the 608
independent cases count as hidden tests.

Keep the first docs-only attempt and its original score together in the
order evidence. This later candidate includes revised references and six corrected stdout
expectations. Keys sort before adding the equals sign in T012 and T093.
In T071 men advance by rank and kings can move in both directions.
In T104 the validity check consumes the write-enable latch. All original
inputs and limits remain in force. On VM and JIT the scorer uses the
structured stdout field, which distinguishes silent programs from their
printed return value. When the compiler detects `Stdio.write_bytes` and
refuses structured output before execution, the scorer uses the raw stream
and counts both the preflight and execution times. Native uses raw output.

Fresh answer authors receive only the public stage and language documentation.
Use `--compiler-commit` with the build revision when it differs from the exam
checkout. Record the reference score and the docs-only score separately in
`docs/v0.1.0/evidence/orders/H05/README.md`. A35 requires all 200 reference
answers and at least 95% of the fresh answers to pass. The raised target is
all 200 fresh answers.
