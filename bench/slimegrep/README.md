# Slimegrep against Blood and ripgrep

These three commands reproduce the search patterns and modes behind the [Blood homepage](https://blood-lang.org/). The [published CLI results](https://github.com/anomalyco/blood-benchmarks/blob/0e90979cd3e180ba52350dc0aea21c9154237f90/results/v0.0.17/cli-suite.json) identify the cases by their arguments and medians. Blood's separate 28-search Linux and OpenSubtitles suite uses different inputs.

The expected outputs are 28,166 log lines, 13,216 numbered source lines and 271 file counts, respectively.

```fish
slimegrep -j1 'svc-(0[0-9]|1[0-5]).*ms=[89][0-9]{2}' corpus/log50m.txt
slimegrep -j1 -n 'pub fn' compiler
slimegrep -c NEEDLE_A corpus/tree
```

The original run used ripgrep 14.1.0 and bgrep 0.1.9 built with Blood v0.0.17. Its compiler input came from a private revision (`2e8cd6bb41ad93468c0dec6d35b1355393e0ce77`). The source row here uses the public [v0.0.23 compiler](https://github.com/anomalyco/blood/tree/f3fc22cb0beab5bef698feaf274a7d472deb61af/compiler) for every tool. It prints 1,933,345 bytes versus 1,451,439 in the original. Compare tools within a run.

[corpus.py](corpus.py) reproduces the log and tree from [Blood's generator](https://github.com/anomalyco/blood/blob/f3fc22cb0beab5bef698feaf274a7d472deb61af/apps/bdev/bench/cli/corpus.blood). It checks the published SHA-256 digests for the 50,347,177-byte log and the sorted names of all 10,000 files. Tree contents follow the generator. Shorter path prefixes change the length of each count line.

## Boat results, December 26, 2026

[slimegrep](../../apps/slimegrep/) had the lowest median on each command in both runs. Times below are milliseconds, including process startup. The first five columns use the median of all 50 measured runs per tool. The ratios divide the faster competing build's median by slimegrep's median for each tool family.

| Workload | slimegrep | bgrep v3 | bgrep native | rg 14.1 | rg 16 v3 | vs Blood | vs ripgrep |
|---|---:|---:|---:|---:|---:|---:|---:|
| Log regex | **11.40** | 18.57 | 19.33 | 42.32 | 42.71 | 1.63× | 3.71× |
| Numbered source lines | **19.31** | 21.55 | 22.62 | 30.96 | 28.25 | 1.12× | 1.46× |
| Tree count | **8.04** | 9.76 | 10.53 | 13.61 | 14.77 | 1.21× | 1.69× |

The [first 30 rounds](boat.json) and [20-round repeat](boat-repeat.json) used identical binaries and warm caches on the same four-vCPU Boat VM. Both passed output checks. The first run began at a one-minute load average of 0.72, above Blood's 0.5 threshold. The repeat began at 0.29 and ended at 0.32. CPU steal time ranged from 0 to 0.36% over the measured intervals including warmups. The runner samples load at each workload boundary. These are independent measurements with a Python runner.

| Workload | First 30, Slime / fastest Blood / fastest rg | Repeat 20, Slime / fastest Blood / fastest rg |
|---|---:|---:|
| Log regex | 11.78 / 18.86 / 43.29 | 10.82 / 17.92 / 41.07 |
| Numbered source lines | 23.66 / 26.42 / 32.20 | 14.74 / 17.40 / 23.13 |
| Tree count | 8.74 / 10.94 / 15.15 | 5.09 / 7.41 / 10.97 |

Source search varied most relative to the lead. Slimegrep beat the v3 Blood build in 41 of 50 paired rounds. These results apply to the three commands and inputs above. Slimegrep supports a smaller byte-regex language and skips hidden files without reading ignore files. The tested trees have no ignore rules that change the reference output.

The machine reported an AMD Ryzen 9 9950X, Ubuntu 24.04.4 and glibc 2.39. Slimegrep and bgrep used clang 18.1.3. The Slime compiler was a local development build and generated a release executable with speed optimization and x86-64-v3. The executable measured 37,824 bytes and dynamically links libc and libm. The generated Slime source SHA-256 was `1805078906f6b46d9eb53d2d57f24564e6cd215b30acfedfdebec67eab47969a`. Both bgrep 0.1.9 builds used Blood v0.0.23. Ripgrep 14.1.0 was Ubuntu's system package. Ripgrep 16.0.0 was built with Rust 1.100.1 and x86-64-v3.

## Run

Run from this repository on x86-64 Linux with Python 3.10+, clang, Rust, [Blood v0.0.23](https://github.com/anomalyco/blood/releases/tag/v0.0.23) and ripgrep 14.1.0 on PATH. These fish commands use a fresh output directory and build the CPU-matched binaries. The runner creates the generated corpus alongside the Blood source.

```fish
cargo build --release --locked -p slime-cli
env CPU=x86-64-v3 bash apps/slimegrep/build.sh
set root "$PWD/target/grep"
mkdir -p $root/source
curl -fLsS https://codeload.github.com/anomalyco/blood/tar.gz/f3fc22cb0beab5bef698feaf274a7d472deb61af | tar xz -C $root/source --strip-components=1
pushd $root/source
env BLOOD_CPU=x86-64-v3 BLOOD_CC=clang blood build bgrep.main --release -o $root/bgrep
env BLOOD_CPU=native BLOOD_CC=clang blood build bgrep.main --release -o $root/bgrep-native
popd
env RUSTFLAGS="-C target-cpu=x86-64-v3" cargo install --root $root/rg-v3 --version 16.0.0 ripgrep --locked --features pcre2
python3 -B bench/slimegrep/run.py --blood $root/source \
    --slimegrep ./target/slimegrep/bin/slimegrep --bgrep $root/bgrep \
    --bgrep-native $root/bgrep-native --rg /usr/bin/rg --rg16 $root/rg-v3/bin/rg \
    --runs 30 > $root/results.json
```

Pass `--rg16 /path/to/rg16` and `--bgrep-native /path/to/bgrep-native` to add extra builds. For equal time in each position, choose a run count divisible by twice the number of binaries. The JSON records binary hashes, platform, input hashes, medians and nanosecond timings in execution order.

## Timing

Every executable first has to return success and reproduce a fixed ripgrep reference digest. The log comparison is byte-exact. The compiler and tree comparisons sort output lines to allow different traversal order. Timed pipe runs also verify every output after stopping the timer. Tree counts go to the null device during timing, as in the original run.

Each tool gets three warmups. Measured rounds rotate the first tool every pair and reverse the order on alternate rounds. Wall time includes spawning a new process, reading files with warm caches, draining output and waiting for exit. There is no shell in the timed path. The runner sets `LC_ALL=C`, `TZ=UTC` and `BGREP_NO_CACHE=1` and clears `RIPGREP_CONFIG_PATH`.

On Linux the two single-threaded commands inherit affinity to logical CPU 2 when available, otherwise the first available CPU. The pipe reader can run on any allowed CPU. The tree uses each tool's default parallelism. On systems without affinity controls the single-threaded commands still receive `-j1`. The report records load averages without enforcing Blood's quiet-host threshold. Linux steal percentages use changes in /proc/stat on the pinned CPU or across the VM for the parallel case. VM contention can affect close results.
