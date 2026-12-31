# P09 · Standalone device images

**Status is provisional.** Code revision `685e19c7bcb3dde88da4d6644a6a177fcc2a8b9b` on `6788a5b2`. The [device guide](../../../../../runtime/slime-rt-freestanding/README.md) covers the board memory maps, ABI, boot sequence, safety rule, UART protocol and physical test procedure.

## Before and after

- At `cbe4b0c7` the host control passed. The Cortex-M4 and RV32 library builds both imported host panic services including `_exit`. A hidden vector allocation under a public export compiled successfully. Neither standalone image could be built. The compiler now rejects that allocation through its real-time call graph, and bare traps use the board handler. The host retains its fallback.
- At `a8c0f3bd` both target C compilers failed a pointer-size assertion because the metadata reported 8 bytes instead of 4. Target descriptors now supply the header width. At `9eb47920` the debug-break request was rejected. The board can now break or halt after recording the panic code.
- Eleven focused tests passed, including negative controls for wrong entry types, stack overflow, linker RAM overflow, flash overflow and recursion. The P08 cross-library test and five LLVM descriptor tests passed. Strict LLVM Clippy passed. Strict CLI Clippy reported the pre-existing collapsible match at `crates/slime-cli/src/v05_cli.rs:416`. The roll-up at `5893eab7` already contains that separate fix.

## Reproduction

Apple silicon macOS, Rust 1.100.1, Clang and LLD 23.1.8, QEMU 11.2.0 and Python 3.15.3. LLVM and LLD were first on PATH. The CLI is the locked development build. The firmware uses the Slime release size profile and Clang -Oz. Use Bash from the repository root.

```bash
set -e
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
cargo build --locked --offline -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime";python3 -B -m unittest discover -s tools/freestanding/tests -v >target/boards.log 2>&1
export SLIME_BIN="$PWD/target/debug/slime"
for board in mps2-an386 sifive_e; do
 for app in blink serial sensor radio; do
  opts=()
  if [ "$app" = blink ]; then opts=(--input tick --max-flash 2048); fi
  python3 -B tools/freestanding/build.py --board "$board" --out "target/p09/$board/$app" "${opts[@]}" "examples/freestanding/$app.slime"
 done
done
python3 -B tools/freestanding/check.py target/p09 >target/qemu.jsonl 2>target/qemu.log
cat target/qemu.jsonl
shasum -a 256 target/qemu.jsonl
```

The same focused test files reproduce the red controls on their test-first commits. Each device report contains the ELF and raw image SHA-256 digests. The measured QEMU output log had SHA-256 `9355ab11a038f12f4b397d3f54a675f60ddb17ceb5f7ac6fb9382634bb129065`.

```bash
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=1
cargo test --locked --offline -p slime-cli --test p08_review_adversarial -- graph_validation_and_cross_lib_architecture_check --exact >target/p08-cli.log 2>&1
cargo test --locked --offline -p slime-llvm --test p08_targets >target/p08-llvm.log 2>&1
cargo clippy --locked --offline -p slime-llvm -p slime-cli --lib --no-deps -- -D warnings
cargo clippy --locked --offline -p slime-cli --bin slime --no-deps -- -D warnings
```

## Emulated device results

All 270 results matched independent host calculations. All images booted, had no unresolved symbols and recorded zero outstanding samples past their next timer tick. Flash bytes include the raw load image, startup, interrupt and serial drivers. Each stack reserves 1,024 bytes. The controller uses 12 bytes of BSS in the checked-add control. The focused eleven-test run took 3.8 seconds. Existing hosted artifacts were outside this measurement.

| Device | Program | Bytes | Samples | Static stack bound | Observed high-water | ELF SHA-256 prefix |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| Cortex-M4 AN386 | Blink | 680 | 101 | 136 | 40 | 68b6eeab9dbc6082 |
| Cortex-M4 AN386 | Serial | 656 | 11 | 136 | 40 | e476524a915918ec |
| Cortex-M4 AN386 | Sensor | 688 | 10 | 136 | 40 | 5bd6f5a0e4d42c14 |
| Cortex-M4 AN386 | Radio | 716 | 13 | 136 | 40 | abbaf8dde89619ed |
| FE310 | Blink | 980 | 101 | 144 | 100 | 4b9948b08544dab8 |
| FE310 | Serial | 940 | 11 | 144 | 100 | c3d5d35419fb8ef1 |
| FE310 | Sensor | 980 | 10 | 144 | 100 | a20a3dd95f8043f2 |
| FE310 | Radio | 1,024 | 13 | 144 | 100 | 4673283c4fcbde4e |

## Still open

Both emulated blink load images meet 2 KB. P09 still needs physical Cortex-M and RISC-V results, physical timing and power-on checks, actual serial modem and sensor hardware, and all four programs on Xtensa emulators and boards. The pinned upstream Clang lacks the Espressif backend and local QEMU lacks ESP32 machine profiles. The [P08 target plan](../P08/xtensa-backend-plan.md) still applies. The radio example checks a UART modem framing protocol, including a damaged frame and resynchronization. RF transmission remains unmeasured.

The checks address the new code paths for A01–A03, local image size for A15 and the documented target boundary for A21/A26. The wider A01–A03/A15/A16/A19/A21/A24–A26 campaigns, qualification, release-size comparisons and full CI remain open. No hardware, outside-user, competitor or release claim follows from these emulator runs.
