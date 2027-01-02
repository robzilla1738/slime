"""Borrowing an indexed payload must not permit a move or stale read."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

base = """
struct Owned { label: String }
fn extract(mut rows: Vec<Option<Owned>>) -> String {
    let .Some(value) = rows[0usize] else { return String.new() }
"""
with tempfile.TemporaryDirectory() as tmp:
    path = Path(tmp) / "try.slime"
    for action, expected in [
        ("value.label", "E_MOVE_OUT_OF_BORROW"),
        ("rows.clear(); String.from(value.label.as_str())", "E_ALIAS_CONFLICT"),
        ("let direct = rows[0usize]; String.new()", "E0401"),
    ]:
        path.write_text(base + action + "\n}\n")
        got = subprocess.run([os.environ["SLIME_BIN"], "check", path, "--json"],
                             capture_output=True, text=True)
        codes = [d["code"] for d in json.loads(got.stdout)]
        assert got.returncode and codes == [expected], (action, codes, got.stderr)
