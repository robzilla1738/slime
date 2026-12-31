"""Exercise the exact composite PDB assertion on real freestanding COFF builds."""
import subprocess
import tempfile
import unittest
from pathlib import Path

SUITE = Path(__file__).with_name("t07_live_debugger.rs")
SOURCE = """
struct Point { int x; long long y; };
enum KindTag { Alpha, Beta };
union KindPayload PAYLOAD;
struct Container {
    struct Point pt;
    enum KindTag tag;
    union KindPayload *data;
    ELEMENT samples[COUNT];
};
volatile struct Container record;
int main(void) {
    return record.pt.x + record.tag + record.samples[0] + EXTRA;
}
"""


class CodeViewRecords(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory(prefix="slime pdb ")
        cls.addClassCleanup(tmp.cleanup)
        cls.root = Path(tmp.name)
        source = SUITE.read_text(encoding="utf-8")
        start = source.index("fn assert_composite_pdb(")
        end = source.index("\n}", start) + 2
        # Compile just the checker, without registering the Rust integration
        # suite a second time or maintaining a second copy of its predicates.
        checker = cls.root / "check.rs"
        checker.write_text(
            "use std::process::Command;\n" + source[start:end]
            + '\nfn main() { assert_composite_pdb(std::path::Path::new(".")); }\n',
            encoding="utf-8",
        )
        cls.checker = cls.root / "check.exe"
        subprocess.run(["rustc", "--edition=2021", checker, "-o", cls.checker], check=True)

    def check(self, element, count, complete):
        root = self.root / self._testMethodName
        root.mkdir()
        payload = "{ int value; long long wide; }" if complete else ""
        read = "record.data->value" if complete else "(record.data != 0)"
        text = (SOURCE.replace("PAYLOAD", payload).replace("EXTRA", read)
                .replace("ELEMENT", element).replace("COUNT", str(count)))
        (root / "types.c").write_text(text, encoding="utf-8")
        subprocess.run([
            "clang", "--target=x86_64-pc-windows-msvc", "-ffreestanding",
            "-fstandalone-debug", "-g", "-gcodeview", "-c", "types.c", "-o", "types.obj",
        ], cwd=root, check=True)
        subprocess.run([
            "lld-link", "/nodefaultlib", "/entry:main", "/subsystem:console", "/debug:full",
            "/out:comp.exe", "/pdb:comp.pdb", "types.obj",
        ], cwd=root, check=True)
        return subprocess.run([self.checker], cwd=root, text=True, capture_output=True)

    def test_complete_composites(self):
        result = self.check("int", 3, True)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_twelve_bytes_do_not_prove_three_integers(self):
        result = self.check("unsigned char", 12, True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("[i32; 3]", result.stderr)

    def test_pointer_to_incomplete_union_is_insufficient(self):
        result = self.check("int", 3, False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("KindPayload", result.stderr)
        self.assertIn("forward ref", result.stderr)


if __name__ == "__main__":
    unittest.main()
