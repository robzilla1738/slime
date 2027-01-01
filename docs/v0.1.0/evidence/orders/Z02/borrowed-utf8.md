# Borrowed UTF-8 and conformance

On macOS 27.3 arm64 with Rust 1.100.1, Clang 23.1.8 and Python 3.15.3, d47f2e45 ran the control and failed with E0310. At dbdfa762, byte slices can validate without copying and str.view_utf8 carries the input loan. An initial fixed-array specialization produced a MIR type mismatch. Shared slice construction fixed it. The regression now requires specific lifetime errors. VM, JIT, native and Wasm return zero, including zero Wasm trap code. The tests cover truncation, surrogates, overlong forms, scalar limits, empty input, nonzero offset, live mutation, escape and unchanged allocation count.

Documentation validation exposed four older missing contract rows. At 426f2bbd the new native picked-file case failed with trap 6 because the native headless provider cancels dialogs by default. At fc47aefe the runner explicitly requests virtual picker choices. The default remains cancellation. Queued choices take precedence and no filesystem access is granted by a path hint. All 28 backend cells match, with 16 successful executions and 12 documented TRAP_14 refusals. GPU runtime readback is not proven by a refusal. Physical screen and interactive picker checks remain open.

The initial C delta exceeded the 46,397-line ceiling by 11. At 292e76e9 shared ownership of picker display names removes the duplication. All 710 runtime declarations pass at the original ceiling. Both desktop checks passed under address and undefined behavior sanitizers. The last incremental debug build took 10.80 seconds, 166,490,720 bytes. No guarded release measurement.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --locked --offline -p slime-cli
SLIME_BIN="$PWD/target/debug/slime" python3 -B crates/slime-cli/tests/utf8_view.py
cargo clippy --locked --offline -p slime-check -p slime-lower --all-targets --no-deps -- -D warnings
python3 -B conformance/verify.py --write-docs
python3 -B conformance/verify.py --slime target/debug/slime --jobs 3 --row str.view_utf8 --row PickedFile.display_name --row Net.resolve_host --row Gpu.readback --row Gpu.map_read --row DesktopWindow.open_file_dialog --row DesktopWindow.save_file_dialog
python3 -B runtime/contracts/check_contracts.py
rt=runtime/slime-rt-desktop
clang -std=c11 -pthread -fsanitize=address,undefined -fno-omit-frame-pointer "$rt/tests/virtual_picker.c" "$rt/slime_desktop_v1.c" "$rt/slime_a11y_v1.c" -lm -o target/virtual_picker && target/virtual_picker
rt=runtime/slime-rt-desktop
clang -std=c11 -pthread -DSLIME_HAS_A11Y -fsanitize=address,undefined -fno-omit-frame-pointer "$rt/tests/c01_cap_desktop_proof.c" "$rt/slime_desktop_v1.c" "$rt/slime_cap_desktop.c" "$rt/slime_a11y_v1.c" "$rt/slime_window_sdl.c" runtime/slime-rt-native/slime_native_host.c runtime/slime-rt-c/slime_rt.c -lm -o target/cap_picker && target/cap_picker
python3 -B tools/spec_facts.py --check
python3 -B tools/gen_v007_api_docs.py --check
wc -c target/debug/slime
```
