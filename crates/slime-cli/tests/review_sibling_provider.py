"""A sibling declaration cannot make another module's calls valid."""
from pathlib import Path
import os
import subprocess
import tempfile

CASE = """
capability Batch {}
struct Permit {}
fn require_batch(x:u64)->u64 uses { Batch } { x+1u64 }
test "local scope" {
    let permit=Permit {}
    with { Batch:permit } {
        assert require_batch(4u64)==5u64
    }
}
"""


def test_sibling_scope():
    cli = Path(os.environ["SLIME_BIN"]).resolve()
    with tempfile.TemporaryDirectory() as raw:
        root = Path(raw)
        src = root / "src"
        src.mkdir()
        (root / "slime.toml").write_text(
            '[package]\nname = "batch_test"\nversion = "0.1.0"\nedition = "0.5"\n'
            '[lib]\npath = "src/lib.slime"\n'
        )
        (src / "lib.slime").write_text("pub mod owner\npub mod reader\n")
        (src / "owner.slime").write_text("pub capability Batch {}\n")
        reader = src / "reader.slime"
        reader.write_text(CASE)
        subprocess.run([cli, "test", root, "--backend", "vm", "--no-record"], check=True)
        for bad in (
            CASE.replace("capability Batch {}", ""),
            CASE.replace("with { Batch:permit }", "if true"),
        ):
            reader.write_text(bad)
            out = subprocess.run([cli, "check", root], capture_output=True, text=True)
            text = out.stdout + out.stderr
            assert out.returncode and "Batch" in text, text


if __name__ == "__main__":
    test_sibling_scope()
