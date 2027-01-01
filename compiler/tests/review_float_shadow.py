"""Independently exercise width selection in sibling and parent scopes."""
from pathlib import Path
import subprocess
import sys
import tempfile

PROGRAM = """
fn short(mut value: f32) { value += 1.0f32 }
fn long(mut value: f64) { value += 1.0f64 }
fn precision(enabled: bool) -> i32 {
    let mut x = 16777216.0
    if enabled {
        let mut x = 16777216.0
        short(mut x)
        if x != 16777216.0f32 { return 1 }
    } else {
        let mut x = 16777216.0
        long(mut x)
        if x != 16777217.0f64 { return 2 }
    }
    long(mut x)
    if x != 16777217.0f64 { return 3 }
    0
}
fn main() -> i32 { precision(true) + precision(false) }
"""


def run(compiler):
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        source = Path(tmp) / "rounding.slime"
        exe = Path(tmp) / "rounding"
        source.write_text(PROGRAM)
        subprocess.run([compiler, "build", "-o", exe, source], check=True)
        assert subprocess.check_output([exe]).strip() == b"0"
        source.write_text(PROGRAM.replace("short(mut x)", "short(mut x)\n        long(mut x)"))
        conflict = subprocess.run([compiler, "emit-c", source], capture_output=True)
        assert conflict.returncode == 1 and b"E0301" in conflict.stderr, conflict.stderr


if __name__ == "__main__":
    run(sys.argv[1])
