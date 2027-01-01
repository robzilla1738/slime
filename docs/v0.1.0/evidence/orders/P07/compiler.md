# P07 · Local compiler companion and C header imports

The macOS ARM64 companion uses the installed LLVM and LLD 23.1.8. Its loader paths refer to the new installation. It includes LLVM, LLD, Z3, Zstandard and Slime notices. No vendor binaries are tracked or published. See [installation details](../../../../../tools/toolchain/README.md).

The machine ran Darwin 27.3.0 arm64, Rust 1.100.1, Python 3.15.3 and Slime 0.0.10. The branch started at 68a02adc. The packaging implementation is dc313f54 and the header matcher is 61570366. Set CARGO_TARGET_DIR to an absolute scratch directory. Use matching LLVM, LLD and Rust installations first on PATH.

## Fallback controls and package

At 9d403bd6 the unbundled control passed and two requests for broken installations incorrectly succeeded with the host compiler. The initial Slime executable SHA-256 was `36f2cb4066215ad4a289932ea994b4747220749962790add8d4c95f868f54291`. At dc313f54 all five checks passed in 6.70 s. Missing notices prevent staging, broken installs refuse C and C++ imports and both native and web builds reject a lost compiler. The existing C++ CLI test and all four archive tests passed. Strict Clippy passed for the three touched crates.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --locked --offline -p slime-cli
SLIME_BIN="$CARGO_TARGET_DIR/debug/slime" python3 -B tools/toolchain/tests/test_compiler.py -v
cargo test --locked --offline -p slime-cli --test p07_closure_bind_cli
python3 -B tools/dist/test_pack_archive.py
cargo clippy --locked --offline -p slime-llvm -p slime-cli -p slime-interop --no-deps -- -D warnings
export SLIME_DIST_OUT="$CARGO_TARGET_DIR/dist" SLIME_STANDALONE_TARGET_DIR="$CARGO_TARGET_DIR/standalone"
time bash tools/dist/package_toolchain.sh --with-clang --verify
```

The full packaging command took 307.26 seconds including the optimized compiler build. The guarded core weighed 15,364,492 bytes (SHA-256 `c45ebc376a1076d5071c4457752f8c6799cdddb797d5305ef8e9cedf50483eee`). The separate compiler weighed 90,933,475 bytes (SHA-256 `ee0740ba0e936fe43351356e31443738b92089f911f15f4b04e6a934b1a9bc43`). The local packaging log SHA-256 was `b789a74ed321342f1a266461f8fac1996aea3ea0b818cccfbbd9c8203ea81717`. These measurements predate the header matcher fix below.

All three installed checks passed in 6.56 s with only the prefix bin directory on PATH. Both Clang resource and linker queries resolved inside the bundle. Native code printed 42, a C caller linked the Slime static library and checked its result, and the generated C++ bridge returned 42 via ctypes and rejected a null output. Native and Wasm builds each changed from cache miss to hit on the second invocation. The standard isolated Slime test passed. Reverse extraction verified 2,049 companion entries and 184 core entries with independent manifests.

```sh
name=slime-0.0.10-macos-arm64
reverse="$CARGO_TARGET_DIR/reverse order"
mkdir -p "$reverse"
tar -xzf "$SLIME_DIST_OUT/$name-clang.tar.gz" -C "$reverse"
tar -xzf "$SLIME_DIST_OUT/$name.tar.gz" -C "$reverse"
(cd "$reverse/$name" && shasum -a 256 -c clang.sha256 && shasum -a 256 -c SHA256SUMS)
env -i PATH=/nonexistent HOME="$reverse" "$reverse/$name/bin/slime-cc" clang --version
env -i PATH=/nonexistent HOME="$reverse" "$reverse/$name/bin/slime" --version
```

## Real header controls

At 71de5f53 SQLite, zlib, stdio and SDL passed. Slime generated an invalid unary call to a libpng cleanup function requiring pointer slots and extra arguments, and misidentified an OpenSSL callback setter as a destructor. An independent alias fixture exposed both failures. A caller-allocated open and close pair added at 0fd5b30a caught an overly restrictive intermediate matcher. The final matcher counts pointer layers through aliases, accepts compatible new and free pairs, and keeps the complete raw declarations for complex APIs. Clang preprocessing errors propagate.

At 61570366 the debug CLI used a copy of the extracted compiler payload. The six generated packages all passed the Slime checker, retaining representative symbols, in 7.31 s including the alias and caller-allocated controls. The five original bind and audit tests and strict interop Clippy passed. The debug compiler SHA-256 was `d61611dce0e843fe9a1ed75867412faa81b7c11545b7090be69f1a5c8b026f86`. The header run log SHA-256 was `949e2a56396988b8649a804d866a55a4c8a6c7946fa8a7200fe43753701ba520`.

| Unmodified header | Functions | Inferred linear handles |
| --- | ---: | ---: |
| SQLite | 283 | 5 |
| zlib | 80 | 2 |
| stdio | 72 | 1 |
| libpng | 256 | 0 |
| OpenSSL 3 | 1,712 | 28 |
| SDL 3 | 1,215 | 27 |

```sh
cargo build --locked --offline -p slime-cli
cargo test --locked --offline -p slime-interop --test bind_and_audit
cargo clippy --locked --offline -p slime-interop --no-deps -- -D warnings
prefix="$CARGO_TARGET_DIR/final-test"
mkdir -p "$prefix/bin"
cp "$CARGO_TARGET_DIR/debug/slime" "$prefix/bin/slime"
cp "$reverse/$name/bin/slime-cc" "$prefix/bin/slime-cc"
cp -R "$reverse/$name/libexec" "$prefix/libexec"
python3 -B tools/toolchain/tests/headers.py --slime "$prefix/bin/slime" --sdk "$(xcrun --show-sdk-path)" --png /opt/homebrew/opt/libpng/include --ssl /opt/homebrew/opt/openssl@3/include --sdl /opt/homebrew/opt/sdl3/include
```

## Remaining qualification

The Apple SDK, system libraries and OS utilities are host inputs. The tests isolate PATH on a development Mac. They do not prove operation on a Mac lacking development tools. Other architectures and systems, complete header coverage, live calls across all libraries, direct-call parity, other host packages and large C++ replacements remain open. The compiler companion adds its full size to a combined installation. No distribution or release approval is claimed.

## Symlinked command correction

At 8680fcd5 an independent mixed C and C++ link test failed through a symlink and a separate Slime CLI symlink selected the alias directory. At f113023b the shared resolver follows the actual installing executable while preserving Clang's driver names. All four installed checks passed in 12.77 seconds and the reviewer's empty-PATH mixed object test passed. Strict Clippy passed for LLVM and interop. The test used the unpacked companion payload and rebuilt both entry points. Archive measurements above predate this correction.

```sh
linked="$CARGO_TARGET_DIR/final-linked"
mkdir -p "$linked/bin"
cp -R "$prefix/libexec" "$linked/libexec"
rustc --edition=2021 -Copt-level=s -Cstrip=symbols --remap-path-prefix="$PWD=/src/slime" tools/toolchain/driver.rs -o "$linked/bin/slime-cc"
cargo build --locked --offline -p slime-cli
cp "$CARGO_TARGET_DIR/debug/slime" "$linked/bin/slime"
python3 -B tools/toolchain/tests/installed.py "$linked" -v
python3 -B "$REVIEW_TREE/tools/toolchain/tests/review_mixed_objects.py" "$linked"
cargo clippy --locked --offline --no-deps -p slime-llvm -p slime-interop -- -D warnings
```
