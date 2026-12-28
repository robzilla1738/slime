# Exact floating-point differential checks

From the repository root with Python 3.10+, Clang, Node and the native Slime toolchain, pick a fresh output directory.

```fish
python3 bench/v008/conformance/float_oracle.py target/debug/slime target/float-01
python3 bench/v008/conformance/float_audit.py target/debug/slime target/float-01
```

The [runner](float_oracle.py) exports 75 probes per width. Each probe
recovers its first operand using a runtime argument and returns every result
bit through a `u64` ABI. The C caller prints unsigned integers and the Wasm
caller converts signed i64 results to unsigned BigInt before serialization.
Read the JSON with an integer-preserving parser to avoid losing low bits.

Each width has 15 fixed answers, 48 generated arithmetic cases with varied
signs, exponents and mantissas, and 12 generated cancellation cases. One
Slime module supplies all 150 functions. The total is 600 backend calls.
The deterministic generator uses seed `0x008f6401`. It compares the VM and
JIT with release C-object and WebAssembly builds against the same independent
Python oracle. The oracle decodes finite operands to rational numbers and
rounds after each operation to the nearest representable value with ties
to even. It handles signed zero explicitly, including negative underflow
and division by negative zero. Overflow to infinity is covered. NaN payload
propagation, fast math, and GPU execution are outside this suite.

The [audit](float_audit.py) rechecks artifact hashes, regenerates the source
and oracle, verifies ordered observations and exercises 15 controls. It flips
the low bit and each width's sign bit for individual backends and for all
four together. An incorrect unanimous result must fail. An audit checks
retained evidence and does not rerun the compiler.
