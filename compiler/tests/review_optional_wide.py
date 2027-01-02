"""Check wide payloads after a nested sum with an initially unknown arm."""
from pathlib import Path
import subprocess
import sys
import tempfile

SOURCE = """
fn probe<U>(code: i32, callback: fn(i32) -> Option<U>) -> Option<U> {
    callback(code)
}
fn wide(code: i32) -> i32 {
    let value = probe(code, |n| match n {
        0 => None,
        1 => Some(Err(8589934597u64)),
        _ => Some(Ok(4294967299i64)),
    })
    match value {
        None => 11i32,
        Some(v) => match v {
            Err(k) => if k == 8589934597u64 { 17i32 } else { 0i32 },
            Ok(j) => if j == 4294967299i64 { 23i32 } else { 0i32 },
        },
    }
}
fn main() -> i32 {
    wide(0i32) + wide(1i32) + wide(2i32)
}
"""


def check(cli, stage):
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        source = Path(tmp) / "wide.slime"
        output = Path(tmp) / "wide"
        source.write_text(SOURCE)
        assert subprocess.check_output([cli, "run", source, "--no-record"]).strip() == b"51"
        subprocess.run([stage, "build", "-o", output, source], check=True)
        assert subprocess.check_output([output]).strip() == b"51"


if __name__ == "__main__":
    check(*sys.argv[1:])
