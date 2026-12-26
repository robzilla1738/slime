# Shorter wrapping arithmetic chains on ARM64

The [compiler](../../../../../crates/slime-llvm/src/wrapping_fold.rs) now separates the work that depends on the previous iteration from the rest of a repeated multiply-add. For three updates of the form `x = x.wrapping_mul(k).wrapping_add(y)`, the result is

```text
x_out = x_in * k³ + ((y0 * k + y1) * k + y2)
```

Every operation wraps at the original integer width. The processor can compute the right-hand expression before the prior iteration finishes. The pass applies to runs of at least three consecutive matching updates in a simple loop, with a constant multiplier and no other loop observations of the accumulator. It accounts for temporary reads throughout the function and skips unmodelled access, including calls. It operates on a private copy of the function for native ARM64 O3 and skips debug and trap-site builds. Checked arithmetic keeps its original overflow behavior.

## Results on one Apple M5 Max

Slime took **14.78% less time than Rust and 7.68% less than Blood** on the combined W2 handle-free workload. The [original Rust benchmark](challenge.txt) measured 0.8519 against a limit of 0.9000. The three-way comparison below includes initialization, filtering and checksum under Combined. The isolated filter mutates the existing rows and compacts them in order. Ratios are Slime time divided by comparator time.

| Input | Filter vs Rust | Filter vs Blood | Combined vs Rust | Combined vs Blood |
| --- | ---: | ---: | ---: | ---: |
| 0% all dead | 0.3827 | 0.9013 | 0.9445 | 0.9965 |
| 1% alternating | 0.3986 | 0.6965 | 0.9428 | 0.9862 |
| 1% clustered | 0.3919 | 0.7076 | 0.9416 | 0.9866 |
| 1% seeded random | 0.3523 | 0.6260 | 0.9343 | 0.9823 |
| 10% alternating | 0.3747 | 0.7980 | 0.9222 | 0.9836 |
| 10% clustered | 0.3743 | 0.6967 | 0.9236 | 0.9776 |
| 10% seeded random | 0.3361 | 0.3964 | 0.9008 | 0.9198 |
| 50% alternating | 0.3127 | 0.7875 | 0.8524 | 0.9369 |
| 50% clustered | 0.2980 | 0.7200 | 0.8478 | 0.9331 |
| 50% seeded random | 0.1461 | 0.1848 | 0.7281 | 0.7631 |
| 90% alternating | 0.3921 | 0.9448 | 0.8199 | 0.9169 |
| 90% clustered | 0.2521 | 0.5876 | 0.7967 | 0.8861 |
| 90% seeded random | 0.3582 | 0.6636 | 0.8061 | 0.8788 |
| 99% alternating | 0.2454 | 0.5989 | 0.7861 | 0.8816 |
| 99% clustered | 0.2450 | 0.5954 | 0.7884 | 0.8838 |
| 99% seeded random | 0.2663 | 0.6623 | 0.7868 | 0.8865 |
| 100% all alive | 0.1291 | 0.3948 | 0.7834 | 0.8786 |
| Two-stage mean | 0.2798 | 0.6069 | 0.8522 | 0.9232 |

Each comparison covers the [same 510 inputs and comparator libraries](../packed/README.md) on one development machine. Blood uses borrowed scalar arrays for the filter and owns storage for the combined run. Rust uses owned vectors. At 50% and 90% alternating survival, the combined ratios against Blood were 0.9369 [0.9346, 0.9396] and 0.9169 [0.9148, 0.9188]. The all-dead combined estimate of 0.9965 [0.9898, 1.0017] is inconclusive. The 95% intervals resample seeds and are individual comparisons. These results do not cover other workloads or establish portable speedups.

## Gains and costs

- [Against the frozen compiler](vs-base.md), filter time fell 8.15% and combined time fell 4.85%. The 10% alternating filter rose 1.04% [0.20%, 1.73%] while its combined time fell 1.20%. The all-dead combined estimate rose 0.03% with an interval spanning equality.
- [Against predicate packing alone](vs-packed.md), combined time fell 4.58%. Filter time rose 0.18% [0.02%, 0.33%] even though the filter disassembly was identical. The arithmetic change affects the checksum phase. Keep the small increase visible and repeat independently.
- The speed object was 3,272 bytes, down from 3,376 before both changes and up from 3,256 with packing alone. Its instruction section was 2,084 bytes, down from 2,124 and up from 2,080. The final compiler executable was 26,246,944 bytes, up 63,024 bytes from the frozen build. The generated 126-function stress object grew from 17,656 to 17,720 bytes.
- [Peak resident memory](memory.json) over 36 fresh processes per build had identical medians of 2,965,504 bytes and identical maxima of 5,062,656 bytes against the frozen compiler. Web size, Web speed and native size outputs matched the packed build byte for byte for the two Web directories and the native object.

A [repeat in the original library order](replay.md) and a [second run with library order reversed](reverse.md) both confirmed the 10% alternating tradeoff. With the candidate as numerator the filter cost rose 0.96% and 1.38%, while combined time fell 1.26% and 1.10%. The reverse table uses the frozen compiler as the numerator. Two experimental dispatch changes that skipped counting transitions for isolated survivors still cost about 0.8% on that filter. They were left out. Keep this regression open before release.

## Correctness and provenance

The [timed compiler](build.json) and the final compiler have different hashes. The final version simplifies an intermediate addition of zero into a copy and uses fixed-size chunks when matching statements. Their [W2 objects](objects.json) matched byte for byte. The paired comparisons used the timed build. The original two-language challenge and the following correctness checks used the final sources.

The [Python oracle](../../../conformance/wrapping-fold.py) generated 126 functions and compared 30,870 native results with arbitrary-precision arithmetic reduced to 32 bits. [Before](../../../conformance/mac-fold-before.json) and [after](conformance.json) have the same result digest. Cases cover self-dependency, early returns, branches, a second accumulator, changed addends and observed intermediate values. The [Rust test](../../../../../crates/slime-lower/tests/wrapping_fold.rs) independently checks signed and unsigned results, 64-bit scaling and an observable checked overflow. Changing the coefficient in W2 from 31⁵ to 31⁴ [broke the expected checksum](coefficient.txt) at 50% alternating survival.

The final build also passed 143,617 column mask cases and the [11,388 mixed cases](mixed.json). To recompute the timing tables and repeat the generated checks from the repository root, use a recent Node.js, Python 3 and Clang on Apple silicon.

```fish
node bench/v06/retire/verify-wrapping.mjs
cargo test --locked -p slime-llvm wrapping_fold
cargo test --locked -p slime-lower --test wrapping_fold
cargo build --locked --release -p slime-cli
python3 bench/v06/conformance/wrapping-fold.py target/release/slime
node bench/v06/retire/mixed-retain.mjs target/release/slime
```
