# R15 after the standard library changes

R11 merged via `ea7c0725fdfd5db290b12963bf95d6df8e3e1acb` on top of
the R08 corrections below.

| Failure | Cause | Correction | Proof |
| --- | --- | --- | --- |
| E0221 on `packages/stream_parser` | `std/str.slime` changed the JSON package hash | `30be20cd73b9e88638d34f8e955a387793a4e7f3` | The former lock expected `f167a243`. A clean, unlocked package build generated `a1a0fe48` and the locked offline check passed. |

The first unlocked build used the R08 CLI on an archive of the R11
merge. I repeated the regeneration using the candidate CLI freshly
built from `30be20cd` and a separate fresh archive. The two generated
lock files were byte-identical. On the Mac the candidate built in
55.59 s, all 62 projects passed in 8.34, 8.65 and 7.51 s, and
specializations passed in 1.25, 1.21 and 1.26 s. All 20 tracked
locks passed offline. The consumer test also passed. Repeat from
`30be20cd`, including the isolated archive step below with a fresh
output directory, then run these commands in Bash.

```sh
export CARGO_BUILD_JOBS=1
for run in 1 2 3; do
    cargo test --offline --locked -p slime-cli --test reproducible_locks --test specializations
done
SLIME="$PWD/target/debug/slime" node packages/stream_parser/check.mjs
git ls-files '*slime.lock' | while read -r lock; do
    target/debug/slime check "$(dirname "$lock")" --locked --offline || exit 1
done
```

The [Linux x86-64 run on R11](https://github.com/robzilla1738/slime/actions/runs/52523546515/job/162498749771)
tested merge `87ec29a549125ca28fc0943dc60e8bf74fd1b672` from branch
`30be20cd` and passed in 14 min 43 s. All three locked archive and
specialization controls passed. The SDK includes 97 dependency notices.
Both extracted kits passed the full example set, Dispatch and rollback
with networking disabled. Compressed SDK headroom was 104,522 bytes.
The development kit was 997,757 bytes below 15 MiB.

| R11 Linux x86-64 archive | Compressed bytes | SHA-256 |
| --- | ---: | --- |
| SDK | 9,895,478 | `7b7b522e33ea61baf9f91c307b81a961a4d89225c0fa3362ab6f1b154520b5eb` |
| SDK symbols | 14,682,557 | `18de2d296e01e45fdef1829b7d28a40699c19732e2f8387695ec7ab0f1e470d8` |
| Development | 14,730,883 | `5c04cfa60a1fc7f809d6fb61e194a6b3a35752ddced154f38fc8b1e416eb8e40` |
| Development symbols | 31,634,310 | `419ae33fd8d566438cbe98af2177012c890e2ed091424b7de1fa5afdf12f41ad` |

The hosted Mac run was still queued when I collected this result.
Local Mac archive measurements below are from the preceding R08 merge.
I ran the updated R11 CLI and lock checks locally, but have no R11 Mac
archive measurement yet. Future changes to any file in `std/` must
refresh the archived JSON path dependency again. These results cover
R15 only. Integration-wide release qualification belongs to R19.

## Verified R08 kits

The [Linux offline check](https://github.com/robzilla1738/slime/actions/runs/52520899852/job/162489810832)
tested merge `cf1d311020bc7544cc4313d9cb9669a777b3c86e` from branch head
`437894e6b4f79b9ddaeb0dffaaa367f2ca303ccf`. It passed all three archived
and specialization runs and all installation checks, including the
deliberately incomplete kit. Both extracted archives built all examples
and passed Dispatch and rollback with Docker networking disabled.
The SDK included notices for 97 dependencies.

| Linux x86-64 archive | Compressed bytes | SHA-256 |
| --- | ---: | --- |
| SDK | 9,871,076 | `dfd632338342b9145d8df5a4352cfd66ad9f30c9c48e29b0ef3c48972a7be799` |
| SDK symbols | 14,650,169 | `5ce6cff33806c0d4c84f48456b61aacdd1d78e0663e639ea01db5c38ac38a0b7` |
| Development | 14,725,605 | `41a2f98f847246d315cc468826edcb3700500ad21a6f3252b287c6fb77e396e5` |
| Development symbols | 31,630,421 | `6d76bf40de896b476d1280badaa9e3ae94d20d121f976d6729381695d49d6e30` |

The same branch head was checked in a clean detached checkout on the Mac
with `CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=1 bash tools/dist/check-kits.sh`.
The 12 packaging tests passed. All 62 projects passed three times
(11.09, 8.08 and 9.84 s), as did specialization (1.81, 1.39 and 1.68 s).
The SDK has 91 dependency notices. Both extracted kits passed the initial
isolated Dispatch proof, all four archive checksums and the ten examples.

| macOS ARM64 archive | Compressed bytes | SHA-256 |
| --- | ---: | --- |
| SDK | 8,637,212 | `6d48b6f9eba361456331928d0d1c58dfe8142d133f6410bfed8237ab760cfe58` |
| SDK symbols | 16,120,816 | `6c62395b718316a257c1eecd947daee42c706421a670aafcd62a7132466cd376` |
| Development | 12,294,395 | `e4b63aac0dae1075037f61829ba7f54cb618fa78bd721a047cce6c8d1f35fc56` |
| Development symbols | 33,989,330 | `7cd650c90f852834adfa991763fa3e8823b3341617e52e0c7913b57925ebf932` |

The SDK also passed rollback. The local run exited 1 after 987.14 s
in the final development-kit replay of the broken server. It correctly
identified version 2 instead of 1, but returned incomplete handle counts.
The earlier local trace below demonstrates one source of extra requests.
This particular failure did not preserve a trace, so its cause remains
unconfirmed. On the same archive, without rebuilding, running
`bash tools/dist/check-examples.sh dist/toolchain/slime-0.0.10-macos-arm64.tar.gz`
passed all examples, Dispatch (30/32/30 opens for broken, snapshot and
fixed), rollback and all negative controls. The development-kit failure remains intermittent. The Linux job ran the
complete check without a retry.

## R15 on the integrated HTTP changes

Branch head measured here is `437894e6b4f79b9ddaeb0dffaaa367f2ca303ccf`.
It includes R08 (`7c1b20db`) via merge
`e0492faa5d01133a1a93ec01a7f62c4314820078`. The two regressions and their
controls below extend the earlier work.

| Failure | Cause | Correction | Proof |
| --- | --- | --- | --- |
| A compiler copied out of a kit still created a Dispatch project. Its HTTP build tried Cargo. | Missing `share/slime` selected the source checkout | `723861d4` | `2b878bdc` gives the packaged compiler a valid installation, then only its own `bin`. The latter must reject the template and report the missing HTTP library. |
| E0221 on `packages/stream_parser` after merging R08 | `std/http.slime` changed the path dependency content hash again | `437894e6` | Locked check originally expected `90d6818e` but measured `f167a243`. The candidate regenerated only the JSON package hash. |

The packaged build sets `SLIME_PACKAGED` at compile time. Rust tracks
that setting for the CLI and the LLVM driver. Both refuse missing resources
without consulting the checkout or invoking Cargo. Development builds
from source retain their original behavior. The failure was reproduced
on the build host with the retained development kit from `2a1bc849`.

To reproduce the lock regeneration without modifying an existing lock in
the checkout, run the following in Bash from the merged tree.

```sh
cargo build --locked --offline -p slime-cli
mkdir -p target/r15/refresh
git archive HEAD -- packages/stream_parser std |
    tar xf - --exclude='packages/stream_parser/slime.lock' -C target/r15/refresh
target/debug/slime build target/r15/refresh/packages/stream_parser \
    --offline --target web --lib --out target/r15/refreshed
diff -u packages/stream_parser/slime.lock target/r15/refresh/packages/stream_parser/slime.lock
```

On the same Mac as below, the candidate CLI built in 33.85 s. All 62
projects passed three times in 8.98, 7.96 and 8.62 s. The specialization
test passed in 1.53, 0.97 and 1.14 s. The standalone streaming consumer
and all 20 tracked locks passed after regeneration. Reuse the commands
below with `CARGO_BUILD_JOBS=1` and `cargo test --locked --offline`.

## Earlier verification after integration at 93de8585

The work branch already included the lock correction from `0c26526e`.
The last review requested three new runs on the merged tree. Merge
`018250d59cce71892fc7653b26c06856cb5b71d6` brings that tree up to
`93de8585159319cd3ec531e8016bdc7ceed383ed`. The compiler, package
sources and tracked locks remained identical across the packaging changes.

## Correctness and locked examples (A01 and ticket 22)

On Apple M5 Max, macOS 27.3.1 ARM64, Rust and Cargo 1.100.1,
LLVM/Clang/LLD 23.1.8, Node 26.15.1 and Python 3.15.3, run from the repo root.

```sh
tools/check_env.sh --verify
export CARGO_BUILD_JOBS=4
for run in 1 2 3; do
    cargo test --locked -p slime-cli --test reproducible_locks --test specializations
done
SLIME="$PWD/target/debug/slime" node packages/stream_parser/check.mjs
git ls-files '*slime.lock' | while read -r lock; do
    target/debug/slime check "${lock%/*}" --offline --locked || exit 1
done
```

All required toolchain probes passed. All 62 projects passed in every run
(7.41, 5.86 and 5.48 s). Specializations passed three times (1.04, 0.91 and
0.99 s). All 20 tracked locks passed separately. The JSON streaming consumer
passed the release and debug checks and the unused-dependency control.

## Installation and size (A16)

| Failure | Cause | Fix | Independent reproduction |
| --- | --- | --- | --- |
| No recoverable line tables in distribution output | Both packagers stripped the compiler without preserving its source lines | `99625476` | `bc735291` establishes the source line and executable output control |
| Missing dSYM in both real Mac packages | Cargo exposes a relative link into the build tree, so copying that link leaves the extracted bundle without symbols | `2a1bc849` | `86bdd0ee` fails on the relative link while the direct bundle control passes. Both pass after the fix. |

The compiler build requests line tables, remaps Rust build paths and native
registry paths, and keeps the debug information in a second archive.
On macOS the staging script copies the actual DWARF file and checks its
UUID against the installed compiler after stripping and signing. On Linux
it extracts the debug sections and adds the matching GNU debug link.
The two manifests have distinct names so both archives can be extracted
into the same directory without replacing either manifest.

```sh
python3 -B tools/dist/test_stage_compiler.py
python3 -B tools/dist/test_pack_archive.py
python3 -B tools/dist/test_compare_toolchains.py
shellcheck tools/dist/{build-compiler,stage-compiler,check-examples}.sh
actionlint .github/workflows/offline-kits.yml
CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$PWD/target/compact" bash tools/dist/package-kit.sh
CARGO_BUILD_JOBS=1 SLIME_DIST_OUT=dist/toolchain bash tools/dist/package_toolchain.sh --verify-compute
python3 -B bench/v06/w8/check-kit.py dist/slime-*.tar.gz
bash tools/dist/check-examples.sh dist/slime-*.tar.gz
bash tools/dist/check-examples.sh dist/toolchain/slime-*.tar.gz
```

The symbol fixtures (2), packer tests (2), toolchain comparison tests (8),
ShellCheck and actionlint passed. The two initial package builds failed on
the dSYM link after 253.07 s and 275.78 s respectively. The corrected
Mac builds use `2a1bc8494e62cfa997bb7e7c6d4796e9c5233add`.
The next change `f5b753d0` extends the link test to Linux too.

### Local Mac

The corrected development kit passed isolated compute and extraction in
180.68 s. The installed compiler and dSYM match UUID
`53AD2EE8-60C6-36FD-A1A4-2D933A5CA1E5`. The checksums and manifests
passed. There is one runtime archive, `share/slime/lib/libslime_net_ffi.a`.

| Archive at `2a1bc849` | Bytes | SHA-256 |
| --- | ---: | --- |
| Development | 12,263,456 | `e064889dcf824cc0fbd0805fe092303f7b507d2ab04fceeb698ca39be1cd9458` |
| Development symbols | 33,914,612 | `9a785eb7bceb20e8e160ddb06290102c256a7a4f8377f409f574a84ddb84733d` |
| SDK, local verification failed | 8,621,599 | `8b5bbb8183cac70b25cce8518d2823b811c39e94e3393f0cbf2af80091cd3bc3` |
| SDK symbols | 16,088,828 | `bc76d7ce2d191c0248228301704b43ad48c8b19f61d9524958c71d0632c2f5fb` |

The local SDK passed smoke checks but failed Dispatch verification on
the fixed candidate after 472.02 s. The packager correctly withheld
the archive. Both runs against the extracted development kit passed all
ten examples then returned an inconclusive replay, once on the fixed
candidate and once on the broken control. Running the following against
the retained development kit passed upgrades, rollback and Dispatch,
including 30, 32 and 30 handle opens on broken, snapshot and fixed. The
browser bundle was 44,023 bytes gzip.

```sh
export SLIME="$PWD/<extracted-kit>/bin/slime"
bash tools/dist/check-upgrade.sh
bash tools/dist/check-second-project.sh
bash tools/dist/verify-dispatch.sh "$SLIME"
```

To inspect the inconclusive result, generate the Dispatch project and
repeat the recorded incident on a freshly compiled server.

```sh
"$SLIME" new routing --template dispatch
"$SLIME" build routing/apps/dispatch/server --release --record-runtime --offline --out build
"$SLIME" test routing/apps/dispatch/replay/incident.slime --offline --candidate build/dispatch --json
```

Four new runs recorded six requests and 30 opens. The fifth capture had
an unsolicited `GET /` (404, request ID `req_1`) between `cancel` and
`repeat`. That run recorded 31 opens and correctly rejected the extra
traffic. Its temporary trace was read through a separate open descriptor
(SHA-256 `b5fd2b2dee2270c1c6e5bfe227edcc87a6a77d8bb28fd4f11c28d9fc8ae27ce7`).
The earlier temporary traces had already expired, so their cause is
unconfirmed. No check was removed or relaxed.

### Hosted kit verification

The [first Linux x86-64 proof](https://github.com/robzilla1738/slime/actions/runs/52515807045)
on merge `5555115d90a0f38a04f142285c79bf01783fc184` passed in 11 minutes.
The 9,854,393 B SDK includes notices for 97 third-party packages and the
14,686,942 B development kit passed isolated compute. Both extracted
archives passed Dispatch and rollback in a network-disabled container.

The [second Linux proof](https://github.com/robzilla1738/slime/actions/runs/52517016640)
on merge `154220315b676873a5ba14d65344bf8f3263386e` verified the linked
compiler case twice (both fixture layouts), both lock regressions three
times and both complete kits in 10 min 52 s. SDK 9,854,075 B, development
14,686,942 B. The development kit and symbols hashes matched the
previous Linux run.

`8d056238897e3c5b115ed17e38010d92645bdb40` shares one verification script
between both hosts. On a fresh checkout with the locked dependencies
cached, run `bash tools/dist/check-kits.sh`. It checks the symbol staging,
repeats both regressions three times, builds both archives, checks each
digest including symbols, extracts each kit and exercises the examples
with a fresh home and a guard that fails if Cargo runs. The SDK examples
must also match the archived sources. Nine examples build in release mode
for their native, browser or audio target. All five landing-flight tests
run, and its release build must reject development-only Replay with E0590
per [the existing contract](../../../../v0.3-compat.md).

[Linux hosted job](https://github.com/robzilla1738/slime/actions/runs/52518013413/job/162480028486)
ran in 599 s on the merged revision
`1942a8a7d51d645c52881c71a4da82ebd4729f79` with Rust 1.100.1, LLVM 23,
Python 3.12.3 and Node 24.24.0. All three archived-project and
specialization pairs passed. Each extracted kit passed the full set
above. The SDK saved 507,819 bytes from the 10,361,714-byte baseline.

| Linux x86-64 archive | Bytes | SHA-256 |
| --- | ---: | --- |
| SDK | 9,853,895 | `8eaf030642f3125cf620d80373f4f7665d8d69d59e09935fab67a0877716c8ea` |
| SDK symbols | 14,629,677 | `5db0b8e741a4b513830ea4b0bbb42964a9aa85e3c7d8447fa18f6454625a67a0` |
| Development | 14,686,942 | `7cc42a075ac4c8cd38ee0fb509e85516354d9e83d81d29a0da41c0290339902f` |
| Development symbols | 31,542,382 | `d41e4099763fc95327388b9960b869d7c7cf619b60851df504a3d6dc4b0f77d7` |

## Separate findings

- The historical W7 pin remains unchanged. Running
  `node bench/v03/w7/public.mjs verify` still reports an importer source
  count of 2,707 vs 2,699 in the first case. The eight added lines are
  the entry point introduced in `80fb946e`. The prior preview failure
  remains open. This is separate from the locked package and kit checks.

## Local log digests

```text
3c281d1ca18a1f6541b363ebb5493ff6752f71623a4c56cc86a89e524c557c17  linux5.log
237e75ef8cf1d8a83f79136fc004ab3ea4e4e43ea596e36a07efa00e0fbeb56f  r11-build.log
3516127bf977425f313e237c70e3b9330cc51c9b8fa73ec02931ac7f3f8e0d6b  r11-candidate.log
0d30fa696a134f6251f3b3af12f448d9d83a4b852791df5d7821cf2a99343b1d  r11-locks.log
87e62608b12c058852326223b4dacd3250dcd302b3de9d0d1848c8cd56487fcd  r15-local.log
428738126f579d58254e9d21d1eca59cec0b512028b48976d5617381f8f042c9  r15-devkit-2.log
7dbc6c984faf93448b0b560b50509b19d4c21482dbe17c97338df49e844c3cc7  linux4.log
a38180e5962f0b434c6b88f25d7df7e87cc515b63a753083c86907e094d32b45  r11-control.log
209b89b44c7184e121872f63fee030c07e7d2500fe6d8981eb59b4c2c50cf34f  r11-refresh.log
0b2cc277734c234a5a15dbefba93d840df63e2fd06e0ff69779d49e95f84b8ff  locks.log
a45d6f764747fdf2fb62863322a9b3d4eb5e3ab8cd15f544668cf155cd1212b9  controls.log
afc8dba9c1e49b7276f40c1e1171663f8d19647141dbe5529757a3277c4be8a3  sdk.log
aa050b24f47e30f4264af46f3f6a59e0233b8248768bff9e3f7a69e9a2a6b048  devkit.log
7d14a123084461bfd7ce78b3fa617a2cae79d940c1d6ef4c756924cb5dba6657  symbol-before.log
694abd2ab155f070b74824c652e8008008b862f48d6f517277551e36f7fb5200  symbol-linked.log
0833ad6cc6fee610d43ed99ff18b5b4b0c57241aac918d8f5d6ec9d138afd4d5  w7-before.log
8eb67e7895c1a7fb570ce0bde1c4e810556b8c2cb388db1408f5b584ee9ba5b9  sdk2.log
193ff4b785d9eef96148ec9ac9cd786da21abab062f827c753162d03ae2d1697  devkit2.log
9eabaec5692118b582a7afc5242162171e72350876a9c2bffa1efc90967aade7  devkit-examples.log
4ab9155ee7f31782c321e5d5a502aa069a54cb170f16d50d34ae714d34a20de6  devkit-examples2.log
c3976c5e5d2596fec9dea9703e2631e8762db56617a7574a96c145e40b2c6a3c  devkit-retained.log
3a9ce526a4a13b0f2908556db5953233b1ae2c08ae8e272cb8694d850c9d16dd  replay-sample.log
1c70c9880ffdf3e280decbd8a8e87449df2f962a8106ad25f9986c2b79833f62  linux1.log
392ded7d6c49f694fa3c0b3ef3735f073dead21c2b6dea71a0fd38efa2308a15  linux2.log
a97f72512a880ced70d2152b5c7655a8c84e674c6d8e81bc098247549fe3e6fe  linux3.log
676652b96eae545cab79bb7f11b9f8594ebca2f699ecbed9a38b391e58b3d36d  missing-share.log
5fdcf7596ac46950a150dc226a1bd2aa7df949dda85b784452c948b9c4cf242d  missing-share-control.log
d09696c0c37bc84b12c9ff53e3b166bb9c433b50c89aefddd3a58d2fa864207e  http-lock-control.log
dbe9cf68d65c2fd7c3c80c0997a8a19c032a8427aef709ac836d279d5cd6ae02  debug-refresh.log
0b50ed9b76f187265124870cef6f265715dfa9cd1594a74f02e65aef451d5419  refresh.log
061468214be702a455cc42768330e8ad9014cb36e6eadca0411158de15c55366  r08-locks.log
```
