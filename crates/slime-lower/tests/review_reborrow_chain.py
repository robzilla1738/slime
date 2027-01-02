"""Nested dynamic windows, empty endpoint and ancestor conflict checks."""
import json
import os
import subprocess
import tempfile
from pathlib import Path

PROGRAM = """
fn sum(data:[u16])->u64 {
    let mut n=0u64
    for x in data {n+=x.to_u64()}
    n
}
fn exercise(mut values:Vec<u16>, offset:usize) {
    let mut a=values.as_mut_slice()
    let n=a.len()
    let b=a[offset..n]
    assert sum(b[1usize..5usize][1usize..3usize]) == 9u64
    assert sum(a[offset..n][1usize..5usize][4usize..4usize]) == 0u64
    a[0usize..1usize].fill(19u16)
    assert sum(a[0usize..3usize][0usize..1usize]) == 19u64
}
fn main()->i32 {
    let mut items:Vec<u16> =Vec.new()
    for i in 0u16..8u16 { items.push(i) }
    exercise(mut items,2usize)
    assert items[0usize]==19u16
    assert items[4usize]==4u16
    0
}
"""

def challenge():
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "window.slime"
        for op in ["a[offset..n].fill(9u16)", "values.push(0u16)", "values[4usize]=7u16"]:
            path.write_text(PROGRAM.replace("let b=a[offset..n]", "let b=a[offset..n]\n"+op))
            out=subprocess.run([os.environ["SLIME_BIN"], "check", path, "--json"],
                               capture_output=True, text=True)
            assert out.returncode and any(x["code"] in {"E0409","E0404","E_ALIAS_CONFLICT"}
                                          for x in json.loads(out.stdout)),out.stdout


if __name__ == "__main__":
    challenge()
