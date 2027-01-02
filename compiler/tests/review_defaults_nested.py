"""Compare two independent, same-layout payloads and an optional leaf."""
from pathlib import Path
import subprocess
import sys
import tempfile

SOURCE = """
struct Node { flags: [bool; 3], id: i32, next: Option<u32> }
struct Pair { left: Node, right: Node }
struct Envelope { pair: Pair, node: Node }
fn main() -> i32 {
    let mut count = 0i32
    comptime for field in Envelope.fields {
        if let Some(mut data) = field.make_default.<Pair>() {
            data.left.flags[2usize] = true
            data.right.id = 7i32
            if data.right.flags[2usize] || data.left.id != 0i32 { return 1i32 }
            if data.right.next.is_some() || data.left.next.is_some() { return 2i32 }
            if !data.left.flags[2usize] || data.right.id != 7i32 { return 3i32 }
            count += 1i32
        }
    }
    count - 1i32
}
"""


def check(cli, stage):
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        source = Path(tmp) / "nested.slime"
        output = Path(tmp) / "nested"
        source.write_text(SOURCE)
        assert subprocess.check_output([cli, "run", source, "--no-record"]).strip() == b"0"
        subprocess.run([stage, "build", "-o", output, source], check=True)
        assert subprocess.check_output([output]).strip() == b"0"


if __name__ == "__main__":
    check(*sys.argv[1:])
