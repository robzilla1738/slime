"""Exercise nested lexical providers and ensure grants end at the closing brace."""
import os
from pathlib import Path
import subprocess
import tempfile

SOURCE = """
capability Work {}
capability Trace {}
struct Token {}
fn work(n:u32)->u32 uses { Work } { n+1u32 }
fn both(n:u32)->u32 uses { Work, Trace } { work(n)+2u32 }
test "two scopes can nest without losing the ambient requirement" {
    let first = Token {}
    with { Work:first } {
        let second = Token {}
        with { Trace:second } {
            assert both(6u32)==9u32
        }
        assert work(9u32)==10u32
    }
}
"""


def test_nested_tasks():
    cli = Path(os.environ["SLIME_BIN"]).resolve()
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "nested.slime"
        path.write_text(SOURCE)
        for backend in ["vm", "jit"]:
            subprocess.run([cli, "test", path, "--no-record", "--backend", backend], check=True)
        for call in ("both(6u32)", "work(6u32)"):
            path.write_text(SOURCE.rstrip()[:-1] + f"    let ignored={call}\n}}\n")
            output = subprocess.run([cli, "check", path], capture_output=True, text=True)
            detail = output.stdout + output.stderr
            assert output.returncode and "E0315" in detail, detail


if __name__ == "__main__":
    test_nested_tasks()
