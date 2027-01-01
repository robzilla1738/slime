"""Map insertion consumes owned inputs while a lookup borrows a text key."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class MapMoves(unittest.TestCase):
    def test_insert_and_lookup(self):
        program = """
            pub fn main() {
                let mut s: Map<String,String> = Map.new()
                let a = String.from("blue")
                let b = String.from("tree")
                let query = String.from("blue")
                s.insert(a,b)
                assert s.contains_key(query.as_str())
                println(WHICH)
            }
        """
        with tempfile.TemporaryDirectory(dir=".") as work:
            source = Path(work) / "main.slime"
            for name in ("query", "a", "b"):
                source.write_text(program.replace("WHICH", name))
                for engine in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(name=name, engine=engine):
                        result = subprocess.run([os.environ[engine], "check", source],
                                                capture_output=True, text=True, timeout=12)
                        if name == "query":
                            self.assertEqual(result.returncode, 0, result.stderr)
                        else:
                            self.assertNotEqual(result.returncode, 0)
                            self.assertIn("E_USE_AFTER_MOVE", result.stderr + result.stdout)


if __name__ == "__main__":
    unittest.main()
