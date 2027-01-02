"""Keep two same-named trait implementations reachable through generic callers."""
from pathlib import Path
import subprocess
import sys
import tempfile

SOURCE = """
trait Reading { fn measure(self) -> Option<i64> }
struct Left { bias: i64 }
struct Right { bias: i64 }
impl Reading for Left {
    fn measure(self) -> Option<i64> { Some(self.bias + 9i64) }
}
impl Reading for Right {
    fn measure(self) -> Option<i64> { Some(self.bias - 9i64) }
}
fn triple(value: i64) -> i64 { value * 3i64 }
fn pair<T: Reading>(value: T, f: fn(i64) -> i64) -> i64 {
    match value.measure() {
        Some(n) => f(n),
        None => -1i64,
    }
}
fn main() -> i32 {
    let left = Left { bias: 4294967301i64 }
    let right = Right { bias: 4294967301i64 }
    let a = pair(left, triple)
    let b = pair(right, triple)
    if a != 12884901930i64 || b != 12884901876i64 { return 1i32 }
    0i32
}
"""


def check(cli, stage):
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        source = Path(tmp) / "dispatch.slime"
        output = Path(tmp) / "dispatch"
        source.write_text(SOURCE)
        assert subprocess.check_output([cli, "run", source, "--no-record"]).strip() == b"0"
        subprocess.run([stage, "build", "-o", output, source], check=True)
        assert subprocess.check_output([output]).strip() == b"0"


if __name__ == "__main__":
    check(*sys.argv[1:])
