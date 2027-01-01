"""Nested loop exits must not suppress cleanup of the enclosing owner."""
import os
from pathlib import Path
import subprocess
import tempfile

source = """
fn iterate(stop: i32) {
    let mut buf = String.from("abc")
    loop {
        let mut suffix = String.from("!")
        loop {
            suffix.push_str("x")
            break
        }
        buf.push_str(suffix.as_str())
        if buf.len().to_i32() >= stop { break }
    }
}
fn main() -> i32 {
    for i in 5i32..20i32 { iterate(i) }
    0i32
}
"""
with tempfile.TemporaryDirectory(dir=".") as folder:
    path = Path(folder) / "nested.slime"
    path.write_text(source)
    seed = os.environ["SLIME"]
    stage = os.environ["Z03_SLIMEC"]
    assert subprocess.check_output([seed, "run", path, "--no-record"], timeout=10).strip() == b"0"
    assert subprocess.check_output([stage, "run", path], timeout=10).strip() == b"0"
    binary = path.with_suffix("")
    subprocess.run([stage, "build", path, "-o", binary], timeout=15, check=True)
    assert subprocess.check_output([binary], timeout=5).strip() == b"0"

from buffer_lifetime import BufferLifetime

BufferLifetime().check_balance(source.replace("fn main() -> i32", "pub fn main()").replace("    0i32\n}", "}"))
