# ARM64 stable filtering

Apple M5 Max, apple-m1 target, native release, W2 at 50,000 rows. This development run used a busy machine with concurrent builds. Recheck on a quiet host before making release claims. The same W2 code, precise floating point, capacity, input generation, destructor, output checks and handle rules apply to both Slime builds.

The backend uses unsigned row positions in address arithmetic. For a pure retain operation with no survivors or owned drops, a full slot map and interchangeable dense and free buffers, it resets four slots at once with NEON. It preserves dense positions, increments generations with saturation and excludes only slots already at the maximum generation. A scalar suffix of one to four slots finishes the exhaustion check. The previous queue repair still runs if any generation was exhausted. The change adds no allocation. Native W2 text went from 5,808 to 5,744 bytes and the object from 7,616 to 7,552 bytes. The generated C headers were identical. The 11,402-byte W2 Wasm module matched byte for byte. For the inventory case both the debug and size-optimized native builds produced byte-identical IR and objects before and after the change.

## Frozen three-way driver

The original three-way driver rebuilt all three languages with the [recorded settings](manifest.json) and ran [3,240 observations](trials.jsonl.gz) in six groups. Each group verified both the checksum and live and stale handles. The [driver estimates](summary.json) below use all orders of the three arms within each block. Use this table for comparisons with earlier three-way runs. Ratios are Slime time divided by the named reference for the filter alone.

| Input | Rust scalar | Blood scalar | Rust handles | Blood handles |
|---|---:|---:|---:|---:|
| Remove all | 0.588 | 1.345 | 0.258 | 0.448 |
| Alternating, half survive | 0.594 | 1.536 | 0.476 | 0.638 |
| Keep all | 0.199 | 0.609 | 0.274 | 0.527 |

The remove-all gap to Blood scalar arrays fell from 2.430 in the [prior run](../summary.json) to 1.345 here. These are independent runs on the same host. The paired Slime comparison below controls for more sources of variation.

## Additional paired measurements

All ratios are the median of paired times, candidate divided by reference. Lower is better. Each standalone comparison uses 30 blocks. The brackets are descriptive 95% percentile intervals from 10,000 resamples of whole pairs. They do not account for system load or the selection of this optimization on development inputs.

| Remove all | Filter only | Combined |
|---|---:|---:|
| Previous Slime | 0.541 [0.541, 0.562] | 0.938 [0.845, 1.034] |
| Blood scalar arrays | 1.167 [1.167, 1.603] | 1.007 [0.995, 1.030] |
| Blood with handles | 0.500 [0.472, 0.525] | 0.877 [0.861, 0.898] |
| Rust scalar arrays | 0.667 [0.571, 0.677] | 1.041 [1.001, 1.061] |
| Rust with handles | 0.289 [0.283, 0.294] | 0.880 [0.871, 0.895] |

[Filter](predicate_and_compact.jsonl.gz) and [combined](combined.jsonl.gz) cover all 17 input distributions in fresh processes. Arrays hold reference then candidate times in ns and peak process RSS in KiB. The largest median increases were 2.27% filtering alternating input with 50% survival and 2.20% combined at 10% random survival. Median remove-all peak RSS was 3,728 vs 3,712 KiB for filtering, 3,744 vs 3,728 KiB combined. The small differences do not establish a memory improvement. [Comparator observations](compare.jsonl.gz) cover only the remove-all distribution and rotate the five implementations within each block. These use separate trials from the before/after comparison.

[Interleaved observations](interleave.jsonl.gz) hold 3,060 same-process pairs per phase. Each of the original 30 inputs per distribution ran three times in each order, with fresh tables. Remove-all paired ratios were 0.541 for filtering and 0.957 combined. The largest median ratio for any other distribution was 1.000 in both phases. Repetitions share inputs and process state. This experiment helped detect a 7.5% slowdown in a rejected version on 50% clustered survival. That distribution measured 1.000 filtering and 0.998 combined in the final run.

The [inventory consumer](../../../retire/check.c) passed 1,170 cases. Compiling a separate copy of the emitted IR with the vector exhaustion comparison changed from equality at UINT32_MAX to unsigned greater than or equal at UINT32_MAX − 1 caused the free-count assertion to fail. The original IR compiled with the same Clang invocation passed.

## Reproduction

Use the [three-way build](../../README.md) twice with the two compiler versions, the same comparator archives and the same W2 harness. The paths below assume the build directories are called a and b. Verify their generated headers match before loading both libraries into the same process.

```fish
set r bench/v06/retire
cmp a/w2_stable_filter.h b/w2_stable_filter.h
for phase in predicate_and_compact combined
    node $r/paired.mjs a/harness_3way_w2 b/harness_3way_w2 $phase > $phase.jsonl
end
node $r/compare.mjs predicate_and_compact.jsonl b/harness_3way_w2 > compare.jsonl
for v in a b
    /usr/bin/clang -dynamiclib $v/libw2_stable_filter.o -o $v/filter.dylib
end
/usr/bin/clang -std=c11 -O2 -Wall -Wextra -Werror -Ia $r/interleave.c -o interleave
node $r/interleave.mjs predicate_and_compact.jsonl ./interleave a/filter.dylib b/filter.dylib > interleave.jsonl
```

SHA-256 identities for these local builds follow. The JSONL headers also identify the actual linked binaries.

| Artifact | SHA-256 |
|---|---|
| Previous CLI | 64decdc52493f23f6a8839b30ec24d52b4e3cac266bd85718ec52b9a98a32129 |
| Candidate CLI | 96e99f610e8e6539b3e616f1aa0d2270093fe6a75166440386f3a252dd0af622 |
| Previous W2 object | f053779b08afed42d357ef5f0dd22d8a29259b56e5028956b39cf8a98e85ed9b |
| Candidate W2 object | 6d19943a5c61257ad0f89065458ba52dfd59accd8936ad0beb987bb1ddf7041e |
| Blood archive | ab71301543af29b91fedf0c7b0a99c21602f5378f4a625db9317874bd7a303a1 |
| Rust archive | 03d8ede6a64f5898db8856a4493c3e29947477ab4c54968574c2cad929ea584e |
