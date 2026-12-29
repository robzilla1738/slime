# Release comparison and size accounting

The baseline in `tools/ci_perf_baseline.json` first appeared in 8684357a.
The Shop server at that time did not import the current HTTP implementation.
The starting point of this repair already exceeds several numbers in the
file. Keep the file fixed. Audit measurements explain the change and
cannot replace a qualified run.

The test at d1c165ad demonstrated that 1.01% binary growth and just over
2% latency growth could pass the single-run CI noise filter. At 03ba6abf
the alternating trial also compares the largest binaries and caches and
median timings across the ten samples. It allows 1% for executable bytes,
2% for timings and 15% for cache. Each sample must still pass the original
CI comparison and the ownership test. The absolute timing noise allowance
applies only to the original comparison.

## Controlled trials

[Linux comparison 52531794612](https://github.com/robzilla1738/slime/actions/runs/52531794612)
used 5df6b4ba405359fcd9a491a269997c3e4f9770c2 and the pinned audit revision.
The candidate's 1,600-block / 400-block ownership ratios were 4.272408
minimum, 4.3953285 median and 4.503207 maximum, all under 5. All ten
audit runs passed this test too. The earlier 5.27× observation did not
repeat here. The release trial failed. The first Dispatch build took
4,975.25 ms including construction of the Rust HTTP archive. Shop and
Dispatch checks still took 41.935 and 23.185 ms at the median. Shop cache
was 46,396 B. The job log SHA-256 was
`27daf484275adc3ddf5f73ee453e395df4926d74d22485d1316582b25172be2b`.

## Source and output changes

The 5239c920 oracle checks 257 functions, 86 ordered failures, and the
exact drop for every fresh or reused owner. At b471808a, after staging
calls, up to four workers analyze independent bodies in large modules.
All workers use the same immutable signatures and loan masks. The caller
applies plans in declaration order. Small and single-function checks stay
serial. The macOS profile of Shop attributed roughly 6 ms to ownership
before the change and 2.6 ms afterwards under load. These are diagnostic
samples only.

The 6061613b oracle checks repeated bindings, rejected cycles, aliases,
array lengths, nested results and both operand orders. At fac72ae3
unification borrows concrete operands instead of recursively cloning and
dropping the whole type at each comparison. The local x86-64 symbol size
for TypeCtx::unify changed from 0x81bd4 to 0xf7c bytes. The comparison
builds at 37245c33 and fac72ae3 include other changes, including R06 and
R09. Their total sizes were 42,008,864 and 41,603,480 B.

The regression at e4c16bab found a live clock call retained the unused
wall clock in the same object on Linux. At 5f85132c the release driver
puts code and data in separate sections on Linux before the existing
garbage collection pass. It uses the installed LLD for native Linux links
when available. Compiler flags participate in each cache key. Capability
bridges compile in bounded batches with the original definitions, include
paths and thread flags. Objects link in source order after every compiler
has exited. The event and recording controls also exercise live symbols.

### Linux size isolation

I used the existing Ubuntu 24.04 x86-64 image under Rosetta, Rust 1.100.1
and LLVM 23.1.8 with offline vendored dependencies. In a separate archive
of 37245c33 I applied only the driver files from 5f85132c and test from
e4c16bab. The old compiler SHA-256 was
`43f1a1708fd5ca98f16509636708d46bfe794ca602ad6e9541e7bdc012f2ed78`.
The driver-only compiler SHA-256 was
`76a5113de14df8339f3483d24dc9ef171157da6bbd7a252d4347ec8f45dabd78`.

| Guarded file | Original bytes | Separate sections | Separate sections and LLD | 1% ceiling |
| --- | ---: | ---: | ---: | ---: |
| Return-zero fixture | 14,568 | 14,560 | 4,816 | 14,713 |
| Dispatch | 431,696 | 382,400 | 377,720 | 398,723 |
| Shop | 460,376 | 415,200 | 413,368 | 415,279 |
| Order service | 788,432 | 550,568 | 547,344 | 800,356 |

The middle column used a local Clang wrapper adding just
`-ffunction-sections -fdata-sections`. I also measured LLD safe identical
code folding. The extra savings on Shop were 144 bytes. The driver does
not enable folding. Running the actual changed driver without a wrapper
reproduced all four LLD sizes. The return-zero fixture is distinct from
the application that prints Hello in A38. No emulation time is a release
timing result.

```sh
python3 -B -m unittest tools.tests.test_r18
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-mir --lib --tests
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-check --lib --tests
cargo test --locked -p slime-llvm --test r18_sections --test t14_native_record_link --test t12b_concurrency_llvm
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --offline --release --locked -p slime-llvm --test r18_sections --test t14_native_record_link
cargo build --offline --locked --release -p slime-cli --bin slime
llvm-nm -S --size-sort --demangle target/release/slime | grep 'TypeCtx>::unify$'
```

For the four inputs in `tools/ci_perf_guard.py`, run the following with
separate empty cache and output paths per input. Append `--opt size` for
the return-zero input.

```sh
SLIME_CACHE_DIR="$cache" target/release/slime build "$input" --target native --release --out "$output"
find "$output" -maxdepth 1 -type f -executable -printf '%p %s\\n'
```

Eight Python tests, 41 MIR tests, 144 checker tests, six Mac native tests
and three Linux native tests passed.

| Local log | SHA-256 |
| --- | --- |
| Release limit regression | 83e8b347c49104a01120c52c0e1d0e9bccbc3274f16a4be66022fb6e8a5f8790 |
| Guard controls | a8f83156f10bbc24839e6e221d6cb7fe86d56a01f4f18f19637c3f562492d055 |
| MIR | 00d0be733077e54a70f8f281d7a77aa8f594c6f8899f281bb49725e518d29b6b |
| Type checker | a2e7ab2a5147b9bfc427b97632dcc90c251aa19436dcc55357edea7ef99401f7 |
| Mac native | a1a13e028311e5a0d93dddd6a0878faabe64d64732f5797d90d6f2097691a7ef |
| Linux unused symbol regression | 59fbacf56433fcd2e281b33ce408fa442e56add92a76b508ef2a2e962087638a |
| Linux isolated flag comparison | 7efd2b3bab5d16b6e1d171e6d2a40bbe3f82c8443bb42672b906950f0472db8d |
| Linux driver | 3257fa91b6ae2576145149589b30c26217c6efa140cf8242d65aaebfa5edf034 |

## Compiler size

I built fac72ae37bb5a2c48bc6b4090a937499827e98bf twice with the same
vendored sources in the Linux VM. Both builds retain symbols and unwind
support. One code generation unit per crate lets optimization see the
whole crate and reduces duplicated machine code.

```sh
export CARGO_BUILD_JOBS=3
cargo build --offline --locked --release -p slime-cli --bin slime
stat -c %s target/release/slime
sha256sum target/release/slime
cargo build --offline --locked --release -p slime-cli --bin slime --config profile.release.codegen-units=1
stat -c %s target/release/slime
sha256sum target/release/slime
```

| Configuration | Bytes | Build wall time | Compiler SHA-256 |
| --- | ---: | ---: | --- |
| Default | 41,603,480 | 391 s | b7092a7450c3055db5ea2b797c5c6c94fd16cc0f7bcb378b99d0cb7626115df4 |
| One unit per crate | 34,640,808 | 371 s | 8f0f650cb0abfac0b2b4de8952676b7e889097619369c64f92593eba4d3450b4 |

The inherited 1% ceiling is 41,129,535 B. These build times were under
load on the translated host, so no build speed comparison is implied.
The local log SHA-256 values were
`8d7e4cd881e5edd543f573e352ab2e99833eaededa6c0c20b7070876d7709f63`
and `d2b16693fd4ef838232f4eb3cec5a94c2de1d18c484b3af9b11a662f2679dcba`.
