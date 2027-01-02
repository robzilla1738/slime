"""Combine slice storage from a function with UTF-8, embedded NUL and inferred Vec."""
from pathlib import Path
import subprocess
import sys
import tempfile

SOURCE = """
fn marker() -> [u8; 6] {
    [65u8, 0u8, 240u8, 159u8, 140u8, 141u8]
}

fn main() -> i32 {
    let payload: [u8] = marker()
    let mut v = Vec.with_capacity(1usize)
    for i in 0usize..payload.len() { v.push(payload[i]) }
    let Ok(s) = String.from_utf8(v.as_slice()) else { return 1i32 }
    v[0usize] = 66u8
    if s.len() != 6usize || s.as_str().as_bytes()[0usize] != 65u8 { return 2i32 }
    if s.as_str().as_bytes()[1usize] != 0u8 || s.as_str().as_bytes()[5usize] != 141u8 { return 3i32 }
    let invalid: [u8] = [237u8, 160u8, 128u8]
    if String.from_utf8(invalid).is_ok() { return 4i32 }
    0i32
}
"""


def verify(seed, stage):
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        path = Path(tmp) / "storage.slime"
        binary = path.with_suffix("")
        path.write_text(SOURCE)
        assert subprocess.check_output([seed, "run", path, "--no-record"]).strip() == b"0"
        assert subprocess.check_output([stage, "run", path]).strip() == b"0"
        subprocess.run([stage, "build", path, "-o", binary], check=True)
        assert subprocess.check_output([binary]).strip() == b"0"


if __name__ == "__main__":
    verify(*sys.argv[1:])
