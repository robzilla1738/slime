"""Independent numerical controls and standard library execution checks."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class Runtime(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_checked_control(self):
        self.compare("pub fn main() { println(247u32.to_u8().to_u32()) }", "247\n")

    def test_byte_methods(self):
        self.compare("""
            pub fn main() {
                println((-258i32).wrap_u8().to_u32())
                println(257u64.wrap_u8().to_u32())
                println(511u32.clamp_u8().to_u32())
                println((-77i64).clamp_u8().to_u32())
                println((-767.125f64).wrap_u8().to_u32())
                println(257.75f32.wrap_u8().to_u32())
                println(254.875f64.clamp_u8().to_u32())
                println(4294967296.25f64.clamp_u8().to_u32())
            }
        """, "254\n1\n255\n0\n1\n1\n254\n255\n")

    def test_text_mutations(self):
        self.compare("""
            struct Report { data: String }
            pub fn main() {
                let mut r = Report { data: String.with_capacity(4usize) }
                r.data.push_str("Å")
                println(r.data.push_scalar(0x1f642u32))
                println(r.data.push_scalar(0xdfffu32))
                r.data.push_u64_dec(18446744073709551615u64)
                let view = r.data.as_str()
                println(view.starts_with("Å"))
                println(view.ends_with("15"))
                println(view.contains("🙂184"))
                println(view)
                r.data.clear()
                println(r.data.len())
            }
        """, "true\nfalse\ntrue\ntrue\ntrue\nÅ🙂18446744073709551615\n0\n")

    def test_text_delimiters(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            src = Path(work) / "delimiter.slime"
            src.write_text("""
                test "first complete delimiter" {
                    let s = "x🙂y🙂z"
                    assert s.split_once("🙂") == Some(("x", "y🙂z"))
                    assert s.split_once("--") == None
                    assert s.split_once("") == Some(("", s))
                    assert s.split_once("z") == Some(("x🙂y🙂", ""))
                }
            """)
            self.vm_test(src, 1)

    def test_split_result(self):
        self.compare("""
            pub fn main() {
                let text = String.from("abc🙂def")
                match text.split_once("🙂") {
                    Some((first, second)) => { println(first); println(second) },
                    None => { println("missing") },
                }
            }
        """, "abc\ndef\n")

    def test_vector_writes_and_lookups(self):
        self.compare("""
            struct Buffer { values: Vec<i32> }
            pub fn main() {
                let mut buf = Buffer { values: Vec.new() }
                buf.values.reserve(12usize)
                buf.values.push(30)
                buf.values.push(50)
                buf.values.push(80)
                buf.values.swap(0usize, 2usize)
                println(buf.values.get(0usize).unwrap_or(-1))
                println(buf.values.get(3usize).unwrap_or(-1))
                println(buf.values.swap_remove(0usize).unwrap_or(-1))
                println(buf.values.remove(0usize).unwrap_or(-1))
                println(buf.values.pop().unwrap_or(-1))
                println(buf.values.pop().unwrap_or(-1))
                let mut bytes: Vec<u8> = Vec.new()
                bytes.push(47u8)
                println(bytes.pop().unwrap_or(0u8).to_u32())
                bytes.push(19u8)
                bytes.clear()
                println(bytes.len())
            }
        """, "80\n-1\n80\n30\n50\n-1\n47\n0\n")

    def test_existing_libraries(self):
        for module, count in [
            ("a11y", 2), ("arrow", 1), ("bitset", 1), ("compress", 2),
            ("interner", 1), ("io", 5), ("msgpack", 1), ("parquet", 1),
            ("protobuf", 1), ("slotmap", 1), ("wire", 2), ("yaml", 1), ("zip", 1),
            ("str", 1), ("path", 1), ("ordered_map", 1), ("http", 4),
            ("io_stream", 1), ("rpc", 2), ("tar", 1), ("term", 1),
            ("time", 1), ("utf8", 9), ("vec", 1),
        ]:
            self.vm_test(Path("std") / (module + ".slime"), count)

    def test_mutable_ranges(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            src = Path(work) / "slices.slime"
            src.write_text("""
                fn increment(mut xs: [i32]) {
                    for i in 0usize..xs.len() { xs[i] += 2 }
                }
                fn digits(r: Range<i32>) -> i32 {
                    let mut out = 0
                    for i in r { out = 10 * out + i }
                    out
                }
                test "mutable range writes are restricted to the selected rows" {
                    let mut values = [1i32, 2, 3, 4, 5]
                    increment(mut values[1usize..4usize])
                    assert values[0usize] == 1 && values[4usize] == 5
                    assert values[1usize] == 4 && values[3usize] == 6
                    let mut v: Vec<i32> = Vec.new()
                    v.push(7)
                    increment(mut v.as_mut_slice())
                    assert v[0usize] == 9
                }
                test "ranges retain bounds and traversal direction" {
                    assert digits(2..5) == 234
                    assert digits((2..=4).rev()) == 432
                    assert digits(5..2) == 0
                }
            """)
            self.vm_test(src, 2)

    def test_failed_assert_location(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            src = Path(work) / "broken.slime"
            source = 'test "failure" { assert true; assert false }'
            src.write_text(source)
            run = subprocess.run([os.environ["Z03_SLIMEC"], "test", src, "--no-record", "--json"],
                                 capture_output=True, text=True, timeout=10)
            self.assertEqual(run.returncode, 1)
            error = json.loads(run.stdout)["tests"][0]["error"]
            self.assertIn(f"assertion failed at byte {source.index('assert false')}", error)

    def test_match_alternatives(self):
        self.compare("""
            enum Packet { Data(i32), Handle(i32, i32), Close }
            impl Packet {
                fn from_id(id: i32) -> Packet {
                    match id {
                        2 | 4 | 8 => Packet.Handle(0, id),
                        1 | 3 => Packet.Data(2 * id),
                        _ => Packet.Close,
                    }
                }
            }
            fn amount(pkt: Packet) -> i32 {
                match pkt {
                    Packet.Data(x) | Packet.Handle(_, x) => x,
                    Packet.Close => -1,
                }
            }
            pub fn main() {
                println(amount(Packet.from_id(4)))
                println(amount(Packet.from_id(3)))
                println(amount(Packet.from_id(7)))
            }
        """, "4\n6\n-1\n")

    def test_conditional_binding(self):
        self.compare("""
            pub fn main() {
                let n = 17
                let item: Option<(i32, i32)> = Some((3,4))
                if let Some((n, 4)) = item { println(n) }
                if let Some((n, 5)) = item { println(n) }
                println(n)
                let mut values: Vec<i32> = Vec.new()
                values.push(8)
                values.push(12)
                while let Some(n) = values.pop() { println(n) }
                println(n)
            }
        """, "3\n17\n12\n8\n17\n")

    def vm_test(self, file, wanted):
        for key in ("SLIME", "Z03_SLIMEC"):
            with self.subTest(compiler=key, file=file):
                run = subprocess.run([os.environ[key], "test", file, "--json", "--no-record"],
                                     capture_output=True, text=True, timeout=15)
                # A detached source file may not define inherent impls on
                # built-ins. The seed already embeds str and Vec. Exercise
                # their exact test blocks as clients when coherence rejects
                # the second definition. The stage runs the whole file.
                if key == "SLIME" and file in (Path("std/str.slime"), Path("std/vec.slime")) and run.returncode:
                    self.assertEqual({d["code"] for d in json.loads(run.stdout)}, {"E0316"})
                    with tempfile.TemporaryDirectory(dir=".") as work:
                        source = file.read_text()
                        client = Path(work) / "client.slime"
                        client.write_text(source[source.index('test "'):])
                        run = subprocess.run([os.environ[key], "test", client, "--json", "--no-record"],
                                             capture_output=True, text=True, timeout=15)
                self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
                data = json.loads(run.stdout)
                self.assertEqual(data["passed"], wanted)
                self.assertEqual(data["failed"], 0)

    def test_aggregate_payload_comparison(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            src = Path(work) / "comparisons.slime"
            src.write_text("""
                test "alternatives and fields" {
                    let a: Option<i32> = Some(42)
                    let b: Option<i32> = Some(41)
                    let c: Option<i32> = None
                    assert a == Some(42)
                    assert b != a
                    assert c != b
                    let x: Result<Option<i32>, i32> = Ok(a)
                    let y: Result<Option<i32>, i32> = Ok(b)
                    let z: Result<Option<i32>, i32> = Err(42)
                    assert x != y
                    assert x != z
                    assert x == Ok(Some(42))
                }
            """)
            self.vm_test(src, 1)


if __name__ == "__main__":
    unittest.main()
