# Slime conformance table

One table says what works where.

`conformance/table.toml` is the single source of truth. It has:

- one row per language feature (`kind = "feature"`), and
- one row per library operation (`kind = "library"`): every capability/handle
  operation in `contracts/v007_ops.toml#ops` and every concrete built-in method,
  static, constructor or free function expanded from `contracts/v007_ops.toml#builtins`.

The table has one column per execution backend: `vm`, `jit`, `native`, `wasm`.
Each cell names a runnable Slime program under `conformance/cases/` and is
marked only one of:

- `works` — the program is checked and runs successfully on that backend, or
- `refused:E<code>` — the compiler refuses the program with that diagnostic code,
  or
- `refused:TRAP_<n>` — execution stops with the standardized runtime trap code
  `<n>` from `docs/spec/02-memory-and-tables.md` (for example trap `14`,
  `MISSING_CAPABILITY`, when the backend has no provider for the operation's
  capability, such as `Tls`/`Ws` in the VM/JIT memory sandbox or standalone
  Wasm, or `Gpu` outside a GPU host).

`refused:E_JIT_SHARED_LIBRARY` records the current raw Cranelift JIT refusal for
a standalone module that declares an `extern "c"` symbol without a shared
library path; it is tracked as a recorded gap.

Each row lists the spec rules (`docs/spec/*.md` headings, identified as
`NN#section`) it covers. Every spec rule must link to at least one row. The
generated documents are:

- [`TABLE.md`](TABLE.md) — all rows and cells as a Markdown table,
- [`SPEC_RULES.md`](SPEC_RULES.md) — every spec rule and the rows linked to it.

Regenerate both with `python3 conformance/verify.py --write-docs` after editing
`table.toml`. Verification fails when either document is stale.

## Verify

Build a Slime CLI first (`cargo build --locked --release -p slime-cli`), then
run every cell on every backend:

```sh
python3 conformance/verify.py --slime target/release/slime --jobs 8
```

The verifier:

1. validates the schema, unique ids, cell shape, existing programs, spec-rule
   coverage, generated docs, contract coverage (every op and every expanded
   built-in has exactly one row) and gap owners;
2. runs each cell with `slime check` first;
3. then runs the program on the named backend:
   - `vm` and `jit`: `slime run --backend vm|jit --no-record --io-mode memory`
     with `SLIME_DESKTOP_HEADLESS=1`,
   - `native`: `slime run --backend native --no-record` with a temporary
     `--grant-fs` root, `--grant-db :memory:`, `--grant-net loopback` and
     `SLIME_DESKTOP_HEADLESS=1`,
   - `wasm`: `slime build --target web --release` then
     `node conformance/wasm_runner.mjs <module>.wasm main`;
   Every invocation runs in a temporary directory seeded with the fixture files
   in `cases/fixtures/` (the test certificate and key used by TLS cells);
4. compares the observed result with the cell's declared status and exits
   nonzero on any disagreement.

Validation also applies static source guards to every cell program:

- no `if false` or `while false` dead branch may hide the operation;
- a library cell must have a non-empty `main` and must reachably invoke the
  exact operation named by its contract entry (`contract_key`); for capability
  and handle operations (`op.*`) the call must also match the contract argument
  count;
- calling a different method (`text_width` instead of the contract's
  `measure_text`) or an unreachable helper does not satisfy the guard.

`conformance/test_verify.py` contains failing and passing controls for these
guards (`python3 conformance/test_verify.py`).

`--row PATTERN` and `--kind feature|library` narrow a run for development.
`--validate-only` checks the table without running a compiler.

When an intentional change moves cells, record the new observed statuses, gaps
and regenerated docs with:

```sh
python3 conformance/verify.py --slime target/release/slime --update
```

`--update` records every cell where `slime check` passes and building or
running fails with a compile/codegen error or a failed program assertion
(`TRAP_6`) as a `[[gaps]]` entry with an owner (`V01` by default, preserving an
earlier owner and reason while the observed status still matches). Documented
runtime refusal traps (`TRAP_14`, `TRAP_5`) remain ordinary `refused:TRAP_<n>`
cells. `--update` never invents a `works` status: it records what the compiler
did.

## Layout

| Path | Purpose |
| --- | --- |
| `table.toml` | Authoritative table, schema `slime-conformance-table/1` |
| `cases/feature/` | Language feature programs, including negative refusal fixtures |
| `cases/op/` | Capability/handle operation programs from `contracts/v007_ops.toml#ops` |
| `cases/library/` | Built-in operation programs expanded from `contracts/v007_ops.toml#builtins` |
| `verify.py` | Validator, runner, gap recorder and docs generator |
| `cases/fixtures/` | Test certificate/key copied into each cell work directory |
| `wasm_runner.mjs` | Node runner for one exported Wasm entry |
| `test_verify.py` | Failing/passing controls for the static guards |
| `TABLE.md`, `SPEC_RULES.md` | Generated documentation; do not edit by hand |

## Adding or changing an entry

1. Add or update the program under `cases/`.
2. Add the row in `table.toml` (or update the existing row) with `spec` links
   and one cell per backend.
3. Run `--validate-only`, then `--update` if statuses changed, then the normal
   verification run.
4. Run `--write-docs` (already done by `--update`) and commit the table, cases
   and generated documents together.

Contract-backed rows are validated against `contracts/v007_ops.toml`: adding an
operation to that contract without a conformance row fails validation. If a
built-in contract row uses `{R}` receivers, the table has one row per expanded
concrete receiver.

## Non-goals and known limits

The cell runner proves that each listed program is accepted or refused by each
engine and that its assertions hold on success. It does not replace the wider
100,000-program A03 campaigns in `bench/v008/conformance`, the frozen A04 exam,
or physical GPU/desktop/device qualification recorded in the scorecard platform
table. The `native` cell runner compiles one program per invocation; it is a
conformance judge, not a performance benchmark.
