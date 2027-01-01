"""The ? operator evaluates once and propagates without evaluating the continuation."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class EarlyReturn(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_match_control(self):
        self.compare("""
            fn pick(x: Option<i32>) -> i32 {
                match x { Some(n) => n, None => -1i32 }
            }
            pub fn main() {
                println(pick(Some(7i32)))
                println(pick(None))
            }
        """, "7\n-1\n")

    def test_option_changes_success_type(self):
        self.compare("""
            fn accept(n: i32) -> Option<i32> {
                println(n)
                if n < 0i32 { return None }
                Some(n)
            }
            fn sum(a: i32, b: i32) -> Option<bool> {
                let total = accept(a)? + accept(b)?
                println(total)
                Some(total == 42i32)
            }
            fn show(v: Option<bool>) { match v { Some(b) => println(b), None => println("empty") } }
            pub fn main() {
                show(sum(40i32, 2i32))
                show(sum(-1i32, 9i32))
                show(sum(5i32, -2i32))
            }
        """, "40\n2\n42\ntrue\n-1\nempty\n5\n-2\nempty\n")

    def test_result_preserves_error(self):
        self.compare("""
            fn read(n: i32) -> Result<i32, i32> {
                if n < 0i32 { return Err(n) }
                Ok(n)
            }
            fn inc(n: i32) -> Result<i64, i32> {
                let v = read(n)?
                println("continue")
                Ok(v.to_i64() + 1i64)
            }
            fn show(r: Result<i64, i32>) { match r { Ok(x) => println(x), Err(e) => println(e) } }
            pub fn main() {
                show(inc(41i32))
                show(inc(-93i32))
            }
        """, "continue\n42\n-93\n")

    def test_chained_generic(self):
        self.compare("""
            fn pass<T>(x: Option<T>) -> Option<T> { Some(x?) }
            fn add(x: Option<i32>) -> Option<i32> { Some(pass(pass(x))? + 1i32) }
            fn show(x: Option<i32>) { match x { Some(n) => println(n), None => println("none") } }
            pub fn main() { show(add(Some(8i32))); show(add(None)) }
        """, "9\nnone\n")

    def test_convert_result_error_only_on_failure(self):
        self.compare("""
            trait From<T> { fn from(take value: T) -> Self }
            @copy struct Input { code: i32 }
            @copy struct Output { status: i32 }
            impl From<Input> for Output {
                fn from(take value: Input) -> Output {
                    println("convert")
                    Output { status: value.code + 100i32 }
                }
            }
            fn parse(n: i32) -> Result<i32, Input> {
                if n == 0i32 { return Err(Input { code: 17i32 }) }
                Ok(n)
            }
            fn validate(n: i32) -> Result<i32, Output> uses { Console } { Ok(parse(n)? + 1i32) }
            fn show(r: Result<i32, Output>) {
                match r { Ok(v) => println(v), Err(e) => println(e.status) }
            }
            pub fn main() { show(validate(7i32)); show(validate(0i32)) }
        """, "8\nconvert\n117\n")

    def test_short_circuit(self):
        self.compare("""
            fn fail() -> Option<bool> { println("called"); None }
            fn should_run(run: bool) -> Option<bool> { Some(run && fail()?) }
            fn show(x: Option<bool>) { match x { Some(b) => println(b), None => println("none") } }
            pub fn main() { show(should_run(false)); show(should_run(true)) }
        """, "false\ncalled\nnone\n")

    def test_evaluation_order(self):
        self.compare("""
            fn mark(n: i32) -> i32 { println(n); n }
            fn stop() -> Option<i32> { println("stop"); None }
            fn add(a: i32, b: i32, c: i32) -> i32 { a + b + c }
            fn calc() -> Option<i32> { Some(mark(1i32) + add(mark(2i32), stop()?, mark(3i32))) }
            pub fn main() {
                match calc() { Some(n) => println(n), None => println("none") }
            }
        """, "1\n2\nstop\nnone\n")

    def test_direct_constructors(self):
        self.compare("""
            fn run() -> Result<i64, i32> {
                let good: i32 = Ok(8i32)?
                println(good)
                let bad: i32 = Err(19i32)?
                Ok(bad.to_i64())
            }
            pub fn main() { match run() { Ok(n) => println(n), Err(e) => println(e) } }
        """, "8\n19\n")

    def test_distinct_conversions_into_same_error(self):
        self.compare("""
            trait From<T> { fn from(take value: T) -> Self }
            @copy struct A { code: i32 }
            @copy struct B { id: i32 }
            @copy struct C { result: i32 }
            impl From<A> for C { fn from(take value: A) -> C { C { result: value.code + 1i32 } } }
            impl From<B> for C { fn from(take value: B) -> C { C { result: value.id + 10i32 } } }
            fn a() -> Result<i32,A> { Err(A { code: 5i32 }) }
            fn b() -> Result<i32,B> { Err(B { id: 6i32 }) }
            fn either(first: bool) -> Result<i32,C> { if first { return Ok(a()?) }; Ok(b()?) }
            fn show(r: Result<i32,C>) { match r { Ok(v) => println(v), Err(e) => println(e.result) } }
            pub fn main() { show(either(true)); show(either(false)) }
        """, "6\n16\n")

    def test_invalid_propagation(self):
        cases = [
            "fn f(x: Option<i32>) -> Result<i32, i32> { Ok(x?) }",
            "fn f(x: Result<i32, i32>) -> Option<i32> { Some(x?) }",
            "fn f(x: Result<i32, i32>) -> Result<i32, str> { Ok(x?) }",
            "fn f(x: i32) -> Option<i32> { Some(x?) }",
            "fn f(x: Result<i32, i32>) -> i32 { x? }",
            "struct E { n: i32 }\nimpl E { fn from(x: i32) -> E { E { n: x } } }\n"
            "fn f(x: Result<i32, i32>) -> Result<i32, E> { Ok(x?) }",
        ]
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for source in cases:
                path.write_text(source + "\npub fn main() {}")
                for compiler in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(compiler=compiler, source=source):
                        run = subprocess.run([os.environ[compiler], "check", path],
                                             capture_output=True, text=True, timeout=10)
                        self.assertEqual(run.returncode, 1, run.stderr)
                        if compiler == "SLIME":
                            self.assertIn("E0313", run.stdout + run.stderr)
                        else:
                            self.assertIn("E0313", [d["code"] for d in json.loads(run.stdout)["diags"]])


if __name__ == "__main__":
    unittest.main()
