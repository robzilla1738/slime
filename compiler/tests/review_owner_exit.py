"""Move a string out while repeatedly leaving scopes that hold other strings."""
import os
from pathlib import Path
import subprocess
import tempfile

source = """
fn selected(i: i32) -> String {
    let mut saved = String.from("start")
    for j in 0i32..5i32 {
        let mut short = String.from("part")
        short.push_str("ial")
        if j == i { return short }
        if j < i { continue }
        saved.push_str(".")
    }
    saved
}
fn main() -> i32 {
    for i in 0i32..100i32 {
        let value = selected(i % 6i32)
        if i % 6i32 == 5i32 {
            if value.as_str() != "start" { return 1i32 }
        } else if value.as_str() != "partial" { return 2i32 }
    }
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
