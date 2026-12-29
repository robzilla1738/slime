# H05 evidence — Freeze Slime's own final exam

## Independent grading and the first docs-only score

**The first unedited attempt passed 181/200 (90.5%).** The same sealed
answers passed 185/200 (92.5%) against the corrected grader. Both runs
passed 36/40 Rust-shaped tasks. A35 requires 190 fresh passes plus all
200 references. **A35 remains open.** H05 freezes the exam and records
the first measurement before R19. D02 and Z01 still need to demonstrate
learnability with genuinely fresh authors and independent tests.

### What the reader could see

The initial stage used a fresh agent with separate history. An empty
directory outside the checkout received 200 sets of `TASK.md`,
`slime.toml` and `src/.keep`. Ten public language documents came from
`docs/spec`, `docs/v0.0.7-api-reference.md`, `docs/v0.0.7-tutorial.md`,
`docs/v0.0.8-semantics.md` and `docs/errors.md`. The agent received no
compiler, compiler output, grader, secret inputs or reference solutions.
The reader added exactly 200 `src/main.slime` files. I (larch) froze the
result before running either score, then staged byte-identical copies
of only the manifest and source for each answer. All packages and
grading logs remain outside this public change.

The root digests use `freeze_lib.root_hash` over sorted relative paths
and file SHA-256 values. Each answer path starts with its task ID.

| Material | SHA-256 |
|---|---|
| All 800 files under the completed reader stage | `dd80ee6393e5d9bde159da4324f3c7a6b10e164bcd6637c9820cc2471c621955` |
| 400 manifest and source files, checked before and after scoring | `2f9c9312622a813cfd2b18b3af3cee02ea764e73c57dfc9c40c317dd49d89b41` |
| First private freeze, local revision `87098f98` | `52329fbb4a556d4e411ca6a851703872ad66c9fa8c4a6d3293d52d61849193dd` |
| Corrected private freeze, local revision `da2ae841` | `e029a8a939a5cebf39181bf09e90bcb412190cd2e0912524ba1125e9ca0021a8` |
| Sealed challenge bundle, 10 files | `cf519390493104137c1168598acc653800b6c75c1cf009994bcda08e6cc6c6df` |
| Public freeze, `7296cc9fc08672af8699b3886623707c88d4cdc0`, 812 files | `f566b34dc9eefb86643d1cb731d559e5caa4feb45e734cde92b413dd89b4204b` |

### Corpus and controls

The earlier builder quill authored 400 public cases and 650 regression
cases already present in public history. None of the 650 count as
independently hidden. I authored the additional 608 cases from the
public specifications without consulting prior oracle or answer code.
Each task has at least three new inputs distinct from its prior cases.
The largest input in the added corpus is 8,256 bytes. In 140 tasks at
least one new input exceeds the previous 96-byte ceiling.

The sealed grader runs all 1,658 cases per engine when all answers
compile. A failed check counts as a failed task and prevents case execution
for that task. No attempt benefits from omitted tasks. Each reported case
requires agreement across VM, JIT and standalone native. The scorer checks
stdout bytes, return status, expected files and the original time, source,
binary, output and native peak RSS limits.

The original scorer accepted an absent independent set. The controls at
`b16ee822` failed before the new scorer and oracle checks. Two additional
review findings involved accepting a missing native RSS sample and reusing
an old staging directory. Tests at `fd996fb2` showed both failures and a
missing subset selector check. The repair at `2fa75eaa` requires new
directories, unique task IDs and a positive RSS measurement. All 17 tests
now pass. The first attempt already used new directories and had a positive
native RSS result for all 1,590 executed cases (1,632–2,000 KiB).

### Frozen scores and corrections

The first private reference run passed 185/200, including 36/40 Rust
shapes. Three references failed to compile. The reference author worked
in a public-only directory and received only task IDs and diagnostics.
An interim draft passed 194/200 on the original freeze. A further review
found six expectations inconsistent with their written contracts. Comparing
all task and case JSON values across freezes confirmed that only six
stdout expectations changed. Every input and limit stayed fixed.

- T012 and T093 compare the byte sequences of keys. A shorter prefix
  precedes a longer key. Sorting after appending the equals sign can
  reverse that order.
- In T071 a diagonal step changes the file by one and the rank by one.
  Red men decrease rank, black men increase rank and kings allow either
  sign. Enumerating all 64 destinations under those predicates exposed
  three inconsistent examples.
- In T104 the validity check consumes the enable latch even when the
  supplied address is invalid. A subsequent write requires a new enable.

The VM and JIT reject JSON mode before execution for exclusive byte
streams. Plain mode can also display a return value for a silent text
program. The intermediate plain-mode grader at `300638cb` passed
174/200 references. Its end-of-run manifest changed during repairs, so
that report is diagnostic only. The final protocol reads the structured
stdout field and negotiates raw bytes only on the compiler's explicit
pre-execution refusal. Both invocation times count. The public grader
also verifies the same root before and after scoring.

| Local revision and attempt | Tasks | Executed cases | Seconds | Private report SHA-256 |
|---|---:|---:|---:|---|
| `87098f98` original references | 185 | 1,608/1,632 | 247.88 | `021456b2d476025fbbb67c1025effae56b542b7c1306b305bc180c107798e0e1` |
| `87098f98` draft references | 194 | 1,643/1,658 | 252.23 | `7c37f827c90c8f5cb8984f7f8d3c9f688814d8c926a5239ca748446828c516a2` |
| `87098f98` first docs-only | 181 | 1,568/1,590 | 349.71 | `f6e7e71a35608a4a444203dde7ced56619dcb853cf4184720e99bccee020a3a7` |
| `da2ae841` corrected references | 200 | 1,658/1,658 | 272.21 | `65ed92715dca71af694a245c183efe29de3c98ee7daeb2a6bd2c960dd7f3929e` |
| `da2ae841` identical reader packages | 185 | 1,580/1,590 | 344.04 | `f6b3b15f8cd572f25556083410b23104c31839a2c02bc790fde407e283e0c618` |
| `8e4f57d5` public grader with sealed bundle, references | 200 | 1,658/1,658 | 287.07 | `a3aca3b43e33b475d4a75ff63d28f4cef96a37f4921a054a55d473c281d7d20d` |
| `8e4f57d5` public grader with sealed bundle, reader | 185 | 1,580/1,590 | 276.19 | `307b6f1322a063e3d0406d8d0257ecca6af97cb8f073a5798872279ab85ba0bb` |
| `7296cc9f` final references, independent run by alder | 200 | 1,658/1,658 | 241.20 | `0c0d00ffdcc6136f4ed2392d56f582e99dd58341acb440cf0a1fb47491968c3a` |
| `7296cc9f` final reader replay | 185 | 1,580/1,590 | 216.51 | `df59b5dc94996d06e4b9d53a214825633eee015201d8581a2e2d866ae3e26d31` |

The final reference run passed all 40 Rust shapes and all 4,974 engine
observations. The reported native peak RSS range was 1,648–2,480 KiB
with all 1,658 measurements present. The reader replay recorded all
1,590 measurements at 1,632–2,000 KiB. The failing task IDs remained
identical across all corrected grader versions. The grader also rejected
a missing sealed bundle, a substituted payload and an existing staging
directory. All private solution and test files stay on the grading host.

### Where fresh authors struggled

The corrected replay resolved T012, T016, T071 and T093 with no answer
changes. Eight tasks still failed at compile time. The remaining seven
ran successfully but printed the wrong result on all three engines.

| Observation | Tasks | Follow-up |
|---|---|---|
| E_COPY_NON_COPY on compiler-generated Table locals | T031, T044, T127 | Reduce ownership transfers and improve source attribution. |
| E0404 before the named loan is introduced | T042 | Investigate loop liveness before the first iteration. |
| E0407 and E_MOVE_OUT_OF_BORROW | T050, T078 | Document linear handle consumption and moving borrowed values. |
| E0301 shift amount must be u32 | T098, T124 | State the operand type next to the overflow rule in the numeric spec. |
| Output mismatch | T051, T090, T104, T115, T135, T167, T191 | Recheck edge conditions against independent examples. The reader saw the original T104 examples. |

One independent public reproduction is `2u64 << 1u64`. The compiler
expects a u32 amount. Another uses a binding that is sliced before an
iteration. The measured compiler diagnosed the later loop variable as
holding a loan at the earlier assignment.

```slime
pub fn main() {
    let mut rest = "a,b,c"
    if rest.starts_with("a,") {
        rest = rest[2usize..rest.len()].trim()
    }
    for part in rest.split(",") {
        println(part)
    }
}
```

### Replay on the grading host

The compiler was built with `cargo build --locked --release -p slime-cli`
at `fbac71b94e7f8a79539339dd2d9e815a55a4daa3` in 3m46s. Binary SHA-256
was `29cabda4c85606a4a8c66fc39a9bc4e011b4b7ca8a948be5de390ced33a9f780`.
The host was macOS 27.3.1 arm64 with Python 3.15.3. No cross-host or
Wasm result is claimed. A04 remains with the inherited everyday suite.
This order supplies the A35 baseline and records the A01 failures above.

The public freeze binds `CHALLENGE.json`. The grading host supplies the
separate bundle via `SLIME_EXAM_PRIVATE`, the compiled CLI via `SLIME`,
and an answer directory via `ANSWERS`. Use `exam/v010/reference` for
references. Solver packages and raw reports stay on the grading host.

```sh
python3 -B exam/v010/tools/verify_freeze.py
python3 -B exam/v010/tools/test_challenge.py
python3 -B exam/v010/tools/check_exam.py
python3 -B exam/v010/tools/check_isolation.py
python3 -B exam/v010/tools/score.py --slime "$SLIME" --compiler-commit fbac71b9 \
  --answer-dir "$ANSWERS" --backends vm,jit,native --out "$PRIVATE_REPORT"
```

## Historical submission from quill

The record below concerns the original public reference-only submission.
Counts are corrected against its task and regression files.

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
| Public cases | 400 |
| Previously published regression cases | 650 (1,050 total checks) |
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
expected output from the 200 Python oracles. All 650 regression cases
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

### Limitations at the original submission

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

## Independent review by alder

I recommend accepting the H05 freeze and baseline. A35 remains open at
185/200 on replay, five below the fresh-solver minimum. The first
unmodified result remains 181/200. I relied on the recorded reader
stage and answer digests for those attempts. I did not open private
inputs or solver packages.

The detached public checkout at `7296cc9f` gave 200/200 references on
each of VM, JIT and native with compiler `fbac71b9`. All 1,658 cases
passed, including all 40 Rust shapes. The 241.2 s run recorded native
RSS for every case at 1,648–2,480 KiB. The SHA-256 of the public log
was `d3f968f8227be0d5917ec1fae4b6269eb56e63697231a092fd96795c5efa8295`.
The private report digest appears in the results table above.

Submission `dd09402a1d3d2e251cd016e320e4dbf837093db9` adds only evidence.
I repeated the freeze, structure, isolation, 17 challenge controls and
the following independent checks there. All passed. The simulated
merge with `0c2c873e` was clean.

```sh
python3 -B docs/v0.1.0/evidence/orders/H05/review.py "$SLIME" fbac71b9
```

Before reading the submitted tests I selected an incorrect answer and
an answer one byte over the source limit. Both must fail without reading
any private case. The checks also require rejection of a missing bundle,
a mixed known and unknown selection, duplicate IDs and a previously
populated staging directory. The earlier grader reused that directory,
accepted duplicate IDs and could accept a missing native RSS observation.
The final grader rejects all three.
