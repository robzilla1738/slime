"""High-bit unsigned selections and signed rotations at noncanonical counts."""
from pathlib import Path
import subprocess
import sys
import tempfile

SOURCE = """
fn narrow(input: i8, count: u32) -> i32 {
    if input.wrapping_shr(count) != -14i8 { return 1i32 }
    let rotated = input.rotate_left(count)
    if rotated != -100i8 || rotated.rotate_right(count) != input { return 2i32 }
    0i32
}

fn wide(value: u64, amount: u32) -> i32 {
    if value.min(3u64) != 3u64 || value.max(3u64) != value { return 3i32 }
    if value.clamp(7u64, 11u64) != 11u64 { return 4i32 }
    if value.rotate_left(amount) != 3u64 { return 5i32 }
    let top = 1u128 << 127u32
    if top.rotate_left(129u32) != 1u128 || top.rotate_right(128u32) != top { return 6i32 }
    0i32
}

fn main() -> i32 {
    let n = narrow(-109i8, 19u32)
    if n != 0i32 { return n }
    wide((1u64 << 63u32) | 1u64, 65u32)
}
"""


def verify(seed, stage):
    with tempfile.TemporaryDirectory(dir=".") as temp:
        source = Path(temp) / "bits.slime"
        output = source.with_suffix("")
        source.write_text(SOURCE)
        assert subprocess.check_output([seed, "run", source, "--no-record"]).strip() == b"0"
        subprocess.run([stage, "build", "-o", output, source], check=True)
        got = subprocess.check_output([output]).strip()
        assert got == b"0", got
        got = subprocess.check_output([stage, "run", source]).strip()
        assert got == b"0", got


if __name__ == "__main__":
    verify(*sys.argv[1:])
