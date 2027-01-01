"""Popping within a loop transfers one string while the rest remain owned by the vector."""
import os
from pathlib import Path
import subprocess
import tempfile

source = """
fn exercise() {
    let mut items: Vec<String> = Vec.new()
    items.push(String.from("one"))
    for i in 0i32..8i32 {
        items.push(String.from("two"))
        let text = items.pop().unwrap_or(String.from("unwanted"))
        assert text.as_str() == "two"
    }
    let first = items.pop().unwrap_or(String.from("missing"))
    assert first.as_str() == "one"
    let empty = items.pop().unwrap_or(String.from("empty"))
    assert empty.as_str() == "empty"
}
fn main() -> i32 {
    exercise()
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
