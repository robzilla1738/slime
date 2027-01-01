"""Freeze a pair of fixed rows across replacements of the same struct field."""
from pathlib import Path
import subprocess
import sys
import tempfile


PROGRAM = """
struct Matrix {
    rows: [[i32; 3]; 3],
    guard: [i32; 2],
}

fn main() -> i32 {
    let mut table = Matrix {
        rows: [[3i32, 5i32, 7i32], [11i32, 13i32, 17i32], [19i32, 23i32, 29i32]],
        guard: [31i32, 37i32],
    }
    let first = table.rows[0usize]
    let second = table.rows[1usize]
    table.rows[0usize] = table.rows[2usize]
    table.rows[1usize] = first
    table.rows[2usize] = second
    if first[2usize] != 7i32 || second[0usize] != 11i32 { return 1i32 }
    if table.rows[0usize][1usize] != 23i32 || table.rows[1usize][1usize] != 5i32 { return 2i32 }
    if table.rows[2usize][2usize] != 17i32 || table.guard[0usize] != 31i32 { return 3i32 }
    0i32
}
"""


def verify(seed, stage):
    with tempfile.TemporaryDirectory(dir=".") as folder:
        source = Path(folder) / "rotate.slime"
        source.write_text(PROGRAM)
        native = source.with_suffix("")
        for cmd in [[seed, "run", source, "--no-record"], [stage, "run", source]]:
            assert subprocess.check_output(cmd, timeout=10).strip() == b"0"
        subprocess.run([stage, "build", source, "-o", native], timeout=10, check=True)
        assert subprocess.check_output([native], timeout=5).strip() == b"0"


if __name__ == "__main__":
    verify(*sys.argv[1:])
