"""Rebind row views in reverse order and retain both origins after the loop."""
import os
from pathlib import Path
import subprocess
import tempfile

SOURCE = """pub fn main() -> i32 {
    let mut words: Vec<String> = Vec.new()
    words.push(String.from("left"))
    words.push(String.from("right"))
    let mut names: Vec<str> = Vec.with_capacity(2usize)
    let before = heap_allocs()
    for i in 0usize..2usize {
        names.push(words[1usize-i].as_str())
    }
    assert heap_allocs() == before
    CHANGE
    assert names[0usize] == "right" && names[1usize] == "left"
    0i32
}
"""
with tempfile.TemporaryDirectory() as tmp:
    path = Path(tmp) / "mirror.slime"
    binary = os.environ["SLIME_BIN"]
    for change in ["", "words.truncate(1usize)", 'words[0usize] = String.from("changed")']:
        path.write_text(SOURCE.replace("CHANGE", change))
        p = subprocess.run([binary, "check", str(path)], capture_output=True, text=True, check=False)
        if not change:
            assert p.returncode == 0, p.stderr
            for engine in ["vm", "jit", "native"]:
                subprocess.run([binary, "run", str(path), "--backend", engine, "--no-record"], check=True)
        else:
            assert p.returncode and ("E_ALIAS_CONFLICT" in p.stderr or "E0404" in p.stderr), (change, p.stderr)
        print(change or "rebind", "ok")
