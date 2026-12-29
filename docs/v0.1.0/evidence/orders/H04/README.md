# H04 · Keep one table of what works where

**Status:** submitted for independent review.

**Change commit:** `10841aa9d90e328c30821ba29e38b3634580bb2d`
(`Add one conformance table with a runnable cell per backend`)
**Base:** `v0.1.0/next` at `be386d0b9dade3ce6c16d885163c08ee14a66008`
**Branch:** `v0.1.0/work/H04-keep-one-table-of-what-works-where`

The evidence file is added in the commit immediately after the change commit
on the same branch.

## Machine and tools

- Apple M1 Pro, macOS Darwin 27.3.0 arm64
- `rustc 1.99.1`, `cargo 1.99.1`
- Homebrew clang 23.1.8 (LLVM/LLD 23 on `PATH`)
- Node v25.6.1, Python 3.14.6
- Release CLI built from the unmodified base source tree with:
  `cargo build --locked --release -p slime-cli --bin slime` (cold build 20m 13s,
  target directory on the shared SSD via `.swarm/env-ssd.sh`)
- CLI SHA-256: `c7bd3c4c37fdd5c8b262a0e8c006f08fcb52109f35882e1c7043f2b64764e317`

No Rust, runtime, contract or spec source was modified. Only `conformance/` and
this evidence file changed.

## Deliver

`conformance/table.toml` is the single table:

- `schema = "slime-conformance-table/1"`, backends `vm`, `jit`, `native`, `wasm`.
- **1,048 rows / 4,192 cells**: 70 language features, 97 capability/handle
  operations from `contracts/v007_ops.toml#ops`, and 881 concrete built-in
  operations expanded from `contracts/v007_ops.toml#builtins` (`{R}` receiver
  templates expand to one row per concrete receiver).
- Each cell has exactly `program` (a runnable program under
  `conformance/cases/`) and `status`; status is only `works`,
  `refused:E<code>` (compiler diagnostic) or `refused:TRAP_<n>` (standardized
  runtime trap code from `docs/spec/02-memory-and-tables.md`).
- Every one of the 77 spec rules (every heading in `docs/spec/*.md`, with
  escaped Markdown identifiers) links to at least one row; validation fails if
  any rule is unlinked or a link is unknown.
- Generated documentation from the table:
  - `conformance/TABLE.md` — all rows and cells, counts and gap table
  - `conformance/SPEC_RULES.md` — rule-to-row coverage index
  Regeneration is guarded: `verify.py --validate-only` fails on stale docs.

`conformance/verify.py` validates schema, unique ids, cell shape, programs, spec
coverage, contract coverage (every op and expanded built-in has exactly one
row), gap owners and generated docs, then runs every cell on every backend:

- check: `slime check <program>`
- `vm` / `jit`: `slime run --backend vm|jit --no-record` with explicit
  `--grant-fs <temp>`, `--grant-db :memory:`, `--grant-net loopback` and
  `SLIME_DESKTOP_HEADLESS=1`
- `native`: same grants with `--backend native`
- `wasm`: `slime build --target web --release` then
  `node conformance/wasm_runner.mjs <module>.wasm main` (with trap-code readback
  from `__slime_trap_code`)

Observed statuses from the final full run:

| Status | Cells |
| --- | ---: |
| `works` | 3,966 |
| `refused:TRAP_14` (MissingCapability on standalone Wasm) | 150 |
| `refused:E0315` | 20 |
| `refused:E0409` | 8 |
| `refused:E0310` | 8 |
| `refused:TRAP_6` | 5 |
| `refused:E0407`, `E_LINEAR_UNCONSUMED`, `E_ALLOC_IN_NO_ALLOC`, `E_GPU_DIVERGENT_BARRIER`, `E_GPU_BINDING_ALIAS`, `E0301`, `E0319`, `E0426` | 4 each |
| `refused:E0611`, `E_JIT_SHARED_LIBRARY`, `E_RELEASE_DEV_CAP` | 1 each |

## Proof commands and results

### Validation

```sh
python3 conformance/verify.py --validate-only
# validate: 0 error(s)   (exit 0)

python3 -m py_compile conformance/verify.py
node --check conformance/wasm_runner.mjs
# py-ok / js-ok
```

### Every cell runs on every backend (final normal verification)

```sh
python3 conformance/verify.py \
  --slime <release-cli> --jobs 12
```

Observed, exit 0:

```
Ran 4192 cells across 4 backends.
  ... status counts listed above ...
Conformance table verified.
real 220.06
user 402.35
sys 207.42
```

The full output log (small, kept outside Git) has SHA-256
`8e1da995ff18f91226034bdb6df2db5ddded871d8afb026297701ae340154047`.

The initial `--update --jobs 12` run found one spurious gap
(`feature.tasks_par_for` wasm `E0000`), two harness-side failures
(`Process.current_dir` on VM/JIT under `--io-mode memory`), three Input
example cells without a runnable entry, and `Process.exit` VM/JIT statuses
from the memory provider. Fixes were limited to the verifier harness (VM/JIT now
use the same explicit OS grants as native), a runnable `main` wrapper in the
three Input contract-example cases, and a re-run; no conformance instruction was
weakened. `feature.tasks_par_for` wasm then passed five repeated standalone
build/run checks and the final full run.

### Recorded gaps (12 cells; no unowned check-pass failure)

| Row | Backend | Observed | Owner | Reason |
| --- | --- | --- | --- | --- |
| `library.op.708` | native | `refused:TRAP_6` | X02 | headless native Desktop file dialog returns `IoError.Cancelled`; needs replay fixture to exercise `PickedFile` |
| `library.op.709` | native | `refused:TRAP_6` | X02 | same |
| `library.op.710` | native | `refused:TRAP_6` | X02 | same |
| `library.op.711` | native | `refused:TRAP_6` | X02 | same |
| `library.op.712` | native | `refused:TRAP_6` | X02 | same |
| `library.builtin.builtin.dbg.free` | wasm | `refused:E_RELEASE_DEV_CAP` | V01 | dev check passes; release web build rejects `dbg` |
| `feature.verify_std_verify` | wasm | `refused:E0611` | V01 | check passes; wasm ABI build rejects `Vec` in std.verify result |
| `feature.tooling_extern_c` | jit | `refused:E_JIT_SHARED_LIBRARY` | V01 | check passes; Cranelift JIT requires a shared library path for an `extern "c"` symbol |
| `library.op.408` | vm | `refused:E0426` | V01 | check passes; VM build refuses parked `recv_wait` |
| `library.op.408` | wasm | `refused:E0426` | V01 | check passes; Wasm build refuses parked `recv_wait` |
| `library.op.409` | vm | `refused:E0426` | V01 | check passes; VM build refuses parked `send_wait` |
| `library.op.409` | wasm | `refused:E0426` | V01 | check passes; Wasm build refuses parked `send_wait` |

### Failing and passing controls

All controls ran against the final files, then restored them; full log SHA-256
`55f297502f16f532ce6d1fdab6b2822e0d19e0bece2ef25a4e1f1e99c1b8a40c`.

1. **Failing program, declared `works`** — changed
   `cases/feature/lex_comments_whitespace.slime` assertion `== 42` to `== 43`:
   all four backends reported `MISMATCH ... declared works, observed
   refused:TRAP_6`; exit 1. Restored.
2. **Missing spec rule coverage** — removed rule `01#1.1` from its one row:
   `INVALID: spec rules without a row: 01#1.1`; exit 1. Restored.
3. **Missing library operation row** — dropped one built-in row:
   `INVALID: library operations without rows: builtin.builtin.fmt_into.free`;
   exit 1. Restored.
4. **Stale generated docs** — appended to `TABLE.md`:
   `INVALID: TABLE.md is stale; run verify.py --write-docs`; exit 1. Restored.
5. **Wrong declared status** — changed a `works` cell to `refused:E0310` and
   regenerated docs: `MISMATCH ... declared refused:E0310, observed works`;
   exit 1. Restored.
6. **Passing control** — normal verification of
   `feature.lex_comments_whitespace`: `Ran 4 cells across 4 backends. works: 4`,
   `Conformance table verified.`, exit 0.

Before this change `git cat-file -e HEAD^:conformance/table.toml` failed
(no single table existed), and e.g. `contracts/examples/pos_chan_wait.slime`
exited 0 from `slime check` but exited 1 from `slime build --target web --lib
--release` with `E0426`; that gap is now recorded as rows `library.op.408` and
`library.op.409` (wasm) with owner V01.

## Cost

- Change size: 1,054 files / ~5.5 MiB under `conformance/`; `table.toml` 21,959
  lines, generated `TABLE.md` 14,640 lines, 1,048 case programs.
- Verification cost: one full run = 4,192 cell executions in 220.06 s wall
  (402.35 s user, 207.42 s sys, 12 jobs), dominated by per-cell native LLVM and
  Wasm builds. No engine/runtime code changed, so there is no runtime
  performance or binary-size delta to compare.
- Cold CLI build cost is recorded above for build identity only.

## What is still not true

- **CI wiring is outside this claim.** The gate command is
  `python3 conformance/verify.py --slime target/release/slime`; adding it to
  `tools/ci.sh` was refused by the ledger because R01 currently holds
  `tools/ci.sh`. Until the CI owner adds it (or the H01 merge queue calls it),
  every cell runs when the verifier is invoked, not automatically on every
  push.
- **150 standalone-Wasm capability cells trap `TRAP_14`** (`MISSING_CAPABILITY`)
  after a passing check and build instead of being rejected by a check-time
  diagnostic. The contract calls many of these `diagnostic_unsupported` or
  `memory_only`; standalone Wasm has no host provider. They are recorded as
  `refused:TRAP_14`; V01/Wasm capability-provider work must turn the
  `diagnostic_unsupported` set into check-time error codes or provide the host
  route.
- **Desktop file dialogs on headless native** (`library.op.708`–`712`, five
  cells) return `IoError.Cancelled`, so the programs assert-fail with trap 6
  and are recorded as gaps owned by X02; a desktop replay fixture is needed to
  exercise `PickedFile` on native.
- **Check-time contract failures not in `gaps`** (the brief's gap count is for
  check-pass failures): `library.op.717` (`Window.draw_image`) fails
  `slime check` with `E0310` on all four backends because the compiler has no
  `DesktopWindow.draw_image` method; `library.builtin.Net.wait.cap` fails check
  with `E0315` on all four backends (the Net.wait contract example audit item
  belongs to R14); `library.op.408`/`409` have VM/Wasm `E0426` after passing
  check and are in the gap table.
- **Backends are the four executable engines** (`vm`, `jit`, `native`,
  `wasm`). There is no separate GPU device column in this table; GPU feature
  rows are checked and built through the web target, not executed on physical
  Metal/Vulkan/D3D12/WebGPU hardware. Physical device, browser, desktop and
  cross-platform qualification remain the platform-table evidence owned by
  other orders.
- **Spec rules are mapped at heading granularity** (all 77 `docs/spec`
  headings). Individual normative bullets inside a section are covered by the
  programs linked to that section but are not separately keyed.
- `bash tools/ci.sh` was not run: this change touches no Rust/runtime/test source,
  and `tools/ci.sh` requires the full workspace build and R01-owned gate file.
