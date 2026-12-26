# Filtering sparse columns on Apple silicon

The native ARM64 speed build can decide which rows survive before it loads the whole row. This helps when many rows expire together. The [compiler](../../../../../crates/slime-llvm/src/retain_prefix.rs) accepts straight-line predicates with a known sequence of floating-point operations and no visible side effects beyond the row. It tracks old and new field values separately. A trap, an unsupported operation, a row needing destruction or a fast-math callback keeps the original implementation.

For each full group of 64 rows, the [column loop](../../../../../crates/slime-llvm/src/columns.rs) packs four vectors of comparison results into one mask.

* If all rows survive and no earlier row was dropped, run the original callback in place and write back only changed fields.
* If up to 16 rows survive, visit the set bits in order. Load each entire surviving row, run its callback and store all fields at or before its original position.
* Otherwise, resume the ordinary loop at the first untouched row. It also handles short tails. Once we switch, we stay there.

## Paired results on an M5 Max

Each run used 3,060 pairs across 17 input patterns. The [first run](paired.md) used the new compiler as the numerator. The [second run](reverse.md) swapped library order. The table below puts the new compiler in the numerator in both columns. Values below one favor the new compiler.

| W2 operation | First run | Reversed order |
|---|---:|---:|
| Filter, all removed | 0.2276 | 0.2244 |
| Filter, 10% alternating | 0.5703 | 0.5746 |
| Filter, half survive in clusters | 1.0149 | 1.0074 |
| Filter, all survive | 0.9540 | 0.9547 |
| Filter, two-stage mean | 0.6205 | 0.6244 |
| Initialize, filter and checksum, two-stage mean | 0.9888 | 0.9909 |

The first run showed a slowdown for 50% clustered survival. The reverse interval included parity there and showed slowdowns at 50% random, 90% clustered and 99% alternating and random survival. These dense inputs remain open for investigation. The full timing tables preserve the confidence intervals for each run. The isolated filter accounts for a small part of total time when few rows survive.

## Cost and comparison

The [three-way run](table.md) took 0.8441× Rust and 0.9139× Blood time for the combined handle-free workload. The compiler, comparator libraries and 63,741,490 survivor words per implementation are checked against the [build record](build.json), [binary hashes](objects.json) and previous comparator evidence. The all-dead combined ratio against Blood was 0.9730 with a 95% interval of 0.9688–0.9768. The [separate original Rust challenge](challenge.txt) measured 0.8435 against the 0.9000 limit.

The native speed object grew from 3,272 to 4,328 bytes. Its instruction section grew from 2,084 to 3,168 bytes. The compiler grew by 18,784 bytes. The size-optimized native object stayed at 2,736 bytes. The size build, web library and handle-bearing W2 native library matched their previous build directories byte for byte. Across [36 launches per version](memory.json), median peak RSS remained 2,965,504 bytes. The largest observation rose from 4,014,080 to 4,030,464 bytes.

The [scalar reference](projected.json) checked all six comparisons and 5,179,439 surviving rows including signed zero, infinity and NaN. The [baseline](baseline.json) used the same reference. [Irregular masks](irregular.json) and [mixed rows](mixed.json) exercised repeated compaction. The new Mac CI steps run both the projected and irregular cases alongside the existing mixed and mask checks.

## Reproduction

Run these commands from the repository root. The first checks the archived comparisons. The native checks require macOS ARM64, Clang and a release build of the compiler.

```fish
node bench/v06/retire/verify-projection.mjs
cargo test --locked -p slime-lower --test columns_sparse --test columns
cargo test --locked -p slime-llvm table_retain
cargo build --locked --release -p slime-cli
node bench/v06/retire/projected-retain.mjs target/release/slime
node bench/v06/retire/irregular-retain.mjs target/release/slime
node bench/v06/retire/mixed-retain.mjs target/release/slime
cargo test --release --locked -p slime-lower --test columns w2_columns_bench_emit_and_run -- --ignored --nocapture
```
