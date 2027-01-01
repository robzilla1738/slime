"""Branch specialization must respect short-circuit order and field types."""
from pathlib import Path
import subprocess
import sys
import tempfile

SOURCE = """
struct Row { count: i16, chosen: bool, label: String, active: bool }
fn tick(mut calls: i32) -> bool {
    calls += 1i32
    false
}
fn score<T>(row: T) -> i32 {
    let mut total = 0i32
    let mut calls = 0i32
    comptime for field in T.fields {
        if !(field.ty != "bool") && field.name != "active" {
            if row.(field) { total += 3i32 }
        } else if field.ty == "i16" {
            total += row.(field).to_i32()
        } else if field.ty == "String" {
            total += row.(field).len().to_i32()
        }
        if field.ty == "String" || tick(mut calls) { total += 10i32 }
        if tick(mut calls) && field.ty != "String" { total += 90i32 }
    }
    calls * 100i32 + total
}
fn main() -> i32 {
    let v = Row { count: 7i16, chosen: true, label: String.from("blue"), active: true }
    if score(v) != 724i32 { return 1i32 }
    0i32
}
"""


def check(cli, stage):
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        source = Path(tmp) / "predicates.slime"
        output = Path(tmp) / "predicates"
        source.write_text(SOURCE)
        assert subprocess.check_output([cli, "run", source, "--no-record"]).strip() == b"0"
        subprocess.run([stage, "build", "-o", output, source], check=True)
        assert subprocess.check_output([output]).strip() == b"0"


if __name__ == "__main__":
    check(*sys.argv[1:])
