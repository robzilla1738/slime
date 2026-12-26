# Strict comparisons in ARM64 column filters

For a strict comparison such as `x - y > 0`, the [column predicate](../../../../../crates/slime-llvm/src/retain_prefix.rs) can compare `x > y` directly. The rewrite applies only when LLVM proves that a uniform subtraction operand has magnitude at least 2⁻¹⁰². At that bound, even the gap to the preceding positive binary32 number is a normal value. Flushing subnormals to zero therefore preserves the decision. Both forms reject equal infinities and NaNs. The row callback still subtracts the original values to update survivors.

## What changed on M5 Max

The [build record](build.json) ties this candidate (`order`) to the same two reference libraries used in the [mask reuse comparison](../reuse/README.md). The original implementation (`split`) evaluated a second mask for dense groups. The immediate predecessor (`reuse`) reused the first mask. Their object files measured 4,328 and 3,928 bytes. This candidate measured 3,864 bytes, with 2,684 bytes of instructions versus 2,748 for `reuse`.

Each cell below divides candidate time by reference time. Values below one favor the candidate. The second number in each cell inverts the corresponding result from the reverse run.

| Phase and input | Against reuse, forward / reverse | Against split, forward / reverse |
|---|---:|---:|
| Filter 0% all dead | 0.8174 / 0.8271 | 0.8324 / 0.7675 |
| Filter 1% seeded random | 0.8855 / 0.8665 | 0.9291 / 0.9091 |
| Filter 10% alternating | 0.9944 / 0.9770 | 1.0319 / 1.0192 |
| Filter 10% clustered | 0.9790 / 0.9438 | 1.0009 / 0.9557 |
| Filter 10% seeded random | 0.9357 / 0.9532 | 0.9615 / 0.9660 |
| Filter 50% seeded random | 0.9900 / 0.9905 | 0.7902 / 0.8339 |
| Filter 99% seeded random | 0.9932 / 0.9757 | 0.8129 / 0.8418 |
| Filter 100% all alive | 0.9965 / 1.0093 | 1.0107 / 1.0240 |
| Filter two-stage mean | 0.9464 / 0.9428 | 0.8891 / 0.8932 |
| Combined mean | 1.0016 / 0.9988 | 0.9932 / 0.9860 |

The 10% seeded random filter took 4.7–6.4% less time than `reuse`. Both 95% intervals exclude parity. Across all inputs, the filter mean fell by 5.4–5.7% while the combined mean stayed within 0.2% of parity. Against `split`, the same random filter took less time in both orders, although the reverse interval included parity. The 10% alternating and all-alive cases still took longer than `split` in both orders. Each slowdown excluded parity in one order.

## Measurements

Each of the four recordings contains 3,060 paired trials. The [driver](../../../retire/interleave.c) loads both libraries into one process. For each of 510 seeds across 17 patterns it runs six trials of 50,000 rows, rotating the first implementation. It times the filter after setup, then times the combined operation separately. It checks each result against a JavaScript checksum. The [report](../../../retire/column-pairs.mjs) verifies trial order and seed identity and resamples whole seeds 10,000 times for 95% intervals. The two-stage mean gives each survival percentage equal weight and each of its patterns equal weight. Both library orders reuse the same seeds.

| Reference | Library order | Recorded times | Full intervals | Verified identities |
|---|---|---|---|---|
| reuse | reference first | [trace](reuse-forward.jsonl.gz) | [table](reuse-forward.md) | [hashes](reuse-forward.stats) |
| reuse | candidate first | [trace](reuse-reverse.jsonl.gz) | [table](reuse-reverse.md) | [hashes](reuse-reverse.stats) |
| split | reference first | [trace](split-forward.jsonl.gz) | [table](split-forward.md) | [hashes](split-forward.stats) |
| split | candidate first | [trace](split-reverse.jsonl.gz) | [table](split-reverse.md) | [hashes](split-reverse.stats) |

The full tables divide the second library's time by the first. The recorded driver and library hashes were verified when both original libraries were available. These single-host runs measure the handle-free W2 workload. They include normal machine load, and the compiler binaries differ beyond this optimization.

## Reproduce

From the repository root, use fish and Node 24 or later to regenerate all four tables. Without the original binaries this checks the recorded schedule, checksums and statistics and reports `binariesVerified: false`.

```fish
set records bench/v06/m5-max/retire/order
set scripts bench/v06/retire
for trace in $records/*.jsonl.gz
    node $scripts/column-pairs.mjs $trace
end
```

The candidate compiler was a local debug build emitting release code. On macOS ARM64, build the library and test the exact mask decisions and survivor values. The [native test](../../../../../crates/slime-lower/tests/columns_sparse.rs) compares the filter against scalar subtraction on 16 inputs, seven thresholds and both settings of the ARM64 flush-to-zero bit. The [mask harness](../../../retire/column-masks.c) checked 143,617 W2 masks. The build record includes the projected, mixed and irregular test summaries.

```fish
cargo test --locked -p slime-llvm --lib table_retain
cargo test --locked -p slime-lower --test columns_sparse --test columns
cargo build --locked -p slime-cli
set run (mktemp -d)
set source bench/v03/slime/w2_columns_filter.slime
target/debug/slime build $source --lib --release --target c --target-cpu apple-m1 --emit-llvm --out $run/order
set obj $run/order/libw2_columns_filter.o
llvm-size -m $obj
clang -dynamiclib $obj -o $run/order.dylib
cc -std=c11 -O2 -I$run/order $scripts/column-masks.c $obj -o $run/masks
$run/masks
for check in projected-retain irregular-retain mixed-retain
    node $scripts/$check.mjs target/debug/slime
end
```

A fresh timing comparison needs a reference compiler or its saved library. Set `reference` to the reference compiler executable to build it with the same options. Reversing both library lists gives the other order. New binary identities and timings can differ from the archive.

```fish
$reference build $source --lib --release --target c --target-cpu apple-m1 --emit-llvm --out $run/before
cmp $run/order/w2_columns_filter.h $run/before/w2_columns_filter.h
clang -dynamiclib $run/before/libw2_columns_filter.o -o $run/before.dylib
gzip -dc bench/v06/m5-max/retire/pairs/predicate_and_compact.jsonl.gz >$run/schedule.jsonl
cc -std=c11 -O2 -D_DARWIN_C_SOURCE -DRETIRE_COLUMNS -DRETIRE_CLOCK=CLOCK_MONOTONIC_RAW -I$run/order $scripts/interleave.c -o $run/pair
set libs $run/before.dylib $run/order.dylib
node $scripts/interleave.mjs $run/schedule.jsonl $run/pair $libs >$run/times.jsonl
gzip -9nc $run/times.jsonl >$run/times.jsonl.gz
node $scripts/column-pairs.mjs $run/times.jsonl.gz $run/pair $libs
```
