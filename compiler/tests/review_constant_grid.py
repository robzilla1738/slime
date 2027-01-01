"""Check repeated table access across functions and at computed indices."""
import os
from pathlib import Path
import subprocess
import tempfile

source = """
const COEFFS: [i32; 5] = [4i32, 8i32, 17i32, 3i32, 20i32]
fn get(i: usize) -> i32 { COEFFS[4usize - i] }
fn main() -> i32 {
    let mut count = 0i32
    for i in 0usize..5usize {
        count += COEFFS[i] * get(i)
    }
    if count == 497i32 { 0i32 } else { 1i32 }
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
