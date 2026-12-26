# Reusing a projected mask on ARM64

The [column compiler](../../../../../crates/slime-llvm/src/columns.rs) evaluates four vectors of 16 predicates for each full group. An empty group skips every row. With at most 16 survivors it emits rows in ascending lane order. Denser groups update dirty fields in place, then use the projected mask for compaction. This removes a second mask evaluation and a 64-byte scratch array. The last 1–63 rows use scalar loads bounded by the original length. Only proven row-local, nontrapping callbacks on elements without destructors qualify.

## M5 Max measurements

Each direction uses 510 independent seeds with six balanced trials each and checks 63,741,490 survivor words per library. The [forward table](forward.md) divides new time by old time. The [reverse table](reverse.md) divides old time by new time. The following ratios put new time in the numerator for both.

| Measurement | Forward | Reversed |
|---|---:|---:|
| All dead filter | 0.9628 | 0.9688 |
| 10% random filter | 1.0262 | 1.0295 |
| 50% random filter | 0.8422 | 0.8379 |
| 99% random filter | 0.8526 | 0.8591 |
| All alive filter | 1.0081 | 1.0152 |
| Two-stage filter mean | 0.9455 | 0.9551 |
| Two-stage combined mean | 0.9961 | 1.0003 |

Both combined intervals include parity. Both 10% random filter intervals show a slowdown. There were also losses on some alternating and all-alive cases in one order. Machine load varied, and other compiler changes landed between builds. The [build identities](build.json) preserve the two binaries and matched artifact sets. The speed object went from 4,328 to 3,928 bytes and its instruction section from 3,168 to 2,748. Across [36 launches per build](memory.json), both had median peak RSS of 3,997,696 bytes and a maximum of 5,062,656 bytes.

The [original Rust challenge](challenge.csv) reported a two-stage combined ratio of 0.8198 against its 0.9000 limit. This separate run is specific to handle-free W2. The check suite covered 143,617 masks, [six floating comparisons](projected.json), [irregular inputs](irregular.json) and [mixed rows](mixed.json).

## Replay

Run from the repository root with Node 24. The pair reader checks the scheduled seeds and order and recomputes the reference outputs and confidence intervals. The [forward](forward.stats) and [reverse](reverse.stats) records were produced with the original binaries available for hash comparison.

```fish
node bench/v06/retire/column-pairs.mjs bench/v06/m5-max/retire/reuse/forward.jsonl.gz
node bench/v06/retire/column-pairs.mjs bench/v06/m5-max/retire/reuse/reverse.jsonl.gz
cargo test --locked -p slime-lower --test columns_sparse --test columns
cargo test --locked -p slime-llvm table_retain
cargo test --release --locked -p slime-lower --test columns w2_columns_bench_emit_and_run -- --ignored --nocapture
```
