"""Two unrelated nested row owners with the same leaf field name."""
import os
from pathlib import Path
import subprocess
import tempfile

HEADER = """struct Row { cells: Vec<i32> }
struct Pair { a: Row, b: Row }
fn edit(mut left: [i32], right: [i32]) {
    left[0usize] += right[1usize]
}
fn edit_row(mut row: Row, other: [i32]) {
    row.cells[0usize] += other[1usize]
}
fn run(mut pair: Pair, lo: usize) {
    let mut a = pair.a.cells.as_mut_slice()
"""
TAIL = """}
pub fn main() -> i32 {
    let mut p = Pair { a: Row { cells: Vec.new() }, b: Row { cells: Vec.new() } }
    p.a.cells.push(7i32)
    p.a.cells.push(11i32)
    p.b.cells.push(13i32)
    p.b.cells.push(17i32)
    run(mut p, 0usize)
    assert p.a.cells[0usize] == 24i32 && p.b.cells[1usize] == 17i32
    0i32
}
"""

with tempfile.TemporaryDirectory() as tmp:
    path = Path(tmp) / "nested_rows.slime"
    for case, body in [
        ("siblings", """let b = pair.b.cells.as_slice()
    edit(mut a[lo..2usize], b[lo..2usize])"""),
        ("same", """let b = pair.a.cells.as_slice()
    edit(mut a[lo..2usize], b[lo..2usize])"""),
        ("parent", "edit_row(mut pair.a, a[lo..2usize])"),
    ]:
        path.write_text(HEADER + body + "\n" + TAIL)
        p = subprocess.run([os.environ["SLIME_BIN"], "check", str(path)],
                           text=True, capture_output=True, check=False)
        if case == "siblings":
            assert p.returncode == 0, p.stderr
            for backend in ["vm", "jit"]:
                subprocess.run([os.environ["SLIME_BIN"], "run", str(path),
                                "--backend", backend, "--no-record"], check=True)
        else:
            assert p.returncode and "E0404" in p.stderr, (case, p.stderr)
        print(case, "ok")
