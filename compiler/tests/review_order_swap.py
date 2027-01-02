"""Exercise a returned string-key table and a shifted mutable slice together."""
from pathlib import Path
import subprocess
import sys
import tempfile


SOURCE = """
fn flip(mut xs: [i32]) {
    xs.swap(0usize, xs.len() - 1usize)
}
fn sample() -> Map<String, i32> {
    let mut data = [9i32, 47i32, 39i32, 19i32, 8i32]
    flip(mut data[1usize..4usize])
    let mut readings: Map<String, i32> = Map.new()
    readings.insert(String.from("tail"), data[1usize])
    readings.insert(String.from("head"), data[3usize])
    readings.insert(String.from("guard"), data[0usize] + data[4usize])
    readings
}
fn main() -> i32 {
    let mut readings = sample()
    let key = String.from("head")
    if readings.get(key) != Some(47i32) { return 1 }
    if readings.remove(key) != Some(47i32) { return 2 }
    if readings.get(String.from("guard")) != Some(17i32) { return 3 }
    readings.insert(key, 38i32)
    if readings.get(String.from("tail")) != Some(19i32) { return 4 }
    readings.clear()
    if readings.len() != 0usize { return 5 }
    0
}
"""


def check(cli, stage):
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        source = Path(tmp) / "order.slime"
        output = Path(tmp) / "order"
        source.write_text(SOURCE)
        assert subprocess.check_output([cli, "run", source, "--no-record"]).strip() == b"0"
        subprocess.run([stage, "build", "-o", output, source], check=True)
        assert subprocess.check_output([output]).strip() == b"0"
        bad = SOURCE.replace("readings.clear()", "if key.len() != 4usize { return 6 }\n    readings.clear()")
        source.write_text(bad)
        for args in ([cli, "check"], [stage, "emit-c"]):
            result = subprocess.run([*args, source], capture_output=True)
            assert result.returncode == 1 and b"E_USE_AFTER_MOVE" in result.stderr, result.stderr


if __name__ == "__main__":
    check(*sys.argv[1:])
