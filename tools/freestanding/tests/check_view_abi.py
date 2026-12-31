"""Cross-link Slime views with an actual 32-bit C caller and boot both boards."""
import os
from pathlib import Path
from select import select
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from build import BOARDS, DEVICE, compile_ir, run

PROGRAM = """@no_alloc
pub fn extent(xs: [u32]) -> usize { xs.len() }

@no_alloc
pub fn byte_at(xs: [u8], pos: usize) -> u8 { xs[pos] }

@no_alloc
pub fn set_word(mut xs: [u32], pos: usize, v: u32) { xs[pos] = v }

@no_alloc
pub fn text_len(s: str) -> usize { s.len() }

@no_alloc
pub fn tail(xs: [u8]) -> [u8] { xs[1usize..xs.len()] }

@no_alloc
pub fn alias(s: str) -> str from s { s }

@no_alloc
pub fn read_pair(data: [(u32,[u8])]) -> u8 { data[0].1[1] }

@no_alloc
pub fn read_text(data: [(u32,str)]) -> usize { data[0].1.len() }

@no_alloc
pub fn word(v: usize) -> usize { v }
"""

CALLER = """#include "views.h"
_Static_assert(sizeof(SlimeSlice_U8) == 8, "public layout");
_Static_assert(sizeof(SlimeStr) == 8, "public strings");

uint32_t step(uint32_t state, uint32_t sample) {
    if (!sample) return word(777);
    uint8_t bytes[] = { 37, sample, 201 };
    uint32_t values[] = { 91, 92, 93 };
    if (extent((SlimeSlice_U32){values, 3}) != 3) return 1;
    if (extent((SlimeSlice_U32){0, 0}) != 0) return 2;
    if (text_len((SlimeStr){"x\\0y", 3}) != 3) return 3;
    if (byte_at((SlimeSlice_U8){bytes, 3}, 1) != sample) return 4;
    SlimeSlice_U8 part = tail((SlimeSlice_U8){bytes, 3});
    if (part.ptr != bytes + 1 || part.len != 2) return 6;
    SlimeStr text = alias((SlimeStr){(const char *)bytes, 3});
    if (text.ptr != (const char *)bytes || text.len != 3) return 7;
    SlimeTuple_U32_Slice_U8 pair = {13, {bytes, 3}};
    if (read_pair((SlimeSlice_Tuple_U32_Slice_U8){&pair, 1}) != sample) return 8;
    SlimeTuple_U32_Str named = {17, text};
    if (read_text((SlimeSlice_Tuple_U32_Str){&named, 1}) != 3) return 9;
    set_word((SlimeMutSlice_U32){values, 3}, 1, sample);
    if (values[0] != 91 || values[2] != 93) return 5;
    return state + values[1];
}
"""


def read(process, n):
    data = bytearray()
    while len(data) < n:
        if not select([process.stdout], [], [], 4)[0]:
            raise TimeoutError(f"no UART result after {data!r}")
        buf = process.stdout.read(n - len(data))
        if not buf:
            raise RuntimeError("device stopped before sending the result")
        data.extend(buf)
    return data


def exercise(folder, board_name, emulator):
    board = BOARDS[board_name]
    source = folder / "views.slime"
    source.write_text(PROGRAM)
    run(os.environ.get("SLIME_BIN", "slime"), "build", "--target", "native", "--lib",
        "--target-triple", board.triple, "--release", "--out", folder, source)
    source = folder / "caller.c"
    source.write_text(CALLER)
    startup, core, caller, image = [folder / f for f in ("start.o", "core.o", "app.o", "board.elf")]
    cc = ["clang", "-target", board.triple, *board.cpu, "-ffreestanding", "-c"]
    run(*cc, DEVICE / f"{board_name}.S", "-o", startup)
    run(*cc, "-Oz", "-Wall", "-Werror", source, "-o", caller)
    compile_ir(board, DEVICE / "core.ll", core)
    run("ld.lld", "--no-undefined", "--no-relax", "--gc-sections", "--defsym=STACK_BYTES=1024",
        "-T", DEVICE / f"{board_name}.ld", "-T", DEVICE / "device.ld", startup, core,
        caller, folder / "libviews.a", "-o", image)
    cmd = [emulator, "-M", board_name, "-display", "none", "-serial", "stdio", "-monitor", "none",
           "-bios", "none", "-kernel", image]
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0) as proc:
        try:
            assert read(proc, 1) == b">"
            expected = 0
            for sample in [0, 255, 1, 90]:
                expected = expected + sample if sample else 777
                proc.stdin.write(bytes([sample]))
                result = int(read(proc, 27).split()[0], 16)
                print(board_name, sample, result, flush=True)
                assert result == expected, (board_name, sample, expected, result)
        finally:
            proc.terminate()
            proc.wait(timeout=5)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("run with assertions enabled")
    for target, qemu in (("mps2-an386", "qemu-system-arm"), ("sifive_e", "qemu-system-riscv32")):
        with tempfile.TemporaryDirectory() as tmp:
            exercise(Path(tmp), target, qemu)
