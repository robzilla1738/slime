"""The downloadable CLI must run without its separately recoverable line tables."""
from pathlib import Path
import subprocess
import sys
import shutil
import tarfile
import tempfile
import unittest


def lines(path):
    return subprocess.check_output(["llvm-dwarfdump", "--debug-line", path])


class CompilerSymbols(unittest.TestCase):
    def test_cargo_symbol_link(self):
        if sys.platform != "darwin":
            return
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            build = work / "build"
            build.mkdir()
            source = build / "fixture.rs"
            source.write_text("fn main() {}\n")
            subprocess.run(["rustc", "-Cdebuginfo=line-tables-only", "-Csplit-debuginfo=packed",
                            source, "-o", build / "slime"], check=True)
            shutil.copy(build / "slime", work / "slime")
            (work / "slime.dSYM").symlink_to("build/slime.dSYM")
            (work / "kit/bin").mkdir(parents=True)
            stage = Path(__file__).with_name("stage-compiler.sh")
            subprocess.run(["bash", stage, work / "slime", work / "kit", work / "out", "0"], check=True)
            with tarfile.open(work / "out/symbols/kit.tar.gz") as tar:
                self.assertTrue(tar.getmember("kit/bin/slime.dSYM/Contents/Resources/DWARF/slime").isfile())

    def test_separate_symbols(self):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            source = work / "fixture.rs"
            source.write_text('fn main() { println!("running") }\n')
            compiler = work / "slime"
            flags = ["-Cdebuginfo=line-tables-only"]
            if sys.platform == "darwin":
                flags.append("-Csplit-debuginfo=packed")
            subprocess.run(["rustc", *flags, source, "-o", compiler], check=True)
            self.assertEqual(subprocess.check_output([compiler]), b"running\n")

            root = work / "kit"
            (root / "bin").mkdir(parents=True)
            stage = Path(__file__).with_name("stage-compiler.sh")
            subprocess.run(["bash", stage, compiler, root, work / "out", "0"], check=True)
            installed = root / "bin/slime"
            self.assertEqual(subprocess.check_output([installed]), b"running\n")
            self.assertNotIn(b"fixture.rs", lines(installed))
            with tarfile.open(work / "out/symbols/kit.tar.gz") as tar:
                tar.extractall(work / "symbols", filter="data")
            symbols = work / "symbols/kit/bin"
            if sys.platform == "darwin":
                debug = symbols / "slime.dSYM/Contents/Resources/DWARF/slime"
            else:
                debug = symbols / "slime.debug"
            self.assertIn(b"fixture.rs", lines(debug))


if __name__ == "__main__":
    unittest.main()
