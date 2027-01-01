"""Compile the public in-memory APIs alongside unrelated capability users."""
from pathlib import Path
import unittest

import native_testing


class Streams(unittest.TestCase):
    compare = native_testing.NativeTesting.compare

    def test_control(self):
        self.compare("""
            fn double(x: i32) -> i32 { 2 * x }
            fn apply(f: fn(i32) -> i32, x: i32) -> i32 { f(x) }
            fn recurse(n: i32) -> i32 {
                if n == 0 { 0 } else { n + recurse(n - 1) }
            }
            test "function values and recursion" {
                assert apply(double, recurse(6)) == 42
            }
        """)

    def test_unused_resource(self):
        self.compare("""
            struct Session { socket: TcpStream }
            enum Reply { Ready(Session), Closed }
            fn close(take conn: Session) -> Reply { Reply.Ready(conn) }
            struct Header { code: u16 }
            impl Header {
                fn ok(self) -> bool { self.code == 200u16 }
            }
            test "independent header" {
                let h = Header { code: 200u16 }
                assert h.ok()
            }
        """)

    def test_trait_payload(self):
        self.compare("""
            trait Chunks { fn get(self) -> Option<Vec<u8>> }
            struct Cursor { byte: u8 }
            impl Chunks for Cursor {
                fn get(self) -> Option<Vec<u8>> {
                    let mut bytes: Vec<u8> = Vec.new()
                    bytes.push(self.byte)
                    Some(bytes)
                }
            }
            test "method result matched directly" {
                let c = Cursor { byte: 42u8 }
                match c.get() {
                    Some(data) => { assert data[0usize] == 42u8 }
                    None => { assert false }
                }
            }
        """)

    def test_streams(self):
        self.assertEqual(len(self.compare(Path("std/io_stream.slime"))), 1)

    def test_http(self):
        self.assertEqual(len(self.compare(Path("std/http.slime"))), 4)


if __name__ == "__main__":
    unittest.main()
