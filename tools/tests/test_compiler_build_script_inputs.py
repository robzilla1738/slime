"""Compare compiler provenance after a dependency gains a build script."""

import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]


class BuildInputs(unittest.TestCase):
    def test_new_sibling_build_script_changes_compiler_identity(self):
        with tempfile.TemporaryDirectory(prefix="compiler identity ") as tmp:
            root = Path(tmp)
            cli = root / "crates/slime-cli"
            dep = root / "crates/library"
            (cli / "src/commands/show").mkdir(parents=True)
            (dep / "src").mkdir(parents=True)
            (dep / "src/lib.rs").write_text("pub fn example() {}")
            (dep / "Cargo.toml").write_text('[package]\nname="library"\nversion="0.1.0"\nedition="2021"\n')
            (root / "Cargo.toml").write_text(
                '[workspace]\nresolver="2"\nmembers=["crates/slime-cli","crates/library"]\n'
            )
            (cli / "Cargo.toml").write_text(
                '[package]\nname="slime"\nversion="0.1.0"\nedition="2021"\n'
                '[dependencies]\nlibrary={path="../library"}\n[build-dependencies]\nflate2="1"\n'
            )
            (cli / "src/main.rs").write_text(
                'fn main() { library::example(); println!("{}",env!("SLIME_COMPILER_CONTENT_SHA256")); }'
            )
            (cli / "src/commands/show/mod.rs").touch()
            script = ROOT / "crates/slime-cli/build.rs"
            shutil.copyfile(script, cli / "build.rs")
            for name in re.findall(r'"\.\./\.\./([^"]+)"', script.read_text()):
                path = root / name
                path.parent.mkdir(exist_ok=True, parents=True)
                path.write_text(name)

            def identity(target):
                return subprocess.check_output(
                    ["cargo", "run", "--offline", "--quiet", "-p", "slime"], cwd=root,
                    env=dict(os.environ, CARGO_TARGET_DIR=str(root / target)), timeout=120,
                )

            before = identity("incremental")
            (dep / "build.rs").write_text('fn main() { println!("cargo::rustc-cfg=extra"); }')
            after = identity("incremental")
            clean = identity("fresh")
            self.assertNotEqual(before, clean)
            self.assertEqual(after, clean)


if __name__ == "__main__":
    unittest.main()
