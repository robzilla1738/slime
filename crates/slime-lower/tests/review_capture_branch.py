"""An implicit method write nested in a branch keeps the outer record borrowed."""
from pathlib import Path
import subprocess
import sys
import tempfile


SOURCE = """
@copy
struct Counter { total: i32 }
impl Counter {
    fn absorb(mut self, n: i32) -> i32 { self.total += n; self.total }
    fn peek(self) -> i32 { self.total }
}
@copy
struct Envelope { count: Counter }
pub fn main() -> i32 {
    let mut state = Envelope { count: Counter { total: 5i32 } }
    let mut update = |n: i32| if n == 0i32 { state.count.peek() } else { state.count.absorb(n) }
    let first = update(3i32)
    let second = update(0i32)
    let last = update(4i32)
    if first != 8i32 || second != 8i32 || last != 12i32 || state.count.total != 12i32 { return 1i32 }
    state.count.total = 13i32
    if state.count.peek() != 13i32 { return 2i32 }
    0i32
}
"""


def verify(slime):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "capture.slime"
        path.write_text(SOURCE)
        for backend in ("vm", "jit", "tiered"):
            p = subprocess.run([slime, "run", path, "--backend", backend, "--no-record"],
                               text=True, capture_output=True)
            assert p.returncode == 0 and p.stdout.strip() == "0", p
        path.write_text(SOURCE.replace("let second", "state.count.total = 13i32\n    let second"))
        p = subprocess.run([slime, "check", path], text=True, capture_output=True)
        assert p.returncode == 1 and "E0404" in p.stderr, p


if __name__ == "__main__":
    verify(sys.argv[1])
