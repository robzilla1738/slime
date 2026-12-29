# Lens SDK compatibility after the version reset

The [historical control](historical.json) came from an isolated copy of commit `8a6c0eeb4e5559ced726ad2a34f31ae314681325` with its original 0.4.0 compiler built in debug mode. The current [Mac ARM64](mac.json) and [Linux x86-64](linux.json) controls used 0.0.6 release builds. Each generated native and web libraries in release mode. The Mac revision identifies the checkout base with local changes. The Linux revision identifies a temporary packaging fixture assembled from local source files. Compiler hashes identify the builds that actually ran.

| Public control | Prior Mac | Current Mac | Current Linux |
|---|---:|---:|---:|
| Lens archive, bytes | 50,943 | 54,036 | 55,080 |
| Wasm, bytes | 29,418 | 28,296 | 28,296 |
| JavaScript runtime, bytes | 27,561 | 40,720 | 40,720 |
| Passing reference clients | 3 | 3 | 3 |

All three ran the same C11 and C++17 clients under AddressSanitizer and UndefinedBehaviorSanitizer and the same TypeScript 5.9.3 client against Wasm. The native library itself is outside the instrumentation. Mutation checks rejected incorrect field offsets. The Wasm shrank by 1,122 bytes while the complete Mac archive grew by 3,093 bytes. The web runtime now includes more detailed trap reports.

The [prior inventory](../../v03/w8/pins/055b99cd12067c7306999b0c153e669794203db79786b303aa920295bc69835c.json) and [0.0.6 inventory](../../v03/w8/pins/daea50d412db57ee6e139c6a5c095f6dc24a017339166cde5942d5a390bc7362.json) differ in two of 23 inputs. The Lens lock changed only its toolchain line. The other change is the web runtime.

The [0.0.8 inventory](../../v03/w8/pins/f77305c8f5a8d3aa23d2a907923997bc25be92d2fee65eb9e3cd97ddad4742b0.json) updated the Lens lock to declare both native and web targets and name the 0.0.8 toolchain. The [0.0.10 inventory](../../v03/w8/public-pin.json) changes only that toolchain line. The package source, contract, reference clients, public tasks, consumer, archive builder and registration code stayed fixed. No private study was run. A new registration requires independent review.

## Reproduce

Run `node bench/v06/w8/verify.mjs` to check the saved reports and pinned inputs. The JSON reports omit the local temporary archive path. Rechecking report hashes cannot recover or verify the original binaries.

With LLVM 23, the Clang sanitizer runtimes and Node 24 available, run the following from the repository root.

```fish
cargo build --locked --release -p slime-cli
npm ci --prefix apps/lens/web --ignore-scripts --no-audit --no-fund
bash tools/dist/check-lens.sh
```

The test checks the relocated installation and rejects a development payload inside an SDK wrapper. On Linux x86-64 it also builds the release member inside a minimal SDK fixture, verifies the inner and outer archives, runs the installed smoke clients, and rejects a modified compiler even after recomputing the outer digest. The complete offline kit has a separate size limit and smoke suite.

## Complete offline kits

The [Mac log](mac-kit.log.txt) and [Linux log](linux-kit.log.txt) start at notice generation. Local home and temporary directory names are shortened. These are development builds from two separate clean fixture commits containing the local compiler, packaging and runtime inputs. Their revisions are local to the fixtures. They do not establish a release from a single published commit.

| Offline kit | Compressed bytes | Bytes to the 10 MB boundary | Manifest entries |
|---|---:|---:|---:|
| [macOS ARM64](mac-identity.json) | 9,562,126 | 437,874 | 221 |
| [Linux x86-64](linux-identity.json) | 9,957,790 | 42,210 | 234 |

Both extracted kits built a worklet and a CLAP plug-in from the bundled example. They passed the installed package, native, browser, relocation, upgrade, downgrade and tamper checks. Each contained all 69 CLAP headers. The [installed Linux Lens member](linux-installed.json) also passed the three reference clients. The Mac kit has no embedded Lens member.

Linux controls with the earlier runtime inventory measured 11,077,562 bytes with ordinary release optimization and 10,124,452 bytes with full link-time optimization and one codegen unit. ThinLTO with the expanded runtime measured 11,424,489 bytes. All three failed the 10 MB limit. The final Linux build used full LTO and libdeflate 1.19 at level 12. The packager compares every decompressed byte against the staged tar before accepting the archive. New compiler versions, extra examples and future changes could exhaust the remaining space.

See the [builder guide](../../../tools/dist/README.md). Run `python3 -B bench/v06/w8/check-kit.py PATH_TO_ARCHIVE` with its checksum sidecar present to compare the full file manifest, embedded runtime, guide, sample source and Lens identity with the checkout. The archive and checksum must come from a trusted build.

### Installed Linux watcher

The [standard compiler](linux-standard.jsonl.gz) ran first, followed by the [optimized SDK compiler](linux-sdk.jsonl.gz). Each ran `node bench/v06/check-watch.mjs COMPILER 1000 100` against the same F100 inputs. The standard compiler's SHA-256 was `1438473cf8174ebf500c382ac21838f185db806d3e385c2f03ba832238630824`. The optimized compiler hash appears in the Linux identity file.

| Save through CLI diagnostics | Standard p50 / p95, ms | SDK p50 / p95, ms |
|---|---:|---:|
| Comment, 101 saves | 4.79 / 8.01 | 4.86 / 6.34 |
| Private edit, 100 saves | 4.50 / 7.77 | 4.71 / 7.96 |

Both medians and private-edit p95 rose slightly. A single sequential run cannot establish a performance difference. Both compilers also matched 15 cold checks across the replacement suite. These timings include in-place writes and exclude HTTP and the browser. The [macOS editor saves](../f100/signature/README.md#editor-saves-on-f100) still miss their deadlines.

### Mac development recheck after task cleanup and column mask reuse

The [new fixture](mac-combined-identity.json) measured **9,583,599 bytes** with 221 manifest entries and 69 CLAP headers. The [installed checks](mac-combined.log.txt) covered relocation, upgrade, downgrade and tamper rejection. The extracted compiler also passed `runtime-generics.mjs` and `watch-expressions.mjs`. The isolated local fixture commit contains the SDK build inputs from the working tree. It is not a published tag. The Linux measurement above predates these compiler changes.
