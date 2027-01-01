"""Inspect and extract success and error payloads in both self-hosted backends."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class WrappedValues(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_match_control(self):
        self.compare("""
            fn show(x: Option<i32>) { match x { Some(v) => println(v), None => println(5i32) } }
            pub fn main() { show(Some(7i32)); show(None) }
        """, "7\n5\n")

    def test_fallback_evaluated_once_after_receiver(self):
        self.compare("""
            fn choose(ok: bool) -> Option<i32> {
                println("receiver")
                if ok { Some(7i32) } else { None }
            }
            fn fallback() -> i32 { println("fallback"); 12i32 }
            pub fn main() {
                println(choose(true).unwrap_or(fallback()))
                println(choose(false).unwrap_or(fallback()))
            }
        """, "receiver\nfallback\n7\nreceiver\nfallback\n12\n")

    def test_eager_fallback_preserves_receiver(self):
        self.compare("""
            fn reset(mut x: Option<i32>) -> i32 { x = None; 31i32 }
            pub fn main() {
                let mut data: Option<i32> = Some(9i32)
                println(data.unwrap_or(reset(mut data)))
                println(data.unwrap_or(7i32))
            }
        """, "9\n7\n")

    def test_option_and_result_tags(self):
        self.compare("""
            fn show(x: Option<bool>, y: Result<i32, str>) {
                println(x.is_some())
                println(x.is_none())
                println(y.is_ok())
                println(y.is_err())
                println(y.unwrap_or(18i32))
            }
            pub fn main() {
                show(Some(false), Ok(23i32))
                show(None, Err("bad"))
            }
        """, "true\nfalse\ntrue\nfalse\n23\nfalse\ntrue\nfalse\ntrue\n18\n")

    def test_generic_payload(self):
        self.compare("""
            fn unwrap<T>(value: Option<T>, fallback: T) -> T {
                value.unwrap_or(fallback)
            }
            pub fn main() {
                let item: Option<str> = None
                println(unwrap(item, "empty"))
                println(unwrap(Some(49i32), 2i32))
            }
        """, "empty\n49\n")

    def test_success_unwrap_and_expect(self):
        self.compare("""
            pub fn main() {
                let x: Option<i32> = Some(9i32)
                let y: Result<i32, bool> = Ok(13i32)
                println(x.unwrap())
                println(y.unwrap())
                println(x.expect("x"))
                println(y.expect("y"))
            }
        """, "9\n13\n9\n13\n")

    def test_converting_payloads(self):
        self.compare("""
            fn fallback() -> str { println("arg"); "no value" }
            fn show(x: Option<i32>) {
                let r: Result<i32, str> = x.ok_or(fallback())
                println(r.ok().unwrap_or(123i32))
                let s: Result<i32, str> = x.ok_or(fallback())
                println(s.err().unwrap_or("success"))
            }
            pub fn main() { show(Some(9i32)); show(None) }
        """, "arg\n9\narg\nsuccess\narg\n123\narg\nno value\n")

    def test_direct_constructors(self):
        self.compare("""
            pub fn main() {
                println(Some(71i32).unwrap())
                println(Ok(18i32).unwrap_or(28i32))
            }
        """, "71\n18\n")

    def test_failed_unwrap_runs_cleanup(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            root = Path(work)
            path = root / "main.slime"
            binary = root / "main"
            stage = os.environ["Z03_SLIMEC"]
            for declaration, call in [
                ("Option<i32> = None", "unwrap()"),
                ("Result<i32, str> = Err(\"bad\")", 'expect("failed")'),
            ]:
                path.write_text('pub fn main() { defer println("cleanup"); let x: '
                                + declaration + '; println(x.' + call + ') }')
                subprocess.run([stage, "build", path, "--rt", "compiler/rt/slime_selfhost_rt.c",
                                "-o", binary], check=True, timeout=15)
                for command in ([os.environ["SLIME"], "run", path], [stage, "run", path], [binary]):
                    with self.subTest(command=command, declaration=declaration):
                        run = subprocess.run(command, capture_output=True, text=True, timeout=10)
                        self.assertNotEqual(run.returncode, 0)
                        if command[0] != os.environ["SLIME"]:
                            self.assertEqual(run.stdout, "cleanup\n")
                            self.assertNotIn("unsupported", run.stderr)

    def test_move_only_success(self):
        self.compare("""
            pub fn main() {
                let x: Option<String> = Some(String.from("ready"))
                println(x.is_none())
                println(x.is_some())
                println(x.unwrap())
            }
        """, "false\ntrue\nready\n")

    def test_move_only_fallback(self):
        # The current Rust seed rejects the non-Copy merge. Exercise the
        # stage backends directly against independent payloads for both tags.
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            binary = path.with_suffix("")
            path.write_text("""
                pub fn main() {
                    let x: Option<String> = Some(String.from("ready"))
                    let y: Option<String> = None
                    let fallback = String.from("default")
                    println(x.unwrap_or(fallback))
                    println(y.unwrap_or(String.from("other")))
                }
            """)
            stage = os.environ["Z03_SLIMEC"]
            subprocess.run([stage, "build", path, "--rt", "compiler/rt/slime_selfhost_rt.c",
                            "-o", binary], check=True, timeout=15)
            for command in ([stage, "run", path], [binary]):
                with self.subTest(command=command):
                    run = subprocess.run(command, capture_output=True, text=True, timeout=10)
                    self.assertEqual(run.returncode, 0, run.stderr)
                    self.assertEqual(run.stdout, "ready\nother\n")

    def test_invalid_fallbacks(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for call, code in [
                ("unwrap_or()", "E0323"),
                ("unwrap_or(1i32, 2i32)", "E0323"),
                ("unwrap_or(false)", "E_TYPE_MISMATCH"),
                ("is_none(9i32)", "E0310"),
                ("is_ok()", "E0310"),
                ("ok_or()", "E0309"),
            ]:
                path.write_text(f"fn f(v: Option<i32>) {{ println(v.{call}) }}\npub fn main() {{}}")
                for compiler in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(compiler=compiler, call=call):
                        run = subprocess.run([os.environ[compiler], "check", path],
                                             capture_output=True, text=True, timeout=10)
                        self.assertEqual(run.returncode, 1, run.stderr)
                        if compiler == "SLIME":
                            self.assertIn(code, run.stdout + run.stderr)
                        else:
                            self.assertIn(code, [d["code"] for d in json.loads(run.stdout)["diags"]])

    def test_consumed_values(self):
        programs = [
            ("fn f(take x: Option<String>) { let _ = x.unwrap(); println(x.is_none()) }", "E_USE_AFTER_MOVE"),
            ("fn f(take x: Option<String>, take s: String) { let _ = x.unwrap_or(s); println(s) }", "E_USE_AFTER_MOVE"),
            ("fn f(take x: Option<String>) { let _ = x.ok_or(2i32); let _ = x.ok_or(3i32) }", "E0407"),
            ("fn f(take x: Result<String, i32>) { let _ = x.ok(); let _ = x.err() }", "E0407"),
        ]
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for source, code in programs:
                path.write_text(source + "\npub fn main() {}")
                for compiler in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(compiler=compiler, source=source):
                        run = subprocess.run([os.environ[compiler], "check", path],
                                             capture_output=True, text=True, timeout=10)
                        self.assertEqual(run.returncode, 1, run.stderr)
                        self.assertIn(code, run.stdout + run.stderr)


if __name__ == "__main__":
    unittest.main()
