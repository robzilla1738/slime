"""A cold arm's scratch must not reserve space for every sibling call."""
import json
import os
from pathlib import Path
import subprocess
import tempfile


def run(root, arms):
    branches = "\n".join(
        f"        {i}u64 => row({i}u64, {i+1}u64),"
        for i in range(arms)
    )
    program = """
struct Row { total: u64, extra: [u64; 12] }
fn row(n: u64, b: u64) -> Row { Row { total: n + b, extra: [n; 12] } }
fn descend(depth: u64, key: u64) -> u64 {
    let selected = match key {
""" + branches + """
        _ => row(0u64, 0u64),
    }
    let saved = selected.extra[8usize]
    if depth == 0u64 { return saved }
    let child = descend(depth - 1u64, key)
    child + selected.total + saved
}
pub fn main() -> i32 {
    if descend(180u64, 1u64) != 721u64 { return 1i32 }
    if descend(6u64, 0u64) != 6u64 { return 2i32 }
    0i32
}
"""
    source = root / "cold.slime"
    source.write_text(program)
    result = subprocess.run([os.environ["SLIME_BIN"], "run", source, "--backend", "jit",
                             "--no-record", "--json"], cwd=root, text=True,
                            capture_output=True, timeout=90)
    print(arms, result.returncode, result.stderr[:250], flush=True)
    assert result.returncode == 0 and json.loads(result.stdout)["result"] == 0


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        for count in [2, 192, 384]:
            run(Path(tmp), count)
