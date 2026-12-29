# slime-fuzz

Typed whole-program generator, independent oracle, automatic shrinker and
planted-fault harness for Slime v0.1.0 order **H07**.

The generator emits complete typed Slime programs with `main` and an exported
`probe`, using ownership, views, closures, generics, traits, collections,
text, tasks, effects, numbers and GPU kernels. Every generated program carries
an independent Rust oracle. Each positive program is checked for exact stdout
on VM, Cranelift JIT, native LLVM and Wasm, plus the GPU oracle simulator and
the four-shader build. A second mode plants one ownership error and expects the
exact diagnostic code and line from both `slime check` and the refusal on the
run path. A third mode plans one runtime `BOUNDS` trap and expects the same
named trap on every runtime backend.

## Layout

| Path | Role |
| --- | --- |
| `src/rng.rs` | Deterministic splitmix64 PRNG |
| `src/model.rs` | Section model, oracle expectations, H04-aligned feature inventory (76 rows) |
| `src/num.rs` | Typed numeric/float expression AST and independent Rust evaluator |
| `src/generate.rs` | Whole-program, rejection and planned-trap generators |
| `src/runner.rs` | Backend runner (`vm`, `jit`, `native`, `wasm`, `gpu-oracle`, `check`) |
| `src/shrink.rs` | Section delta-debugging shrinker plus generic line shrinker |
| `src/faults.rs` | Planted-fault campaign runner |
| `tools/fault_inject.py` | Builds one runtime-selectable instrumented `slime` binary with 228 planted pass faults |
| `tests/fuzz_suite.rs` | Feature coverage, determinism, reject/trap, shrink and report tests |

## Commands

Run from the repository root with the workspace toolchain:

```sh
cargo run -p slime-fuzz -- generate --seed 42 --count 2 --out "$TMPDIR/slime-fuzz-gen"
cargo run -p slime-fuzz -- check --slime target/debug/slime \
  --dir "$TMPDIR/slime-fuzz-check" --seed 42 --count 1 \
  --engines vm,jit,native,wasm,gpu-oracle
cargo run -p slime-fuzz -- check --slime target/debug/slime \
  --dir "$TMPDIR/slime-fuzz-reject" --seed 1 --count 8 --mode reject
cargo run -p slime-fuzz -- check --slime target/debug/slime \
  --dir "$TMPDIR/slime-fuzz-trap" --seed 1 --count 1 --mode trap
cargo run -p slime-fuzz -- features --seed 42 --count 1
cargo run -p slime-fuzz -- shrink --slime target/debug/slime \
  --file "$TMPDIR/slime-fuzz-gen/positive_42.slime" --seed 42 --id 42
```

Planted-fault campaign:

```sh
python3 crates/slime-fuzz/tools/fault_inject.py --repo . \
  --catalog "$TMPDIR/slime-fuzz-fault/faults.json" \
  --copy-binary "$TMPDIR/slime-fuzz-fault/slime-fault"
cargo run -p slime-fuzz -- faults \
  --fault-bin "$TMPDIR/slime-fuzz-fault/slime-fault" \
  --catalog "$TMPDIR/slime-fuzz-fault/faults.json" \
  --dir "$TMPDIR/slime-fuzz-fault-run" --seed 20261228 \
  --report "$TMPDIR/slime-fuzz-fault-run/report.json" \
  --tsv "$TMPDIR/slime-fuzz-fault-run/report.tsv"
```

`fault_inject.py` patches compiler sources in place, builds `slime-cli`, copies
the resulting binary and always restores the original sources in a `finally`
block. Each fault is selected one at a time through `SLIME_FUZZ_FAULT=<id>`, so
one instrumented build measures all 228 planted faults. The harness routes each
pass to the observing oracle: VM for parser/HIR/checker/lowering/MIR/VM faults,
reject and trap modes for checker/diagnostics faults, JIT for Cranelift, native
LLVM for LLVM emission and the GPU oracle plus four-shader build for GPU faults.
Faults in `syntax`, `hir`, `checker`, `diagnostics`, `lower`, `mir`, `vm`,
`cranelift`, `llvm` and `gpu` are included.

## Oracle independence

The Rust oracle is computed from the generator's typed model before any Slime
process runs: operand values and results come from explicit Rust operations on
`i32`/`i64`/`u32`/`u64`/`f32`/`f64` bit patterns, collection models simulate
the emitted operation sequences, and the stdout lines plus exported `probe`
checksum are folded independently (`fold_values`). Generated programs never
embed their expected answers except the single GPU map test assertion whose
constant is computed by the same Rust oracle.
