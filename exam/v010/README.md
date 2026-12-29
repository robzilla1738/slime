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
| Hidden cases per task | at least 3, in separate `hidden/Txxx.json` files |
| Reference answers | 200 Slime packages under `reference/Txxx/` |
| Independent hidden-test oracles | `hidden/oracles.py` (Python 3, independent of the Slime answers) |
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
  standalone native executable. The 64 MiB cap preserves the stricter A08 cap.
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
  hidden/Txxx.json          hidden inputs and independently computed outputs
  hidden/oracles.py         independent Python 3 oracle implementations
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
  this for all 200 tasks. `score.py` reads `hidden/` only from this directory.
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

```sh
# Structural checks and hash verification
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

Tasks, prompts, public cases, limits and reference answers were written by the
H05 builder (`quill`) using only public Slime documentation/specification and
the compiler's public CLI. Hidden expected outputs were computed independently
in Python from the same task contracts, and hidden files are never staged into
a solver workspace. Two things in H05's proof are deliberately not claimed as
measured here: (1) hidden tests were authored by the same builder in separate
independent Python oracles rather than by a second agent, and (2) the
fresh-agent learnability score (A35's "at least 95% solved by fresh agents who
have only the docs") requires fresh agents and is not measured by this single
builder. The first honest score on this candidate is the reference-answer
score recorded in `docs/v0.1.0/evidence/orders/H05/README.md`, linked to the
exact compiler commit and binary hash.
