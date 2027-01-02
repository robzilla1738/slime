"""A compound assignment RHS can contain another conditional statement."""
import os
from pathlib import Path
import subprocess
import tempfile

source = """
fn main() -> i32 {
    let mut count = 3i32
    for i in 0i32..3i32 {
        match i {
            0i32 => count += { let twice = count + count
                               twice },
            1i32 => count *= if count == 9i32 { 4i32 } else { 0i32 },
            _ => count -= 7i32,
        }
    }
    if count == 29i32 { 0i32 } else { 1i32 }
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
