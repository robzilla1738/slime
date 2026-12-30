#!/usr/bin/env python3
"""Run minimized Slime probes for constructs found in crates/slime-syntax.

Each case is a small Slime file; the script records whether `slime check`
(or `slime test` where requested) accepts it and the first diagnostic code.
Usage: probe_features.py SLIME_BINARY
"""
from __future__ import annotations

import json
import pathlib
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
E09 = HERE.parent
OUT_DIR = E09 / "sentinel" / "probes"

# name -> (code, mode, expectation note)
CASES = {
    "box_recursive_derive": ("enum Tree {\n    Leaf(i32),\n    Node(Box<Tree>),\n}\n", "check"),
    "box_recursive_derive_clone": ("@derive(Clone)\nenum Tree {\n    Leaf(i32),\n    Node(Box<Tree>),\n}\n", "check"),
    "macro_rules": ('macro_rules! make {\n    () => { fn f() {} };\n}\n', "check"),
    "static_in_fn": ('fn f() -> i32 {\n    static EMPTY: i32 = 1\n    EMPTY\n}\n', "check"),
    "deref_operator": ('fn f(t: Box<i32>) -> i32 {\n    *t\n}\n', "check"),
    "as_cast": ('fn f(x: i32) -> u32 {\n    x as u32\n}\n', "check"),
    "const_fn": ('pub const fn f() -> i32 { 1 }\n', "check"),
    "impl_trait_param": ('fn f(x: impl Into<String>) {}\n', "check"),
    "display_trait_impl": ('struct X { a: i32 }\nimpl Display for X {\n    fn fmt(self) -> str { "x" }\n}\n', "check"),
    "tuple_struct": ('struct FileId(u32)\n', "check"),
    "tuple_struct_constructor": ('struct F { index: u32 }\nfn f() -> F { F(0u32) }\n', "check"),
    "format_macro_positional": ('fn f(x: i32) -> String {\n    format!("{}", x)\n}\n', "check"),
    "write_macro": ('fn f() -> String {\n    let mut s = String.new()\n    write!(s, "x")\n    s\n}\n', "check"),
    "char_is_whitespace": ('fn f(c: char) -> bool {\n    c.is_whitespace()\n}\n', "check"),
    "char_is_ascii_digit": ('fn f(c: char) -> bool {\n    c.is_ascii_digit()\n}\n', "check"),
    "u32_to_char": ('fn f(v: u32) -> char {\n    v.to_char()\n}\n', "check"),
    "u8_to_char": ('fn f(v: u8) -> char {\n    v.to_char()\n}\n', "check"),
    "u32_to_char_workaround": ('fn scalar_to_char(v: u32) -> char {\n    let mut s = String.new()\n    let _ = s.push_scalar(v)\n    s.chars()[0usize]\n}\ntest "workaround" { assert scalar_to_char(65u32) == \'A\' }\n', "test"),
    "vec_equality": ('test "vec equality" {\n    let a: Vec<i32> = Vec.new()\n    a.push(1)\n    let b: Vec<i32> = Vec.new()\n    b.push(1)\n    assert a == b\n}\n', "test"),
    "str_get_range": ('fn f(s: str) -> Option<str> {\n    s.get(0usize..1usize)\n}\n', "check"),
    "str_to_owned": ('fn f(s: str) -> String {\n    s.to_owned()\n}\n', "check"),
    "str_to_string": ('fn f(s: str) -> String {\n    s.to_string()\n}\n', "check"),
    "chars_next_iterator": ('fn f(s: str) -> Option<char> {\n    let mut cs = s.chars()\n    cs.next()\n}\n', "check"),
    "builder_mut_self_return": ('struct S { x: i32 }\nimpl S {\n    pub fn with_x(mut self, x: i32) -> S {\n        self.x = x\n        self\n    }\n}\n', "check"),
    "builder_take_self_rebuild": ('struct S { x: i32, y: i32 }\nimpl S {\n    pub fn with_x(take self, x: i32) -> S {\n        let S { x: _, y } = self\n        S { x, y }\n    }\n}\ntest "builder rebuild" {\n    let s = S { x: 0, y: 1 }.with_x(5)\n    assert s.x == 5 && s.y == 1\n}\n', "test"),
    "for_mut_elements": ('fn bump(mut items: Vec<i32>) {\n    for mut item in items {\n        item += 1\n    }\n}\ntest "bump" {\n    let mut v: Vec<i32> = Vec.new()\n    v.push(1)\n    bump(mut v)\n    assert v[0usize] == 2\n}\n', "test"),
    "byte_char_literal": ("fn f() -> u8 {\n    b'/'\n}\n", "check"),
    "literal_brace_in_string": ('test "brace" {\n    assert "a { b" == "a { b"\n}\n', "test"),
    "doubled_brace_in_string": ('test "brace" {\n    let s = "a {{ b"\n    assert s.len() == 5\n}\n', "test"),
    "impl_associated_const": ('@copy\nstruct S { x: u32 }\nimpl S {\n    pub const DUMMY: S = S { x: 0u32 }\n}\n', "check"),
    "static_const_outside_fn": ('@copy\nstruct S { x: u32 }\npub const SPAN_DUMMY: S = S { x: 0u32 }\ntest "const" { assert SPAN_DUMMY.x == 0u32 }\n', "test"),
    "option_reuse_after_pattern": ('fn f(o: Option<String>) -> usize {\n    let mut n = 0usize\n    if let Some(s) = o { n = s.len() }\n    if let Some(s2) = o { n += s2.len() }\n    n\n}\n', "check"),
    "rust_string_literal_interpolation": ('test "interp" {\n    let x = 3\n    assert "{x}" == "3"\n}\n', "test"),
    "temporary_chars_next": ('fn f(s: str) -> Option<char> {\n    s.chars().next()\n}\n', "check"),
    "bound_chars_next": ('fn f(s: str) -> Option<char> {\n    let mut cs = s.chars()\n    cs.next()\n}\n', "check"),
    "view_return_without_from": ('fn f(s: String) -> str {\n    s.as_str()\n}\n', "check"),
    "view_return_with_from": ('fn f(s: String) -> str from s {\n    s.as_str()\n}\n', "check"),
    "string_slice_return": ('fn f(s: str) -> str {\n    s[0usize..1usize]\n}\n', "check"),
    "integer_i64_from": ('fn f(x: u32) -> i64 {\n    i64.from(x)\n}\n', "check"),
    "u8_ascii_digit_method": ('fn f(b: u8) -> bool {\n    b.is_ascii_digit()\n}\n', "check"),
    "box_field_access": ('struct S { x: i32 }\ntest "box" {\n    let b = Box.new(S { x: 3 })\n    assert b.x == 3\n}\n', "test"),
    "box_coerce_to_value": ('struct S { x: i32 }\nfn read(s: S) -> i32 { s.x }\ntest "box coerce" {\n    let b = Box.new(S { x: 3 })\n    assert read(b) == 3\n}\n', "test"),
    "once_lock_unavailable": ('fn f() {\n    let _x = OnceLock.new()\n}\n', "check"),
    "matches_or_pattern": ('enum E { A, B }\ntest "or pattern" {\n    let e = E.A\n    let v = match e { E.A | E.B => 1i32 }\n    assert v == 1\n}\n', "test"),
}


def main() -> int:
    slime = sys.argv[1]
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    results = {}
    for name, (code, mode) in CASES.items():
        path = OUT_DIR / f"{name}.slime"
        path.write_text(code)
        cmd = [slime, mode, str(path)]
        if mode == "test":
            cmd += ["--no-record"]
        proc = subprocess.run(cmd, capture_output=True, text=True, timeout=120)
        status = "pass" if proc.returncode == 0 else "fail"
        first_code = None
        if "--json" not in cmd and status == "fail":
            for line in (proc.stdout + proc.stderr).splitlines():
                if "error[" in line:
                    first_code = line.split("error[", 1)[1].split("]", 1)[0]
                    break
        results[name] = {
            "mode": mode,
            "status": status,
            "exit": proc.returncode,
            "first_code": first_code,
        }
    print(json.dumps(results, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
