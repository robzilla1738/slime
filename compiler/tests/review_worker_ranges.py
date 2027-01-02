"""Exercise nested worker ranges and prove writes use the unshadowed current binder."""
from pathlib import Path
import subprocess
import sys
import tempfile

SOURCE = """
fn main() -> i32 {
    let values = [3i32, 5i32, 7i32, 11i32, 13i32]
    let mut result = [0i32; 5]
    par for index, value in values {
        let sum: i32 = par for sub in 1usize..4usize {
            value * sub.to_i32()
        }
        result[index] = sum
    }
    let total: i32 = par for i in 1usize..5usize {
        result[i]
    }
    if total == 216i32 && result[0usize] == 18i32 { 0i32 } else { 1i32 }
}
"""


def verify(seed, stage):
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        path = Path(tmp) / "nested.slime"
        binary = path.with_suffix("")
        path.write_text(SOURCE)
        assert subprocess.check_output([seed, "run", path, "--no-record"]).strip() == b"0"
        assert subprocess.check_output([stage, "run", path]).strip() == b"0"
        subprocess.run([stage, "build", path, "-o", binary], check=True)
        assert subprocess.check_output([binary]).strip() == b"0"
        for write in ("let index = 0usize\n        result[index] = sum",
                      "result[index] = sum + result[0usize]"):
            path.write_text(SOURCE.replace("result[index] = sum", write))
            result = subprocess.run([stage, "check", path], capture_output=True)
            assert result.returncode > 0 and b"E0421" in result.stdout + result.stderr, result


if __name__ == "__main__":
    verify(*sys.argv[1:])
