# Digest imports and context lifecycle

At e40ddc93 the import probe c2cb2047 failed E0211 because bundled modules were all flat files. The compiler now embeds the same crypto package root used on disk, with the same compressed storage and test range handling as other standard modules. Inventory change 7c9dd00e checks its path, layer and complete contents. Implementation 66836333 preserves existing finish and adds explicit wipe, reset, is_wiped and finish_wipe. Clearing is best effort on the owned fields. No guarantee is made about copies or target-specific physical memory erasure.

On macOS 27.3.1 arm64, Rust 1.100.1, Node 26.15.1 and LLVM 23.1.8, the import returned zero on VM, JIT, native and Wasm with no trap. The Rust sha2 differential matched nine inputs including both padding branches and multi-block messages, with zero observed heap allocations. Stored words, bytes and counters were zero after finish_wipe. Both update and finish trapped after clearing. Blood 0.0.27 and the translated digest_api test also agreed on reset, SHA256 finalization and BLAKE3 snapshot behavior. The warm debug build took 23.06 s. Debug size rose from 179,584,624 to 179,617,872 bytes. Both strict lint checks passed.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3
export SLIME_BIN="$PWD/target/debug/slime" BOUT="$PWD/target/oracle"
mkdir -p "$BOUT"
cargo build --offline --locked -p slime-cli
cargo test --offline --locked -p slime-pkg --test sha_context
file=std/crypto/tests/context.slime
for b in vm jit native;do "$SLIME_BIN" run "$file" --backend "$b" --no-record --json|cut -c1-400;done
"$SLIME_BIN" build "$file" --target wasm -o "$BOUT/wasm" >/dev/null && node -e 'const api=new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync(process.argv[1]))).exports;const r=api.main(),trap=new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true);console.log(r,trap);if(r||trap)process.exit(1)' "$BOUT/wasm/context.wasm"
"$SLIME_BIN" test std/crypto/src/lib.slime --backend jit --jobs 2 --no-record --json
cargo clippy --locked --offline --no-deps -p slime-pkg --test sha_context -- -D warnings
cargo clippy --locked --offline --no-deps -p slime-stdlib --lib -- -D warnings
cargo test --locked --offline --no-fail-fast -p slime-stdlib --test source_no_tests --test stdlib_dedup_review --test stdlib_check --test module_editions
```

All seven crypto tests passed on JIT in 2.80 s. The last command is **open**. Eleven tests passed, including all 58 modules' parse, format and type checks, but execute_all_bundled_tests reports that the newly embedded package's existing X25519 and Ed25519 cases exceed the default VM step limit. No limits changed and both cases still run. The log SHA-256 is `e6929000ca20bced9ace92eff012c48749b082d121defe3b83276c036bc3e434`. Release size, other hosts and this VM budget remain outstanding.
