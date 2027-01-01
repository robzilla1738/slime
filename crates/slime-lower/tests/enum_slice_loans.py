"""Coercion borrows existing arrays. Their elements and owners remain checked."""
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

CASES = {
    "qualified": ("E0409", """
enum Window { Data([u8]) }
fn leak() -> Window {
    let local = [3u8, 4u8]
    Window.Data(local)
}
"""),
    "named": ("E0409", """
enum Window { Data { bytes:[u8] } }
fn leak() -> Window {
    let local = [3u8, 4u8]
    Window.Data { bytes:local }
}
"""),
    "record": ("E0409", """
view struct Cursor { bytes:[u8] }
fn leak() -> Cursor {
    let local = [3u8, 4u8]
    Cursor { bytes:local }
}
"""),
    "temporary": ("E0409", """
fn leak() -> Result<u64,[u8]> {
    .Err([3u8, 4u8])
}
"""),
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
