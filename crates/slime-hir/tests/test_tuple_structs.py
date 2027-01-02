"""Cross-engine checks for tuple structs against a compiled Rust reference."""
from pathlib import Path
import os
import subprocess
import unittest


ROOT = Path(__file__).resolve().parents[3]
OUT = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve() / "tuple-proof"
CLI = Path(os.environ.get("SLIME_BIN", OUT.parent / "debug/slime")).resolve()
RUST = """
struct Id(pub i32);
struct Pair<T>(pub T, pub i32);
const BASE: Id = Id(37);
fn main() {
    let pair = Pair(Id(BASE.0 + 1), 4);
    let Pair(Id(a), b) = pair;
    println!("{}", a+b);
}
"""
SLIME = """
pub fn main() -> i32 {
    let pair = Pair(Id(BASE.0 + 1), 4)
    let Pair(Id(a), b) = pair
    a + b
}
struct Id(pub i32)
struct Pair<T>(pub T, pub i32)
const BASE: Id = Id(37)
"""


def command(*args, ok=True):
    p = subprocess.run(args, cwd=OUT, text=True, capture_output=True, timeout=90)
    if (p.returncode == 0) != ok:
        raise AssertionError(p.stderr + p.stdout)
    return (p.stdout if ok else p.stderr + p.stdout).strip()


class TupleStructs(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        OUT.mkdir(exist_ok=True, parents=True)
        (OUT / "reference.rs").write_text(RUST)
        command("rustc", "--edition=2021", "reference.rs", "-o", "reference")
        cls.answer = command(OUT / "reference")
        if cls.answer != "42":
            raise AssertionError(cls.answer)

    def compare(self, name, src):
        source = OUT / f"{name}.slime"
        source.write_text(src)
        for engine in ["vm", "jit", "native"]:
            self.assertEqual(command(CLI, "run", "--no-record", "--backend", engine, source),
                             self.answer, engine)
        command(CLI, "build", source, "--target", "wasm", "--out", "wasm")
        js = """
const api = new WebAssembly.Instance(new WebAssembly.Module(
    require("fs").readFileSync(process.argv[1]))).exports;
const result = api.main();
if (new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value, true)) throw Error("trap");
console.log(result);
"""
        self.assertEqual(command("node", "-e", js, f"wasm/{name}.wasm"), self.answer)

    def test_named_control(self):
        self.compare("named", """
struct Pair { pub left: i32, pub right: i32 }
pub fn main() -> i32 {
    let pair = Pair { left: 38, right: 4 }
    pair.left + pair.right
}
""")

    def test_nested_generic_pattern_and_const(self):
        self.compare("tuple", SLIME)

    def test_mutable_projection(self):
        self.compare("mutation", """
struct Pair(pub i32, pub i32)
pub fn main() -> i32 {
    let mut pair = Pair(35, 4)
    pair.0 += 3
    pair.0 + pair.1
}
""")

    def test_self_constructor(self):
        self.compare("method", """
struct Id(pub i32)
impl Id {
    fn build(n: i32) -> Id { Self(n) }
}
pub fn main() -> i32 { Id.build(42).0 }
""")

    def test_shadowing_local_remains_callable(self):
        self.compare("shadow", """
struct Id(pub i32)
pub fn main() -> i32 {
    let Id = |n: i32| n + 1
    Id(41)
}
""")

    def test_qualified_constant_and_import_alias(self):
        package = OUT / "cross"
        src = package / "src"
        src.mkdir(exist_ok=True, parents=True)
        (package / "slime.toml").write_text(
            '[package]\nname="tuple_case"\nversion="0.1.0"\nedition="0.5"\n'
            '[bin]\npath="src/main.slime"\n')
        (src / "ids.slime").write_text("pub struct Id(pub i32)\n")
        (src / "main.slime").write_text("""
mod ids
use ids.Id as Key
const ZERO: Key = ids.Id(20)
pub fn main() -> i32 {
    let Key(a) = Key(22)
    a + ZERO.0
}
""")
        for engine in ["vm", "jit", "native"]:
            self.assertEqual(command(CLI, "run", "--no-record", "--backend", engine, package),
                             self.answer, engine)

    def test_pattern_requires_every_slot(self):
        (OUT / "bad_pattern.slime").write_text("""
struct Id(pub i32, pub i32)
pub fn main() -> i32 { let Id(x) = Id(42, 0); x }
""")
        self.assertIn("E0320", command(CLI, "check", "bad_pattern.slime", ok=False))

    def test_nonconstant_payload_is_rejected(self):
        (OUT / "bad_const.slime").write_text("""
struct Id(pub i32)
fn compute() -> i32 { 4 }
const TEST: Id = Id(compute())
pub fn main() -> i32 { TEST.0 }
""")
        self.assertIn("E0321", command(CLI, "check", "bad_const.slime", ok=False))

    def test_bad_constructors_are_rejected(self):
        for call in ["Id()", "Id(1, 2)", "Id(false)", "Named(1)", "Id(2).1"]:
            with self.subTest(call=call):
                (OUT / "bad.slime").write_text(
                    "struct Id(pub i32)\nstruct Named { pub n: i32 }\n"
                    f"pub fn main() -> i32 {{ let x = {call}; 0 }}\n")
                self.assertIn("error[", command(CLI, "check", "bad.slime", ok=False))


if __name__ == "__main__":
    unittest.main()
