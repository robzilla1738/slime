"""Coercion borrows existing arrays. Their elements and owners remain checked."""
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

CASES = {
    "escape": ("E0409", """
fn leak() -> Option<[u8]> {
    let local = [11u8, 12u8]
    .Some(local)
}
"""),
    "wrong_element": ("E0301", """
fn bad() {
    let value: Option<[u8]> = .Some([1i64, 2i64])
}
"""),
    "mutate": ("E0409", """
fn change() -> u8 {
    let mut local = [11u8, 12u8]
    let maybe: Option<[u8]> = .Some(local)
    local[0usize] = 9u8
    maybe.unwrap()[0usize]
}
"""),
}

with TemporaryDirectory() as tmp:
    for name, (code, text) in CASES.items():
        path = Path(tmp) / f"{name}.slime"
        path.write_text(text)
        result = subprocess.run([os.environ["SLIME_BIN"], "check", path], capture_output=True, text=True)
        assert result.returncode and code in result.stderr, (name, result)
