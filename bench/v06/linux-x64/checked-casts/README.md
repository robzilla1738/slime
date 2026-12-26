# Checked conversions on x86-64

This is a development experiment on a resumed eight-vCPU Linux VM reporting an AMD EPYC 9355P. The earlier Linux pilot reported a different CPU. Comparing those two runs cannot isolate a compiler change.

## What changed

The native x86-64 backend uses scalar SSE truncation for checked f32 to i32 and f64 to i64. An invalid input and an exact signed minimum give the same hardware result under normal masked floating-point exceptions. A second comparison on that path accepts the minimum and rejects every other input, including NaNs. These two source formats have no representable fractional value between the signed minimum and the next lower integer. The optimization depends on that property. Unsigned and narrower conversions do not inherit it.

[The machine-code test](../../../../crates/slime-llvm/tests/checked_truncation.rs) compiles both widths at O0 and O3. It checks valid inputs against C casts, sampling 100,000 bit patterns per width and explicitly testing the range boundaries. Each invalid input runs in its own process. The test checks the overflow exit code, function name and operand text against the MIR formatter in the diagnostic build. The native and web formatting fixes followed the timing runs. The benchmark measured successful conversions.

## Same-host pairs

Build both release compilers, then supply their paths to [the runner](../../layout/paired.mjs) from the repository root. Reverse the two arguments on the second run. The harness builds the original W3 table on both sides, verifies the five field words of every particle across 11 sizes and three scenarios, checks the independent checksum and alternates the launch order for 60 pairs per phase. The timed checksum excludes initialization and updates. The combined function includes construction, 40 updates of 100,000 rows, checksum and destruction. Each observation starts a fresh process and times the indicated function call inside that process.

```fish
node bench/v06/layout/paired.mjs $before $after
node bench/v06/layout/paired.mjs $after $before
cargo test --locked -p slime-llvm --test checked_truncation
```

All entries divide candidate time by original time within each pair. For the reversed file, divide its first column by its second. Brackets show sorted ratios 22 through 39 (one-based endpoints), a distribution-free median interval with 97.27% nominal coverage for independent continuous pairs. Scheduling and thermal correlation can weaken that interpretation.

| Trial | Checksum median [interval] | Combined median [interval] |
| --- | --- | --- |
| [Original argument order](paired.jsonl) | 0.894 [0.862, 0.914] | 0.980 [0.927, 1.039] |
| [Reversed arguments](reverse.jsonl) | 0.935 [0.884, 0.968] | 0.961 [0.921, 1.033] |
| [Mac ARM64 control](../../layout/mac-control.jsonl) | 1.000 [0.976, 1.010] | 0.990 [0.965, 1.005] |

The Linux checksum improved in both runs. Both combined intervals include parity. On ARM64 the two linked benchmark executables had identical SHA-256 hashes. The control illustrates variation in timings of the same code.

## Separate three-way run

The [manifest](manifest.json) pins toolchain hashes and refers to a benchmark-only Git snapshot. The compiler SHA-256 matches the second entry of the first paired run. The [summary](summary.json) includes all groups and uncertainty estimates from the [9,180 raw observations](trials.jsonl.gz). Use the [same public pilot command](../README.md) with 30 blocks and two warmups. Each entry below divides Slime time by the corresponding peer time.

| Operation | Rust | Blood |
| --- | ---: | ---: |
| Combined particles against scalar arrays | 0.2281 | 1.0972 |
| Particle updates against scalar arrays | 0.1056 | 0.9647 |
| Combined particles against arrays of records | 0.5254 | 0.5422 |
| Combined particles against ID arrays | 0.3470 | 1.0314 |
| DSP, 128 frames | 0.9579 | 0.9460 |
| DSP, 256 frames | 1.0156 | 0.9962 |

The combined scalar comparison against Blood still favors Blood, with an interval of 1.0695–1.1260. The Slime table maintains stable handles. Scalar array baselines do not perform the same metadata work. The ID comparison also favors Blood. All figures describe these implementations and public inputs on this VM.
