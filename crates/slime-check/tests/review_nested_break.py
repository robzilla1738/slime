"""An inner loop must retain moves of variables from its enclosing loop."""
import os
from pathlib import Path
import subprocess
import tempfile

source = """
fn sample(stop: bool) -> usize {
    loop {
        let parent = String.from("alive")
        loop {
            if stop {
                let consumed = parent
                break
            }
            return 1usize
        }
        return parent.len()
    }
}
"""
with tempfile.TemporaryDirectory() as tmp:
    path = Path(tmp) / "case.slime"
    for case, bad in [(source, True), (source.replace("= parent", "= parent.clone()"), False)]:
        path.write_text(case)
        result = subprocess.run([os.environ["SLIME_BIN"], "check", path, "--json"],
                                capture_output=True, text=True)
        assert (result.returncode != 0) == bad, result
        if bad:
            assert "E0407" in result.stdout, result
