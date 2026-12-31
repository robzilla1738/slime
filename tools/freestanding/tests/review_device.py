"""Exercise a second stateful UART application and failed image replacement."""
import json
from pathlib import Path
from select import select
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
BUILDER = ROOT / "tools/freestanding/build.py"
PROGRAM = """@no_alloc
fn mix(word: u32) -> u32 { (word & 65535u32) * 7u32 }
@no_alloc
pub fn step(state: u32, sample: u32) -> u32 {
    mix(state) ^ (sample + 257u32)
}
"""


def run_uart(emulator, board, image, bound):
    cmd = [emulator, "-machine", board, "-nographic", "-monitor", "none",
           "-serial", "stdio", "-bios", "none", "-kernel", image]
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0) as proc:
        def read_byte():
            if not select([proc.stdout], [], [], 5)[0]:
                raise TimeoutError(f"{board} UART read timed out")
            data = proc.stdout.read(1)
            if not data:
                raise RuntimeError(f"{board} stopped before UART response")
            return data
        try:
            assert read_byte() == b">"
            word = 0
            high = misses = 0
            for sample in [0, 255, 1, 254, 0, 127, 128, 34, 19, 173, 2, 0]:
                proc.stdin.write(bytes([sample]))
                line = b"".join(read_byte() for _ in range(27))
                assert line.endswith(b"\n"), line
                result, watermark, late = [int(value, 16) for value in line.split()]
                word = ((word & 65535) * 7) ^ (sample + 257)
                assert result == word, (board, sample, result, word)
                assert high <= watermark <= bound, (board, high, watermark, bound)
                assert misses == late == 0, (board, late)
                high, misses = watermark, late
            assert high > 0
            print(f"{board} 12 interrupts, state {word}, stack {high}/{bound}, late {misses}")
        finally:
            proc.terminate()
            proc.wait(timeout=5)


def exercise(board, emulator, root):
    source = root / "mix.slime"
    source.write_text(PROGRAM)
    out = root / board
    cmd = [sys.executable, BUILDER, source, "--board", board, "--panic", "break", "--out", out]
    subprocess.run(cmd, check=True)
    artifacts = [out / ("device." + ext) for ext in ("elf", "bin", "json")]
    before = [file.read_bytes() for file in artifacts]
    report = json.loads(before[2])
    assert report["panic"] == "break" and not report["undefined"]
    assert not report["allocator"] and not report["scheduler"]
    assert report["flash_bytes"] == len(before[1])
    run_uart(emulator, board, artifacts[0], report["stack_bound"])
    for flags, reason in [
        (["--max-flash", str(len(before[1]) - 1)], "flash size"),
        (["--stack", "16"], "static stack bound"),
    ]:
        result = subprocess.run(cmd + flags, capture_output=True, text=True)
        assert result.returncode != 0 and reason in result.stderr, result
        assert [file.read_bytes() for file in artifacts] == before
    # A 32-bit pointer-sized unsigned value has the same storage here,
    # but still does not satisfy the board's fixed-width source ABI.
    source.write_text("pub fn step(a: usize, b: usize) -> usize { a ^ b }")
    result = subprocess.run(cmd, capture_output=True, text=True)
    assert result.returncode and "board entry requires" in result.stderr, result
    assert [file.read_bytes() for file in artifacts] == before


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("enable Python assertions for the firmware review")
    with tempfile.TemporaryDirectory() as temp:
        for board_name, qemu in (("mps2-an386", "qemu-system-arm"), ("sifive_e", "qemu-system-riscv32")):
            exercise(board_name, qemu, Path(temp))
