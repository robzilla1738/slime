# Slimejq against Blood, jq and jaq

These are the three `bjq` commands in [Blood's v0.0.17 CLI results](https://github.com/anomalyco/blood-benchmarks/blob/0e90979cd3e180ba52350dc0aea21c9154237f90/results/v0.0.17/cli-suite.json#L290-L490). The original comparison used bjq 0.1.2 and jq 1.7. This runner adds Slimejq and jaq to the same workloads.

```fish
slimejq -r '.[] | select(.status >= 500) | .id' array15m.json
slimejq -r '.level' events.ndjson
slimejq -c 'select(.status >= 400) | {id, level, ms}' events.ndjson
```

| Workload | Input bytes | Output lines | Output bytes |
| --- | ---: | ---: | ---: |
| Filter array and extract IDs | 15,098,059 | 9,867 | 58,069 |
| Extract levels | 15,098,057 | 100,000 | 549,879 |
| Filter events and project three fields | 15,098,057 | 19,848 | 739,635 |

[corpus.py](corpus.py) recreates the 100,000 events in both formats using [Blood's generator specification](https://github.com/anomalyco/blood/blob/f3fc22cb0beab5bef698feaf274a7d472deb61af/apps/bdev/bench/cli/corpus.blood#L70-L104). Both input hashes and all three stdout hashes come directly from the published CLI results. Any difference in output bytes, including order, whitespace or trailing newlines, or a nonzero exit code stops the run.

## Boat results on December 26, 2026

Median wall time in milliseconds across 24 measurements per cell, pooling raw samples from [run 1](boat.json) and [run 2](boat-repeat.json). Lower is faster.

| Workload | Slimejq | bjq v3 | bjq native | jq 1.7 | jq 1.8.2 | jaq 3.2.0 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Filter array and extract IDs | **7.88** | 17.60 | 17.96 | 260.84 | 283.39 | 239.88 |
| Extract levels | **8.46** | 17.95 | 18.75 | 186.43 | 170.56 | 335.80 |
| Filter events and project three fields | **8.83** | 20.65 | 20.98 | 221.62 | 215.10 | 283.97 |

Slimejq finished first in 72 of 72 measured rounds. The fastest competing median in each row was bjq v3. Its times were 2.23×, 2.12× and 2.34× Slimejq's respectively. All six binaries produced the published output hashes every time. Slimejq implements a [limited filter language](../../apps/slimejq/README.md#filter-language).

Both runs used the same four-vCPU Boat VM with an AMD EPYC 9755, Linux x86-64 and glibc 2.39. Each child ran on CPU 2. Recorded one-minute load averages ranged from 0.35 to 0.75. CPU steal was 0% in all six measurement windows. We kept all rounds, including those with load over 0.50. This is an independent benchmark using Blood's workloads and expected bytes. The timing harness, machine and compiler versions differ from Blood's original publication.

### Builds

The Slime compiler was built from this snapshot with Rust 1.100.1. Slimejq used native release mode with speed optimizations, x86-64-v3 and Clang 18.1.3. The Linux executable is 54,984 bytes. Both runs used the same binary hashes.

```fish
env CARGO_PROFILE_DEV_DEBUG=0 cargo +1.100.1 build --locked -p slime-cli
env SLIME=target/debug/slime CPU=x86-64-v3 bash apps/slimejq/build.sh --emit-llvm
```

We built bjq 0.1.2 from [Blood source f3fc22c](https://github.com/anomalyco/blood/tree/f3fc22cb0beab5bef698feaf274a7d472deb61af) with the [public v0.0.23 compiler](https://github.com/anomalyco/blood/releases/tag/v0.0.23). Blood's original results used v0.0.17. From the Blood source root with the compiler on PATH, build both CPU targets.

```fish
env BLOOD_CPU=x86-64-v3 BLOOD_CC=clang blood build bjq.main --release -o ../bjq
env BLOOD_CPU=native BLOOD_CC=clang blood build bjq.main --release -o ../bjq-native
```

The other executables were Ubuntu's `/usr/bin/jq` 1.7, the [jq 1.8.2 Linux amd64 release](https://github.com/jqlang/jq/releases/tag/jq-1.8.2) and jaq from `cargo +1.100.1 install jaq --version 3.2.0 --locked`.

## Run

From the repository root, use Python 3.10+ with the four built executables on PATH or supply their paths. The runner creates and validates the input files in `target/slimejq/corpus/`. Pass `--corpus DIR` to use another directory.

```fish
python3 -B bench/slimejq/run.py --slimejq slimejq --bjq bjq --jq jq --jaq jaq \
    --runs 12 > results.json

# Six executables as on Boat, with both bjq builds and jq18 in the parent directory
python3 -B bench/slimejq/run.py --slimejq ./target/slimejq/bin/slimejq \
    --bjq ../bjq --bjq-native ../bjq-native --jq /usr/bin/jq --jq18 ../jq18 \
    --jaq jaq --runs 12 > six-tools.json
```

Pass `--bjq-native PATH` and `--jq18 PATH` to add additional builds. The default is three complete blocks of interleaved measurements. Each block puts each binary in each position equally often and balances which tool runs immediately before another within each round. Choose a multiple of 4 rounds for four binaries, 10 rounds for five or 6 rounds for six.

## Timing

Each tool runs once for validation, three times for warmup and then once per measured round. Every invocation starts a fresh process and writes its full output through a pipe. Wall time includes spawning, reading the warmed file, draining stdout and waiting for exit. The runner checks the output hash after stopping the timer on every invocation. File generation and verification are outside the timed interval. All tools use the C locale and UTC.

On Linux all tools run on logical CPU 2 if available, otherwise the first CPU in the allowed set. The pipe reader can run on any allowed CPU. The JSON records binary sizes and hashes, CPU and platform, arguments, output digests, execution order, raw nanoseconds and median milliseconds. Load averages and Linux CPU steal time from `/proc/stat` cover the measured rounds of each workload. The runner retains noisy rounds. Systems without affinity control report a null core and steal percentage.

Compare tools within the same run. These measurements cover the three filters and generated inputs above. They do not establish compatibility or relative performance for arbitrary jq programs.
