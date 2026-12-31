"""Review a returned descriptor chosen from five views and a narrow slice."""
import os
from pathlib import Path
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from build import BOARDS, DEVICE, compile_ir, run
from check import read_exact, transport

CALLER = r'''
#include "review_extent.h"
uint32_t step(uint32_t state, uint32_t sample) {
    SlimeStr b = {"b\0c",3}, e = {"else",4}, zero = {"",0};
    SlimeStr selected = pick(zero,b,b,(SlimeStr){"d",sample & 1},e);
    SlimeStr expected = (sample & 1) ? b : e;
    if (selected.ptr != expected.ptr || selected.len != expected.len) return 1;
    uint16_t edges[] = {65535,1,2,(uint16_t)(sample+256)};
    if (sum_edges((SlimeSlice_U16){edges,4}) != 65791+sample) return 2;
    if (sum_edges((SlimeSlice_U16){0,0}) != 0) return 3;
    return state+sample+256;
}
'''


def exercise(folder, target, cpu, board_name=None):
    run(os.environ.get("SLIME_BIN", "slime"), "build", "--target", "native",
        "--target-triple", target, "--release", "--emit-llvm", "--lib", "--out",
        folder, HERE / "review_extent.slime")
    src = folder / "caller.c"
    src.write_text(CALLER)
    cc = ["clang", "-target", target, *cpu, "-ffreestanding", "-Oz", "-c"]
    run(*cc, "-Werror", src, "-o", folder / "caller.o")
    if board_name is None:
        if "sret(%struct.SlimeStr)" not in (folder / "review_extent.ll").read_text():
            raise AssertionError("missing indirect str result for " + target)
        print(target, "indirect return with cross-compiled C caller")
        return
    run(*cc, DEVICE / f"{board_name}.S", "-o", folder / "boot.o")
    compile_ir(BOARDS[board_name], DEVICE / "core.ll", folder / "core.o")
    image = folder / "test.elf"
    run("ld.lld", "--no-relax", "--gc-sections", "--defsym=STACK_BYTES=2048",
        "-T", DEVICE / f"{board_name}.ld", "-T", DEVICE / "device.ld",
        folder / "boot.o", folder / "core.o", folder / "caller.o",
        folder / "libreview_extent.a", "-o", image)
    with transport(board_name, image, None) as (writer, reader):
        if read_exact(reader, 1) != b">":
            raise AssertionError("missing boot marker")
        expected = 0
        for sample in [0,1,254,255]:
            writer.write(bytes([sample]))
            writer.flush()
            value = int(read_exact(reader, 27).split()[0],16)
            expected += sample+256
            if value != expected:
                raise AssertionError((board_name, sample, expected, value))
        print(board_name, "five descriptors and u16 edges", expected)


if __name__ == "__main__":
    for name, board in BOARDS.items():
        with tempfile.TemporaryDirectory() as tmp:
            exercise(Path(tmp), board.triple, board.cpu, name)
    for triple in ("thumbv6m-none-eabi","x86_64-pc-windows-msvc"):
        with tempfile.TemporaryDirectory() as tmp:
            exercise(Path(tmp), triple, ())
