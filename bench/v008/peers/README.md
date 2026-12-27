# Native Dispatch comparison

Run the matched C ABI correctness check from the repository root with a
release Slime CLI, Python 3.11+, Rust with edition 2024 support and Clang 23.

```fish
python3 -B bench/v008/peers/dispatch.py --slime target/release/slime --out target/dispatch-peer
python3 -B bench/v008/peers/dispatch.py --slime target/release/slime --out target/dispatch-peer --verify
python3 -B bench/v008/peers/controls.py --slime target/release/slime --out target/dispatch-peer
```

The [C caller](driver.c) is compiled once against the generated Slime header.
It links separately to the [Slime package](../../../packages/dispatch_score/src/lib.slime)
and the [Rust reference](dispatch.rs). Each performs two calls per point,
`score` then `best`. Both use release optimization without cross-language
inlining. The clock covers those calls and the loop. Data loading and
printing are outside the timed region.

Each executable must reproduce the exact distance and ID from the
[independent reference](../oracle/dispatch.py). A legitimate winner with ID
zero differs from an empty result. Nine small checks cover empty inputs,
ties in both orders, exclusion, radius boundaries and coordinate extremes.
Then 100 searches use 100,003 points and 16 repeating queries. The pinned
input digest prevents shortening the test or substituting a smaller dataset.
The order is Slime, Rust, Rust, Slime. A missing or extra response fails.

The output directory contains the exact inputs and binaries. `results.json`
records hashes, versions, commands, expected answers and each observation.
Verification regenerates the pinned fixture, checks the build commands,
host platform and tool versions, and recomputes hashes for the compiler,
sources, package manifest and lockfile, input, generated header, link inputs
and executables. It runs the three tools with `--version` and never executes
either peer. Use a trusted Slime CLI and the matching build environment.

Command paths use `$SLIME` and `$OUT` for the selected CLI and output
directory. Hash labels are independent of their location. The controls
copy a complete evidence directory, verify it under its new path, then
check that missing metadata, changed commands, a modified Rust object or
a modified Slime static library each fail verification. Earlier reports
with absolute paths lack the new evidence. Generate a fresh run in a new
directory to upgrade.

The checks use synthetic data. Raw elapsed times help diagnose stalls.
These four invocations cannot establish a speed ranking. A performance
comparison needs quiet hosts, independent review, paired runs with uncertainty
and an idiomatic whole-loop implementation for each language. The ABI incurs
per-point overhead, excludes browser and GPU work and says nothing about
server durability. Blood and the other roadmap peers remain unmeasured here.
