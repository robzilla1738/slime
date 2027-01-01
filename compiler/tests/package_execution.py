"""Exercise concrete named payloads and public package APIs without rewriting them."""
from pathlib import Path
import unittest

import generic_calls


def library(name):
    return Path(f"packages/{name}/src/lib.slime").read_text()


class PackageExecution(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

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
