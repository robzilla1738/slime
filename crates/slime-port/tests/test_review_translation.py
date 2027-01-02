"""Run independent Rust and Go input files through the sibling translators."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
BIN = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "debug"


class TranslationReview(unittest.TestCase):
    def check_translation(self, tool, name, source, check):
        with tempfile.TemporaryDirectory() as folder:
            original = Path(folder) / name
            original.write_text(source)
            translated = original.with_suffix(".slime")
            subprocess.run([BIN / tool, "file", original, "-o", translated], check=True)
            with translated.open("a") as out:
                out.write('\ntest "consumer" { ' + check + ' }\n')
            subprocess.run([os.environ["SLIME_BIN"], "test", translated, "--no-record"], check=True)

    def test_three_way_rotation(self):
        self.check_translation("slime-port", "rotation.go", """package notes
func Spin(n int32) (out int32) {
    var a, b, c int32 = 3, 5, 7
    for n > 0 {
        a, b, c = c, a+b, b
        n--
    }
    out = 100*a + 10*b + c
    return
}
""", "assert Spin(0i32) == 357i32; assert Spin(3i32) == 1015i32")

    def test_default_source_field_update(self):
        self.check_translation("slime-migrate", "price.rs", """struct Boxed { value:i32, spare:i32 }
impl Default for Boxed {
    fn default() -> Self { Self { value: 41, spare: 5 } }
}
fn price() -> i32 {
    let seed = Boxed::default();
    let changed = Boxed { spare: seed.spare + 4, ..seed };
    changed.value + changed.spare
}
""", "assert price() == 50i32")


if __name__ == "__main__":
    unittest.main()
