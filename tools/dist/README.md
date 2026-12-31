# Build Slime distributions

Run these commands from the repository root on the target host. Both scripts
package a stripped native `slime` binary and the sources it needs for native
and browser builds. The target toolchain and system libraries stay on the
host. Neither script publishes a release.

| Script | Source and contents | Hosts | Compressed archive limit |
|---|---|---|---:|
| `package_toolchain.sh` | Runs a locked release build and stages the exact executable Cargo reports, including with a custom target directory. Stages the CLI, runtime sources, Slime skill, license and `SHA256SUMS` for extraction checks. Set `SLIME_DIST_OUT` to retain the verified archive and checksum. | Linux x86-64 and ARM64, macOS x86-64 and ARM64 | Fewer than 15,728,640 bytes (15 MiB) |
| `package-kit.sh` | Builds from a clean committed `HEAD` with `git archive` and Cargo `--locked --offline`. The filename includes the compiler version and abbreviated commit, and the kit records the full commit. Adds the standard library, examples, sample packages, docs, tools, notices and `files.sha256`. Linux also gets the Lens embedding SDK. Writes the archive and its `.sha256` sidecar to `dist/` after the extracted smoke test. | Linux x86-64 with glibc, macOS ARM64 | Fewer than 10,000,000 bytes (10 MB decimal) |

## Prerequisites

- Use Rust and Cargo suitable for the checkout (`slime-cli` declares Rust
  1.98 or newer). For native macOS executables and Metal shaders, Apple Clang
  (for example Xcode Clang 21) and the system tools suffice. LLVM/Clang 23 with
  LLD 23 (`clang`, `clang++`, `wasm-ld`, `llvm-split`) are used for
  WebAssembly builds (`wasm-ld`), parallel native `--codegen-units`
  (`llvm-split`), and deterministic cross-OS release builds. Have Bash, Git,
  tar with gzip and XZ support, a SHA-256 utility, `ar` and `strip`. Use Node 24
  for the checks and Python 3 with `lzma` for kit packaging and smoke tests.
  On Debian and Ubuntu install `xz-utils` for GNU tar.
- On Debian or Ubuntu Linux, provide `build-essential` and `binutils` for
  the native tools and libc/C++ headers. On Linux x86-64 both toolchain
  profiles also require `libdeflate-dev` at package time. The installer
  reads ordinary gzip archives. The LLVM packages used by CI are
  `llvm-23`, `clang-23`, `lld-23` and `libclang-rt-23-dev`. Put
  `/usr/lib/llvm-23/bin` first on `PATH` so the unversioned tools resolve
  to that installation.
- The standard Linux x86-64 installer keeps the workspace release profile.
  Its final link uses LLD to group similar functions for gzip compression.
  A separate `standard` directory under the Cargo target directory keeps
  this installer executable separate from the release CLI used for timing.
- For the offline SDK kit (Linux and macOS), `package-kit.sh` enables fat
  LTO and one codegen unit for the Rust release compiler while retaining
  unwinding and the compiler backends. [Kit overrides](linux-kit.toml),
  [Linux x86-64](linux-x86-kit.toml) and [macOS ARM64](macos-kit.toml)
  profiles optimize the CLI, support crates and dependencies for size while
  keeping the VM, numeric kernels and scheduler at release speed. Slime program
  optimization levels stay unchanged. Both platforms compress the complete
  sorted tar stream once using XZ preset 9 and verify a byte-for-byte round
  trip before extraction. The compact Linux compiler uses LLD's safe identical
  code folding. Linux kits use XZ's standard x86 filter to compress relative
  calls, which works with the same extraction command on both platforms.
  Identical sources remain independent files with
  their own manifest entries.
- On macOS, install the Xcode Command Line Tools for the SDK, Apple Clang
  (sufficient for native macOS builds and Metal shaders), system linker,
  `strip` and `codesign`. For WebAssembly (`wasm-ld`), parallel
  `--codegen-units` (`llvm-split`), or matching CI's deterministic release
  builds, install Homebrew `llvm@23` and `lld` and put them before the Xcode
  tools on `PATH` (CI checks both major versions). The Mac kit uses ad hoc
  signing. The system tar can extract XZ archives.

## Build and check

For the toolchain verification archive, first rebuild the checkout's CLI.

```fish
cargo build --locked --release -p slime-cli
bash tools/dist/package_toolchain.sh --verify
```

`--verify` extracts the archive, checks its hashes, then runs the guide
and package smoke test in a temporary directory with an isolated home.
`--verify-compute` adds a WebAssembly compute build and exercises its CPU
binding in Node. `--verify-preview` adds compiler
identity, test-plan, edition, replay, native reuse and audio cartridge
checks. Preview needs Chrome or Chromium at one of the paths detected by
the audio test and a C/C++ toolchain. These checks use the host tools and
local fixtures.

The optional `--compact` toolchain uses the SDK compiler profile on
macOS ARM64 and Linux x86-64. It builds offline under a separate
`compact` target directory, retains all backends and uses the same
runtime staging and extracted tests. The archive must be under
10,000,000 bytes. Standard packaging keeps the normal release profile.
The flags on the compiler build do not change how Slime optimizes your
application. Compiler performance should be measured separately.

Use separate output directories because the installer expects the same
filename for both profiles. Run these from the same source revision.

```fish
env SLIME_DIST_OUT=dist/standard bash tools/dist/package_toolchain.sh --verify-preview
env SLIME_DIST_OUT=dist/compact bash tools/dist/package_toolchain.sh --compact --verify-preview
python3 -B tools/dist/compare_toolchains.py --checkout . dist/standard/slime-*.tar.gz dist/compact/slime-*.tar.gz
```

The comparison reads both archives without executing them. It checks
the checksum sidecars, manifests, modes and identical runtime payloads.
The compiler and its manifest may differ. With `--checkout .` it also checks
the workspace version and matches the mode and content of each staged
Dispatch file against `apps/dispatch/example.files` and its source. This
catches equally stale examples in both profiles. Omit this option only for
a payload comparison independent of a checkout. Use the preview checks above
for behavior.

To retain the archive for `tools/dist/install.sh`, set `SLIME_DIST_OUT` to
an output directory. The script writes `slime-<version>-<target>.tar.gz`
and its `.sha256` sidecar after the checks pass. Setting the directory
without a verification flag selects `--verify`. Relative paths resolve
from the directory where you invoke the script.

```fish
env SLIME_DIST_OUT=dist/toolchain bash tools/dist/package_toolchain.sh --verify
```

For a distributable kit, check out the intended commit with no tracked
modifications. Populate the Cargo dependency cache before going offline,
then run the wrapper for your host.

```fish
cargo fetch --locked
bash tools/dist/package-linux.sh
```

On macOS ARM64 use `bash tools/dist/package-macos.sh` in place of the
Linux wrapper. The kit build uses the archived commit and cached Cargo
dependencies. It checks the extracted kit outside the checkout, including
its manifest, generated C client, bundled browser output, offline
dependencies and upgrades. After delivery, verify the archive digest
from a trusted channel before extraction, then run the installed
`bin/slime-verify` and `bin/slime-smoke`. The SDK filename includes the
revision and ends in `.tar.xz`. Extract it with `tar -xJf`. The checker and
offline example suite also accept legacy `.tar.gz` SDKs.

## Debug symbols and offline checks

Each retained kit has a matching `.tar.gz` archive under `symbols/` with its own
SHA-256 sidecar. The compiler download stays stripped. The companion
contains Rust line tables for crash reports. Verify both digests and
extract both archives into the same directory to debug. macOS matches
`bin/slime.dSYM` by UUID. Linux looks up `bin/slime.debug` through the
executable's GNU debug link. The companion has its own `symbols.sha256`
manifest so extracting it leaves the kit manifest intact.

Run the offline checks from the matching checkout, once for each trusted
kit archive. They use a fresh home directory and block Cargo. The SDK
check also compares its shipped examples with the committed sources.
The landing-flight replay fixture runs all five tests in the VM and must
reject a release build with E0590. Other examples build for their
respective web, compute, audio and native targets. Both kits must build
Dispatch and pass the offline upgrade and rollback exercises.

```fish
bash tools/dist/check-examples.sh dist/slime-*.tar.xz
bash tools/dist/check-examples.sh dist/toolchain/slime-*.tar.gz
```

The Offline kits workflow runs `bash tools/dist/check-kits.sh` on macOS
ARM64 and Linux x86-64. It repeats the lockfile regressions three times
and builds both archives with Cargo offline. The Linux container also
disables networking after Cargo fetches the locked dependencies.

## Release qualification

Run CI manually on the frozen ref or start a push to main with a commit subject
beginning with `release: `. Both enable the complete source campaign, offline
kits and 10,000-edit comparisons. Use the `distributions-linux-x86-64` and
`distributions-macos-arm64` artifacts from that same run. Check their archive
hashes against the respective `wasm-linux` and `wasm-macos` preview logs.
The Mac artifact includes the demo ZIP. Verify its files against `sizes.json`
and take the installer from the tested commit.
