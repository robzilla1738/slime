# Receiver coverage and concurrent SQLite startup

## Reproducing the review

The independent case from `a271b05a` is included as `25babe41`.
The original verifier accepted all five substitutions of `"abc".len()`
for other receivers. The extra controls in `8adb2bcb` found six more
false positives involving shared operation names or a correct operation
reached only through conditional control flow.

The compiler audit identified 56 library programs that called the right
method on the wrong receiver. The checker visits the HIR for each source
file, excluding methods in embedded standard-library files. It reports
the method token's byte offset and receiver type to the Python verifier.
The verifier converts byte positions to character indices and checks
receiver, method, arity for contract operations, and unconditional
reachability on the same call. The Desktop contract's `Window` denotes
the `DesktopWindow` handle.

| Program group | Corrections in 3d679af4 |
| --- | ---: |
| String methods and String.from_utf8 | 31 |
| Slices | 12 |
| Integer conversions | 8 |
| Three- and four-component vectors | 4 |
| ByteSpan.new | 1 |

The guard in `acab2c96` caught all 56 original substitutions. The
corrected cases passed 224 backend checks, including nonzero third
and fourth vector components. All 29 verifier tests and all 12 mutation
controls passed. The schema, rows, public contract and all expected
backend statuses are unchanged.

## SQLite helper

An [earlier Linux run](https://github.com/robzilla1738/slime/actions/runs/52523059180/job/162497102366)
passed 4,191 cells and failed `library.op.301` on VM with assertion
trap 6. The identical source in `library.op.302` passed. The original
log did not identify which SQLite operation failed.

The cold-cache regression in `6d7bfdbe` reproduced two Clang processes
building the same helper. Concurrent VM and JIT startups wrote identical
C paths without coordination, allowing one compiler's input to be
truncated while it was reading. The original Linux trace alone cannot
establish the precise interleaving.

Commit `992aa69b` holds an exclusive lock for that content key from
source preparation until publication. It checks the published binary
again under the lock and propagates a failed publication. A VM run, a
simultaneous JIT run and a subsequent VM run all passed with a single
invocation of real Clang. The regression on the previous release CLI
recorded two invocations. No backend was muted or downgraded.

## Reproduction

Run in a clean checkout with the locked dependencies cached.

```sh
cargo build --release --offline --locked -p slime-cli --bin slime
cargo clippy --locked --offline -p slime-check --example conformance_receivers --no-deps -- -D warnings
cargo test --offline --locked -p slime-cli --test h04_db_first_use
python3 -B -m unittest discover -s conformance -p 'test_*.py'
python3 -B conformance/test_mutations.py --slime target/release/slime
node tools/ci_result.mjs run --job linux --label conformance -- \
    python3 -B conformance/verify.py --slime target/release/slime --report-gates --jobs 1
```

On macOS ARM64 the release build at
`992aa69bedf9e457bda650839f6ca0b9432749cf` took 63.57 seconds.
The executable SHA-256 was
`150a64bc38840f14586b3c90fb63b3024ea900b7ee6884067bf13561c1a75759`.
Locally the SQLite regression was compiled with `rustc --test` and
`CARGO_BIN_EXE_slime` set to the release CLI for each comparison.
The CI test uses Cargo's test binary path.

The complete one-worker rerun on that release compiler took 1,299.17 s.
The CI gate wrapper received 4,192 unique passing lines and zero failures.
The table records 3,856 working cells and 336 expected refusals.
All 12 existing owner-tracked gaps remain visible. The full log SHA-256
is `6640b8befd9e0006cf25ffe66fef87e5a89a29afde52fa5c22941440c95ba0a2`.
Both cold and warm-cache paths have separate controls above.
