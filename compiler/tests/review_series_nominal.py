"""Black-box self-host challenge for declaration identities across private modules."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ENTRY = """
mod params
mod a
mod b
use a.{left}
use b.{right}

const BIAS: i32 = 70i32
const WIDTH: usize = 1usize
enum Packet<T> { Other(T), Missing }

pub fn main() -> i32 {
    let data = [BIAS; WIDTH]
    left() + right() + data[0usize]
}
"""
LEFT = """
use super.params.{BIAS, WIDTH}
enum Packet<T> { Data(T), Idle }

fn unpack(v: Packet<i32>) -> i32 {
    match v {
        .Data(n) => n + BIAS,
        .Idle => -1i32,
    }
}

pub fn left() -> i32 {
    let items = [7i32; WIDTH]
    let p: Packet<i32> = .Data(items[2usize])
    unpack(p)
}
"""
RIGHT = """
const BIAS: i32 = -8i32
enum Packet<T> { Idle, Data(T) }

fn unpack(v: Packet<i32>) -> i32 {
    match v {
        .Idle => 91i32,
        .Data(n) => n + BIAS,
    }
}

pub fn right() -> i32 {
    let value: Packet<i32> = .Data(19i32)
    unpack(value)
}
"""


def check(seed, stage):
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        (root / "slime.toml").write_text(
            '[package]\nname = "declarations"\nversion = "0.1.0"\nedition = "0.4"\n'
            '[[bin]]\nname = "declarations"\npath = "main.slime"\n')
        (root / "main.slime").write_text(ENTRY)
        (root / "params.slime").write_text("pub const BIAS: i32 = 13i32\npub const WIDTH: usize = 3usize\n")
        (root / "a.slime").write_text(LEFT)
        (root / "b.slime").write_text(RIGHT)
        shutil.copyfile(Path(__file__).resolve().parents[1] / "rt/slime_selfhost_rt.c", root / "rt.c")

        def run(*args, success=True):
            result = subprocess.run(args, cwd=root, text=True, capture_output=True, timeout=60,
                                    env={**os.environ, "SLIME_GRANT_FS_ROOT": work})
            expected = 0 if success else 1
            assert result.returncode == expected, (args, result.returncode, result.stdout[-600:], result.stderr[-2400:])
            return result.stdout.strip()

        def verify():
            # 7 + 13 in a, 19 - 8 in b, plus the distinct root 70.
            truth = run(seed, "run", ".", "--no-record")
            assert truth == "101", truth
            run(stage, "check", "main.slime")
            assert run(stage, "run", "main.slime") == "101"
            run(stage, "emit-c", "--rt", "rt.c", "-o", "out.c", "main.slime")
            run("cc", "-std=c11", "-O2", "out.c", "-lm", "-o", "program")
            assert run("./program") == "101"

        # A root variant must never resolve in a sibling's private enum.
        (root / "a.slime").write_text(LEFT.replace(".Data(items[2usize])", ".Other(items[2usize])"))
        run(seed, "check", ".", success=False)
        run(stage, "check", "main.slime", success=False)
        # The two spellings describe the same fixed-size arrays.
        (root / "main.slime").write_text(ENTRY.replace("data =", "data: [i32; WIDTH] ="))
        (root / "a.slime").write_text(LEFT.replace("items =", "items: [i32; WIDTH] ="))
        verify()
        (root / "main.slime").write_text(ENTRY)
        (root / "a.slime").write_text(LEFT)
        verify()


if __name__ == "__main__":
    check(*(Path(arg).resolve() for arg in sys.argv[1:]))
