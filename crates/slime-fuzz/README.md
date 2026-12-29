# slime-fuzz

Generate typed Slime programs with a deterministic seed. Each positive program
has a `main` and an exported `probe`. The generator computes expected results
in Rust before starting Slime. VM, JIT and native compare exact stdout. Node
instantiates the Wasm artifact and checks the exported checksum. GPU checks run
the simulator and require WGSL, MSL, SPIR-V and HLSL artifacts.

## Run from the repository root

```sh
cargo build --locked --release -p slime-cli -p slime-fuzz
target/release/slime-fuzz generate --seed 42 --count 2 --out target/examples
target/release/slime-fuzz check --slime target/release/slime \
  --dir target/positive --seed 42 --count 2
target/release/slime-fuzz check --slime target/release/slime \
  --dir target/ownership --seed 1 --count 11 --mode ownership
target/release/slime-fuzz check --slime target/release/slime \
  --dir target/reject --seed 1 --count 18 --mode reject
target/release/slime-fuzz check --slime target/release/slime \
  --dir target/trap --seed 1 --mode trap
```

`ownership` plants one ownership error. `reject` also covers allocation, GPU,
effect and type errors. Each rejection must match the expected diagnostics and
line numbers. `trap` requires an out-of-bounds trap on VM, JIT and native.

When a campaign fails, `check` keeps the input and tries smaller sets of
sections in a separate directory. Each attempt recomputes its oracle and must
preserve the failing engine, program mode and failure class. The runner saves
a reproducible failure beside the original as `*.shrunk.slime` with its
`*.shrunk.expected` answer. Replay an individual generated positive failure
with `shrink --file PATH --seed SEED --id ID --slime CLI`.

## Feature coverage

Supply the H04 table from its checkout. The source inventory alone only
counts markers actually present in emitted programs, including each negative
row's expected error code. Supply `--slime` and `--dir` to require all generated
programs and extra fixtures to pass their oracles before reporting coverage.

```sh
target/release/slime-fuzz features --seed 20261228 --table conformance/table.toml \
  --slime target/release/slime --dir target/features
```

The 70 feature rows are compared by canonical ID. The separate library-row
count reports linked cases and substring hits. A substring hit alone cannot
establish a library operation's behavior. H04 owns execution of those cells.

## Compiler mutation campaign

```sh
python3 -B crates/slime-fuzz/tools/test_fault_catalog.py
python3 -B crates/slime-fuzz/tools/fault_inject.py --repo . --release \
  --catalog target/mutations.json --copy-binary target/mutant
target/release/slime-fuzz faults --fault-bin target/mutant \
  --catalog target/mutations.json --dir target/campaign --seed 20261228 \
  --report target/campaign/results.json --tsv target/campaign/results.tsv
```

The Python driver copies tracked working sources into a fresh directory under
`target/` and patches the copy. Cargo outputs stay under `target/fault-build`.
The instrumented compiler selects one fault per invocation using
`SLIME_FUZZ_FAULT`. Use `--only F001` to reproduce one catalog entry. The
runner tests all unmutated routes first. The full campaign returns an error
if any of ten passes has fewer than 200 cases or detects less than 95%.

The first 228 historical faults keep their IDs. The additional suites change
binary operators in the parser and HIR, swap builtin checker types, substitute
diagnostic codes and corrupt one sign, magnitude, exponent or significand bit
in lowering, MIR, VM, JIT and LLVM separately. GPU mutations change the Naga
operator for a generated compute shader. The runner compares emitted WGSL to
two identical unmutated builds. This checks shader emission independently of
device execution. The GPU simulator and four-format artifact checks still run
on the full program.

To test the Rust harness against a specific compiler binary, set
`SLIME_FUZZ_CLI` before `cargo test --locked -p slime-fuzz`. Otherwise the
compiler-backed tests resolve or build the local CLI.
