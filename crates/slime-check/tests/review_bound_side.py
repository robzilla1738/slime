"""Check a bound conditional input against a sibling or overlapping output."""
import os
from pathlib import Path
import subprocess
import tempfile

SOURCE = """struct Row { source: Vec<i32>, copy: Vec<i32> }
struct Grid { first: Row, second: Row }
fn append(mut dst: Vec<i32>, cells: [i32]) { dst.push(cells[0usize]) }
fn select(mut g: Grid, flip: bool) {
    let first = g.first.source.as_slice()
    let second = g.second.source.as_slice()
    let read = if flip { first } else { second }
    append(mut DEST, read[0usize..1usize])
}
pub fn main() -> i32 {
    let mut g = Grid { first: Row { source: Vec.new(), copy: Vec.new() },
                       second: Row { source: Vec.new(), copy: Vec.new() } }
    g.first.source.push(5i32)
    g.second.source.push(13i32)
    select(mut g, false)
    select(mut g, true)
    assert g.first.copy[0usize] == 13i32 && g.first.copy[1usize] == 5i32
    0i32
}
"""
with tempfile.TemporaryDirectory() as tmp:
    path = Path(tmp) / "select_rows.slime"
    binary = os.environ["SLIME_BIN"]
    for item in ["g.first.copy", "g.first.source", "g.second.source"]:
        path.write_text(SOURCE.replace("DEST", item))
        p = subprocess.run([binary, "check", str(path)], capture_output=True, text=True, check=False)
        if item.endswith(".copy"):
            assert p.returncode == 0, p.stderr
            for engine in ["vm", "jit"]:
                subprocess.run([binary, "run", str(path), "--backend", engine, "--no-record"], check=True)
        else:
            assert p.returncode and "E0404" in p.stderr, (item, p.stderr)
        print(item, "ok")
