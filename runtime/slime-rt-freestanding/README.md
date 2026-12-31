# Slime on a microcontroller

Build a Slime function and a device driver into a standalone ELF and a raw memory image. Start with the [sensor filter](../../examples/freestanding/sensor.slime). The Slime file exports a function called `step` with two unsigned 32-bit arguments and an unsigned 32-bit result. The first argument is the previous result, initially zero. The second is a byte sampled by the timer interrupt.

## Build a program

Use the checked-out Slime compiler, Python 3.11+ and the LLVM 23 tools including Clang, LLD, llvm-nm and llvm-objcopy. Put those tools first on PATH.

```sh
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B tools/freestanding/build.py --board mps2-an386 --out target/boards/mps2-an386/sensor examples/freestanding/sensor.slime
python3 -B tools/freestanding/check.py target/boards --board mps2-an386 --app sensor
```

The second command boots the image in QEMU. Choose `sifive_e` for FE310. Use `--input tick` for [blink](../../examples/freestanding/blink.slime). The LED changes state every 50 timer interrupts. The default UART input accepts any byte, including zero. The [serial](../../examples/freestanding/serial.slime) and [radio](../../examples/freestanding/radio.slime) examples expect raw serial data. The latter parses short telemetry frames for a transparent serial modem. It does not implement a radio PHY.

Each output directory contains `device.elf`, `device.bin` and `device.json`. The report records their target, imported services, SHA-256 digests, flash bytes, stack frames, stack reservation, verified bound and panic policy. Use `--max-flash` and `--stack` with byte counts. A failed build does not replace the previous working images. Check the process exit code before consuming the directory.

## Runtime boundary

- **Core.** A native library built for a freestanding target uses the existing real-time analysis on reachable exports before optimization. It rejects allocation, recursion, suspension, unverified calls and host providers. Arithmetic traps call the device's `__slime_trap`. An application object that requires anything else cannot enter this image. This includes unresolved compiler arithmetic helpers.
- **Allocator and hosted libraries.** The existing allocator in `runtime/slime-rt-c`, task runtime, I/O runtime and OS trap reporter remain separate. None enters either board build. A host application keeps its prior fallback.
- **Device.** Only the two assembly files touch peripheral registers or issue privileged instructions. The target-neutral [core](core.ll) uses an aligned atomic word. The ISR alone publishes a pending sample with release ordering. The foreground reads it with acquire ordering and releases the slot only after computing the result and updating the LED. An occupied slot at a tick increments the missed-deadline count. The ISR never blocks on the foreground and never replaces an unread byte. The foreground reports over UART after releasing the slot. Send the next byte only after its response.
- **Boot and interrupts.** Reset code establishes the fixed stack, copies initialized data from the load image, zeros BSS and paints the stack before entering the core. The Cortex-M4 uses SysTick at 25 MHz divided by 250,000. The FE310 schedules each next CLINT interrupt 328 RTC counts ahead. It saves 16 caller-clobbered registers. Neither handler permits nested timer interrupts. Keep the stack 16-byte aligned.
- **Bounds.** The build conservatively sums all static LLVM frame sizes and the maximum interrupt save area, including the Cortex-M floating-point context. This counts mutually exclusive frames together. It requires an acyclic application and a leaf assembly peripheral driver. Dynamic frame records fail closed. The linker checks that the reserved area fits above all RAM sections. Stack painting measures a watermark in words and can miss writes equal to the paint value. The static bound is independent of this measurement.
- **Panic.** The device stores the Slime trap code in `panic_code` and halts with interrupts masked. For a debug probe, `--panic break` first issues a breakpoint instruction. A board without a debugger routes that fault to the halt path.

## Hardware verification

Use the exact matching board map. The ARM image assumes the AN386 FPGA configuration and memory remapped to address zero. The RISC-V image expects the original HiFive1 FE310 flash entry at 0x20400000, DTIM at 0x80000000 and a 16 MHz UART clock. A different bootloader, flash window or clock needs its own matching profile.

After programming the corresponding ELF through the board's normal tooling, attach UART0 at 115200 8N1. The POSIX checker waits for a reset marker and sends the same cases used under QEMU. Set the port variable to the connected board and reset on the prompt. Verify the image read-back hash independently. The UART checker identifies the local image but cannot attest which binary was flashed.

```sh
python3 -B tools/freestanding/check.py target/boards --board mps2-an386 --app sensor --uart "$SLIME_UART"
```

The first output byte is `>`. Each response contains three uppercase hexadecimal words separated by spaces and terminated by LF. They report the result, high-water bytes and cumulative missed deadlines. Record the board revision, clock, observed LED and serial behavior, debugger trap behavior and any physical sensor or RF results separately. The [evidence page](../../docs/v0.1.0/evidence/orders/P09/README.md) lists the checks that have run.
