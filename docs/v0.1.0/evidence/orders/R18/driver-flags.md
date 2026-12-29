# R18 native bridge and source checkout review

At `7df80ebc`, the native driver queries `pkg-config --cflags` and
`pkg-config --libs` separately. Shell-escaped flags are parsed into arguments
with the already locked `shlex` crate. Compile options such as paired
`-isystem` and `-F` values and `-pthread` now reach each C bridge, while
libraries go to the final link. The previous prefix filter only sent `-I`
and `-D` to compilation and put every other flag on the link command.

The same commit chooses the HTTP source archive from the checkout containing
the running compiler, then falls back to its original build checkout. A
compiler kept in a target directory under another source checkout can
therefore outlive its original temporary worktree. A target directory
outside every checkout still needs the original build source. Installed
kits still use their checked
`share/slime/lib/libslime_net_ffi.a` and report a missing archive explicitly.

On macOS arm64 with Rust 1.100.1 and LLVM 23.1.8:

```sh
cargo test --offline --locked -p slime-llvm http_source_follows_the_running_checkout
cargo test --offline --locked -p slime-llvm --test r18_sections
cargo clippy --offline --locked -p slime-llvm --all-targets --no-deps -- -D warnings
cargo build --offline --locked --release -p slime-cli
target/release/slime build apps/notes --release --out target/r18/pkg-flags-notes
```

All passed. The Notes native artifact was 585,592 bytes. A local wrapper
around the installed `pkg-config` appended `-isystem /opt/homebrew/include`,
`-F <the active macOS SDK framework directory>` and `-pthread` to the SDL3
compile flags. The same Notes build passed and produced a 585,592-byte
artifact. The unmodified and wrapped builds had SHA-256 values
`50ceb9f58210d3fa2b963503dc5b632530b8ceabce251132052a2a9bc2867f90`
and `8334dd648f05035a5fce13546282df02253ff688ea5898e99b3eb979acb91d46`
respectively. This exercises the formerly misrouted paired flags through
the actual compiler and C bridge.

The wrapper's `--cflags` response was the normal SDL3 output followed by:

```text
-isystem /opt/homebrew/include -F /Applications/Xcode.app/Contents/Developer/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk/System/Library/Frameworks -pthread
```

Its `--libs` response was unchanged. Run the second build with the wrapper
directory first on `PATH` and a separate output folder to force a new link.
