"""Owning optional, result and enum payloads versus borrowed row payloads."""
import unittest

import buffer_lifetime


class PayloadLifetime(unittest.TestCase):
    check_balance = buffer_lifetime.BufferLifetime.check_balance

    def test_copy_payload(self):
        self.check_balance("""
            pub fn main() {
                let value = Some(41i32)
                assert value.unwrap_or(5i32) == 41i32
            }
        """)

    def test_unopened(self):
        self.check_balance("""
            pub fn main() {
                let mut x = Some(String.from("used"))
                assert x.is_some()
                x = Some(String.from("new"))
                assert !x.is_none()
                let err: Result<i32,String> = Err(String.from("error"))
                assert err.is_err()
                let _: Option<String> = Some(String.from("discard"))
            }
        """)

    def test_fallback(self):
        self.check_balance("""
            fn default_text(mut calls: i32) -> String {
                calls += 1i32
                String.from("fallback")
            }
            pub fn main() {
                let mut calls = 0i32
                let name = Some(String.from("a"))
                let a = name.unwrap_or(default_text(mut calls))
                let miss: Option<String> = None
                let b = miss.unwrap_or(default_text(mut calls))
                assert a.as_str() == "a" && b.as_str() == "fallback"
                assert calls == 2i32
                let yes: Result<String,String> = Ok(String.from("text"))
                let c = yes.unwrap_or(default_text(mut calls))
                assert c.as_str() == "text"
                let no: Result<String,String> = Err(String.from("missing"))
                let d = no.unwrap_or(default_text(mut calls))
                assert d.as_str() == "fallback"
                assert calls == 4i32
            }
        """)

    def test_matching_and_taking(self):
        self.check_balance("""
            fn select(a: bool) -> Option<String> {
                if a { Some(String.from("go")) } else { None }
            }
            pub fn main() {
                let text = match select(true) {
                    Some(value) => value,
                    None => String.from("bad"),
                }
                assert text.as_str() == "go"
                let n = match select(true) { Some(s) => s.len(), None => 0usize }
                assert n == 2usize
                if let Some(s) = select(true) { assert s.len() == 2usize }
                let Some(s) = select(true) else { assert false; return }
                assert s.len() == 2usize
            }
        """)

    def test_borrowed_get_and_owning_pop(self):
        self.check_balance("""
            pub fn main() {
                let mut names: Vec<String> = Vec.new()
                names.push(String.from("alpha"))
                names.push(String.from("beta"))
                let first = names.get(0usize)
                let count = match first { Some(s) => s.len(), None => 0usize }
                assert count == 5usize
                assert names[0usize].as_str() == "alpha"
                let taken = names.pop()
                assert taken.is_some()
                let more = names.remove(0usize)
                assert more.is_some()
                assert names.is_empty()
            }
        """)

    def test_index_and_get_borrow_the_same_map_owner(self):
        self.check_balance("""
            pub fn main() {
                let mut names: Map<i32,String> = Map.new()
                names.insert(8i32, String.from("item"))
                let name = names.get(8i32)
                assert name.unwrap().as_str() == "item"
                assert names[8i32].len() == 4usize
                let taken = names.remove(8i32)
                assert taken.is_some()
                assert names.is_empty()
            }
        """)

    def test_while_let_cleanup(self):
        self.check_balance("""
            pub fn main() {
                let mut names: Vec<String> = Vec.new()
                names.push(String.from("alpha"))
                names.push(String.from("beta"))
                names.push(String.from("gamma"))
                while let Some(name) = names.pop() {
                    if name.as_str() == "gamma" { continue }
                    if name.as_str() == "beta" { break }
                }
                assert names.len() == 1usize
                while let Some(name) = names.pop() {
                    assert name.as_str() == "alpha"
                }
                assert names.is_empty()
            }
        """)

    def test_result_and_drop(self):
        self.check_balance("""
            fn parse(ok: bool) -> Result<String,String> {
                if ok { Ok(String.from("123")) } else { Err(String.from("bad")) }
            }
            fn read(ok: bool) -> Result<usize,String> {
                let prefix = Some(String.from("prefix"))
                let s = parse(ok)?
                assert prefix.is_some()
                Ok(s.len())
            }
            pub fn main() {
                assert read(true).unwrap() == 3usize
                let error = read(false)
                assert error.is_err()
            }
        """)

    def test_enum(self):
        self.check_balance("""
            enum Entry { Text(String), Empty }
            pub fn main() {
                let mut e = Entry.Text(String.from("sample"))
                let size = match e { .Text(s) => s.len(), .Empty => 0usize }
                assert size == 6usize
                e = Entry.Empty
                let x = Entry.Text(String.from("item"))
                match x { .Text(s) => { assert s.len() == 4usize }, .Empty => { assert false } }
            }
        """)


if __name__ == "__main__":
    unittest.main()
