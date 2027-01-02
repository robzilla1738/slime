"""Independent continuation check across tabs, blank lines and CRLF."""
from pathlib import Path
import subprocess
import sys
import tempfile

SOURCE = """
fn difference(x: i32) -> i32 {
    let shifted = x * 3i32
\t\t- 2i32 * x
        // Keep the same continuation column.

        - 5i32
    -shifted
}

fn ok(x: i32) -> bool {
    x == 100i32
\t\t|| x < 8i32 && x != 2i32
}

fn main() -> i32 {
    if difference(19i32) != -14i32 { return 1i32 }
    if !ok(6i32) || ok(2i32) || !ok(100i32) { return 2i32 }
    0i32
}
"""


def verify(seed, stage):
    with tempfile.TemporaryDirectory(dir=".") as temp:
        source = Path(temp) / "indent.slime"
        binary = source.with_suffix("")
        for ending in ("\r\n", "\n"):
            source.write_bytes(SOURCE.replace("\n", ending).encode())
            assert subprocess.check_output([seed, "run", source, "--no-record"]).strip() == b"0"
            got = subprocess.check_output([stage, "run", source]).strip()
            assert got == b"0", got
            subprocess.run([stage, "build", "-o", binary, source], check=True)
            got = subprocess.check_output([binary]).strip()
            assert got == b"0", got


if __name__ == "__main__":
    verify(*sys.argv[1:])
