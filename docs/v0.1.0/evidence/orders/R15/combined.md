# R15 after R06 integration

The R15 branch merged integration `7c7ab1255c5b6db229103506080d9e61b3a3cf25`
as `3f583ed1504d00735260f5956d8ee2a2709d15df`. The kit revision
below includes both the private replay fix and the R06 standard library.

## Failure ledger

| Observation | Cause | Correction and proof |
| --- | --- | --- |
| JSON content mismatch E0221 | R06 changed `std/a11y.slime`, invalidating the standard library path dependency in the stream parser | `7dbe3830` regenerated its lock with the merged compiler. The offline locked check and the parser consumer's debug, release and unused-dependency checks passed. |
| SDK had only 85,270 bytes of headroom on Linux | Native staging included standalone C regression drivers in both downloads | `e1715b9c` identified 25 drivers in the earlier SDK. The first staging change in `600f2c09` omitted all 25. |
| Installed smoke failed at `7dbe3830` | One of those drivers, `test_streams.c`, is required by `slime-smoke` | `5be76e72` reproduced the missing file. `824ed1f5` stages this driver explicitly. All 39 required native files match the checkout byte for byte. The other 24 drivers remain in the repository and retain their tests. |

The initial lock expected `a1a0fe48`. A new merged debug compiler built
with `cargo build --locked --offline -p slime-cli --bin slime` generated
`b252c7d5`. The regenerated file has SHA-256
`69fe015842ac4bf9ba9ae1b6ab13cc9971383d9c9cef5d4b675c94e87bd6b1ef`.
It matches the independently regenerated combined rehearsal at
`3946bc4e` byte for byte. Reproduce on a disposable checkout of
`600f2c09` before the lock correction.

```sh
cargo build --offline --locked -p slime-cli --bin slime
target/debug/slime check packages/stream_parser --offline --locked
target/debug/slime build packages/stream_parser --offline --release --lib --target web --out target/parser
target/debug/slime check packages/stream_parser --offline --locked
SLIME="$PWD/target/debug/slime" node packages/stream_parser/check.mjs
```

The first check must fail with E0221. The second must pass. The test
for installed runtime sources also requires each excluded file to have a
standalone C main. A future shared runtime source matching the test naming
pattern would therefore need explicit review.

## macOS ARM64 measurements

Revision `824ed1f5e3ef434dc7bd4e3ed5cf00d29c5b841d` was checked
in the detached checkout that exposed the missing smoke source. It had a
clean Git status and retained the previous build cache. The first failed
run and corrected run have separate logs.

```sh
CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=2 bash tools/dist/check-kits.sh
```

| Archive | Compressed bytes | SHA-256 |
| --- | ---: | --- |
| SDK | 8,602,168 | `74b25e2ed4d0a55f85faa2fd77c2430f1057de1855b9df42a301cabffcbbb8cd` |
| SDK symbols | 16,225,545 | `4270457a46ba15f6c404e3dcf6064a83f66db11bd1f5e16b343ac1a5305ba4d5` |
| Development | 12,268,046 | `2c50e92f7b1fd78e418482510a3e417e204cc3d000e4ebe9dd8387d4e5d33cdd` |
| Development symbols | 34,163,260 | `52c25f390b2800ef7f8c06f592d7dddd0fcd4fc95d625805558958f28a71f1bd` |

A second scratch extraction of this SDK was repacked with the 24 local
test drivers added. The same compiler, epoch and `pack_archive.py sdk`
produced 8,673,298 bytes, so the staging change saved 71,130 compressed
bytes. The scratch comparison was local only.

An independent run of `relocated.sh` with this extracted SDK passed all
20 immutable locks, the Unicode workspace and the aliased path in 18.35 s.
The installed compiler also passed `packages/stream_parser/check.mjs`
in 1.74 s and `tools/dist/verify-dispatch.sh` in 19.27 s.

The complete run passed in 693.19 s. Log SHA-256 was
`d6130f9088234084bc24f8336946cddd7f56410a2e6e033d17f85ce1135f89f0`.
All 12 packaging tests passed. The 62-package archive checks took 10.03,
7.06 and 7.46 s. Specializations took 1.43, 1.32 and 1.12 s. The SDK
retained 91 notices. Both extracted kits verified 39 shared runtime
files, passed all four peer controls, built the full example set and
completed rollback. All three Dispatch proofs in the gate measured
30 opens for the broken candidate, 32 for the snapshot and 30 for the fix.

Strict Clippy for the CLI binary passed in 22.41 s.

```sh
CARGO_BUILD_JOBS=1 cargo clippy --offline --locked --no-deps -p slime-cli --bin slime --message-format short -- -D warnings
```

## Linux x86-64

The [Linux smoke failure](https://github.com/robzilla1738/slime/actions/runs/52535627660/job/162540052973)
also reproduced the missing `test_streams.c` in the extracted SDK
on `7dbe3830`. Clang failed to open the file under
`share/slime/runtime/slime-rt-native`. This run failed before the
development kit and rollback checks.

The [hosted offline check for the corrected revision](https://github.com/robzilla1738/slime/actions/runs/52537000480/job/162544721226)
passed in 10 min 9 s. The job tested head `824ed1f5` merged as
`59e0c00c4c3b93e3db852c5c78b4be006bef7790` in the pinned Ubuntu
24.04 x86-64 qualification environment. It disabled networking after
fetching locked dependencies and ran the following command.

```sh
bash tools/dist/check-kits.sh
```

All 12 packaging tests passed. Each of three runs checked all 62
archived packages and specializations. The archive checks took 3.44,
3.47 and 3.50 s, and specializations took 0.85, 0.99 and 0.93 s.
The SDK retained 97 notices. Both kits verified 39 shared runtime
sources, passed all four peer controls, built the offline examples
and Dispatch, and passed rollback. All three Dispatch proofs recorded
30, 32 and 30 handle opens.

| Archive | Compressed bytes | SHA-256 |
| --- | ---: | --- |
| SDK | 9,869,611 | `ff8a61fe80471a28ee026751bc26f4576c507610c3a3ddbdb71a4d68012c9897` |
| SDK symbols | 14,800,239 | `554976b238ef12a2665d7a519574c340e7d1cdbd09268d898491b04f87662229` |
| Development | 14,726,338 | `e13de697c24f749f830a48f398970b20f07c8ff0300df1c3f4f01bb794e45a8e` |
| Development symbols | 31,827,021 | `1ca65856797cf4d7ccc7ca0ff0fc405f3c221c11f4fe4cd7e9ecbd11e8a3afa1` |

The SDK has 130,389 bytes of headroom under the decimal 10 MB limit.
The development kit is 1,002,302 bytes below 15 MiB. The hosted log
SHA-256 was
`0794c8c12fe200ce01e116143c7874b7735b1f9bd65beb170e53c6b107b9a5e2`.
No release or publication occurred.
