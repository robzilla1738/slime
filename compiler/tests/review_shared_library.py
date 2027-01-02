"""A shared leaf is visible to both direct users, never to the application."""
from pathlib import Path
import subprocess
import sys
import tempfile


def verify(seed, stage):
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        root = Path(tmp)

        def package(name, code, deps=()):
            directory = root / name
            (directory / "src").mkdir(parents=True)
            manifest = (f'[package]\nname="{name}"\nversion="0.1.0"\nedition="2026"\n'
                        '[dependencies]\n')
            for dep in deps:
                manifest += f'{dep} = {{ path = "../{dep}", capabilities = [] }}\n'
            (directory / "slime.toml").write_text(manifest)
            entry = directory / "src" / ("main.slime" if name == "client" else "lib.slime")
            entry.write_text(code)
            return entry

        package("shared_leaf", "pub fn base(x: i32) -> i32 { x * x }")
        package("left_dep", "use shared_leaf.{base}\npub fn low() -> i32 { base(4i32) }",
                ["shared_leaf"])
        package("right_dep", "use shared_leaf.{base}\npub fn high() -> i32 { base(9i32) }",
                ["shared_leaf"])
        main = package("client", "use left_dep.{low}\nuse right_dep.{high}\n"
                       "fn main() -> i32 { high() - low() }", ["left_dep", "right_dep"])
        output = root / "program"
        assert subprocess.check_output([seed, "run", main, "--no-record"]).strip() == b"65"
        assert subprocess.check_output([stage, "run", main]).strip() == b"65"
        subprocess.run([stage, "build", main, "-o", output], check=True)
        assert subprocess.check_output([output]).strip() == b"65"
        main.write_text("use shared_leaf.{base}\nfn main() -> i32 { base(5i32) }")
        for command, expected in [([seed, "run", main, "--no-record"], b"shared_leaf"),
                                  ([stage, "run", main], b"package is not a direct dependency")]:
            result = subprocess.run(command, capture_output=True)
            assert result.returncode != 0 and expected in result.stderr, result


if __name__ == "__main__":
    verify(*sys.argv[1:])
