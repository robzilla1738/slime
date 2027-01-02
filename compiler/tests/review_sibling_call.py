"""Each dependency should resolve the helper imported by its adapter locally."""
from pathlib import Path
import subprocess
import sys
import tempfile


def verify(seed, stage):
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        root = Path(tmp)
        for name, value in [("left_api", 13), ("right_api", 37), ("client", 2)]:
            package = root / name
            src = package / "src"
            src.mkdir(parents=True)
            manifest = f'[package]\nname="{name}"\nversion="0.1.0"\nedition="2026"\n'
            (src / "detail.slime").write_text(f"pub fn number() -> i32 {{ {value}i32 }}")
            (src / "adapter.slime").write_text(
                "use super.detail.{number}\npub fn score() -> i32 { number() * 2i32 }")
            code = "mod detail\nmod adapter\n"
            if name == "client":
                manifest += ('[dependencies]\nleft_api={path="../left_api"}\n'
                             'right_api={path="../right_api"}\n')
                code += ("use left_api.{left}\nuse right_api.{right}\n"
                         "fn main() -> i32 { right() - left() - adapter.score() }")
                entry = src / "main.slime"
            else:
                code += "pub fn " + name.split("_")[0] + "() -> i32 { adapter.score() }"
                entry = src / "lib.slime"
            (package / "slime.toml").write_text(manifest)
            entry.write_text(code)
        binary = root / "result"
        assert subprocess.check_output([seed, "run", entry, "--no-record"]).strip() == b"44"
        assert subprocess.check_output([stage, "run", entry]).strip() == b"44"
        subprocess.run([stage, "build", entry, "-o", binary], check=True)
        assert subprocess.check_output([binary]).strip() == b"44"


if __name__ == "__main__":
    verify(*sys.argv[1:])
