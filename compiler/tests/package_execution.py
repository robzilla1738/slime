"""Exercise concrete named payloads and public package APIs without rewriting them."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


def library(name):
    return Path(f"packages/{name}/src/lib.slime").read_text()


class PackageExecution(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_record_named_pattern(self):
        self.compare("""
            struct Sample<T> { value: T, enabled: bool }
            fn score(s: Sample<i32>) -> i32 {
                match s {
                    Sample { enabled: true, value: amount } => amount,
                    _ => -1i32,
                }
            }
            pub fn main() {
                println(score(Sample { value: 19i32, enabled: true }))
                println(score(Sample { value: 31i32, enabled: false }))
            }
        """, "19\n-1\n")

    def test_positional_control(self):
        self.compare("""
            enum Event<T> { Value(T), Done }
            pub fn main() {
                let e = Event.Value(42i32)
                println(match e { Event.Value(v) => v, Event.Done => 0i32 })
            }
        """, "42\n")

    def test_named_payloads_ignore_initializer_order(self):
        self.compare("""
            enum Event<T> { Reading { n: T, good: bool }, Done }
            fn read(e: Event<i32>) -> i32 {
                match e {
                    .Reading { good: true, n } => n,
                    .Reading { n } => -n,
                    .Done => 0i32,
                }
            }
            pub fn main() {
                let a: Event<i32> = Event.Reading { good: true, n: 42i32 }
                let b: Event<i32> = Event.Reading { n: 8i32, good: false }
                let c: Event<i32> = Event.Done
                println(read(a))
                println(read(b))
                println(read(c))
            }
        """, "42\n-8\n0\n")

    def test_inferred_payload_and_renamed_binding(self):
        self.compare("""
            enum Row<T> { Record { value: T, enabled: bool }, End }
            pub fn main() {
                let r = Row.Record { value: 73i32, enabled: true }
                let score = match r {
                    Row.Record { value: amount } => amount,
                    Row.End => -1i32,
                }
                println(score)
            }
        """, "73\n")

    def test_malformed_named_payloads(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for expr in [
                "Event.Data { value: 42i32 }",
                "Event.Data { value: 42i32, valid: 9i32 }",
                "Event.Data { value: 42i32, other: false }",
                "Event.Data { value: 42i32, value: 1i32 }",
            ]:
                path.write_text("""
                    enum Event<T> { Data { value: T, valid: bool }, None }
                    pub fn main() { let x: Event<i32> = """ + expr + " }")
                for compiler in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(compiler=compiler, expr=expr):
                        result = subprocess.run([os.environ[compiler], "check", path],
                                                capture_output=True, text=True, timeout=10)
                        self.assertGreater(result.returncode, 0)
                        self.assertIn("E0", result.stdout + result.stderr)

    def test_duplicate_receivers(self):
        self.compare("""
            mod small
            mod large
            pub fn main() { println(small.probe()); println(large.probe()) }
        """, "12\n18\n", {
            "small": """
                struct Scale<T> { factor: T }
                impl<T> Scale<T> {
                    fn get(self) -> T { self.factor }
                }
                pub fn probe() -> i32 { let s = Scale { factor: 12i32 }; s.get() }
            """,
            "large": """
                struct Scale<T> { base: T, shift: T }
                impl<T> Scale<T> {
                    fn get(self) -> T { self.shift }
                }
                pub fn probe() -> i32 { let s = Scale { base: 7i32, shift: 18i32 }; s.get() }
            """,
        })

    def test_audio_envelope(self):
        self.compare(library("audio_biquad") + """
            pub fn main() {
                let mut envelope = Adsr { stage: 1u32, level: 0.0f32, attack_rate: 0.5f32,
                    decay_rate: 0.25f32, sustain: 0.5f32, release_rate: 0.5f32 }
                for _ in 0u32..4u32 { println((100.0f32 * envelope.step()).round_i32()) }
                println(envelope.stage)
            }
        """, "50\n100\n75\n50\n3\n")

    def test_color_contrast(self):
        self.compare(library("color_oklab") + """
            pub fn main() {
                let white = Rgb { r: 1.0f32, g: 1.0f32, b: 1.0f32 }
                let black = Rgb { r: 0.0f32, g: 0.0f32, b: 0.0f32 }
                println(wcag_contrast(white, black).round_i32())
                println(wcag_contrast(white, white).round_i32())
            }
        """, "21\n1\n")

    def test_decimal_money(self):
        self.compare(library("decimal_money") + """
            fn rounded(n: i64) -> i64 {
                match div_round_half_even(n, 2i64) {
                    Ok(value) => value, Err(_) => -99i64,
                }
            }
            pub fn main() {
                println(rounded(5i64))
                println(rounded(7i64))
                println(rounded(-5i64))
            }
        """, "2\n4\n-2\n")

    def test_csv_table(self):
        self.compare(library("csv_table") + """
            pub fn main() {
                let row = [97u8, 44u8, 34u8, 44u8, 34u8, 44u8, 98u8]
                println(count_fields(row))
            }
            mod crc_hash
        """, "3\n", {"crc_hash": library("crc_hash")})


if __name__ == "__main__":
    unittest.main()
