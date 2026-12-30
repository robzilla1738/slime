#!/usr/bin/env python3
"""Write 43 reconstructed accepted-today unsafe Slime programs and valid twins.

These are reconstructed cases for E05, not the missing historical Linux
1,167-case ownership corpus (R02 records that no original case is present).
Each unsafe program is accepted by the current Slime checker on the experiment
base branch and exercises a documented acceptance hole; each valid twin keeps
the same storage or transfer but reads the view before the owner mutation and
must be accepted by both the Slime checker and the Core Slime model.
"""

from __future__ import annotations

import json
import pathlib

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent
REPO = ROOT.parents[2]
UNSAFE = ROOT / "programs" / "unsafe"
VALID = ROOT / "programs" / "valid"

STRING = 'String.from("alpha beta alpha beta alpha beta")'
CASES: list[dict] = []


def add(family: str, mechanism: str, description: str, unsafe: str, valid: str) -> None:
    n = len(CASES) + 1
    CASES.append(
        {
            "id": f"u{n:02d}",
            "family": family,
            "mechanism": mechanism,
            "description": description,
            "unsafe": f"experiments/v010/e05/programs/unsafe/u{n:02d}.slime",
            "valid": f"experiments/v010/e05/programs/valid/v{n:02d}.slime",
            "unsafe_source": unsafe.strip() + "\n",
            "valid_source": valid.strip() + "\n",
        }
    )


# ---------------------------------------------------------------------------
# Vec.insert stores a view (18)
# ---------------------------------------------------------------------------

add(
    "vec_insert",
    "vec_insert",
    "Supplied insert program: Vec.insert stores a str view; clear+push_str leaves x stale",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let x = v[0]
    s.clear()
    s.push_str("omega omega omega omega omega omega omega")
    println(x)
}}
""",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let x = v[0]
    println(x)
    s.clear()
    s.push_str("omega omega omega omega omega omega omega")
    println(s.len())
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "Vec.insert stores a view read through the row after clear",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    s.clear()
    println(v[0])
}}
""",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    println(v[0])
    s.clear()
    println(s.len())
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "Vec.insert stores a view then the owner is grown",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    s.push_str(" more text")
    println(v[0])
}}
""",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    println(v[0])
    s.push_str(" more text")
    println(s.len())
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "Vec.insert stores a view then a loop-break move clears the owner",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let mut w = loop {{ break s }}
    w.clear()
    println(v[0])
}}
""",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    println(v[0])
    let mut w = loop {{ break s }}
    w.clear()
    println(w)
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "Vec.insert stores a view then the owner is overwritten into another variable",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    let mut other = String.from("other")
    other = s
    other.clear()
    println(v[0])
}}
""",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    println(v[0])
    let mut other = String.from("other")
    other = s
    other.clear()
    println(other)
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "Vec.insert stores a view inside a for loop then the owner is cleared",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    for i in 0..2 {{ v.insert(0usize, s.as_str()) }}
    s.clear()
    println(v[0])
}}
""",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    for i in 0..2 {{ v.insert(0usize, s.as_str()) }}
    println(v[0])
    s.clear()
    println(s.len())
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "A helper stores a str parameter into a Vec through a mut receiver",
    f"""
fn put(mut v: Vec<str>, s: str) {{
    v.insert(0usize, s)
}}
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    let x = s.as_str()
    put(mut v, x)
    s.clear()
    println(v[0])
}}
""",
    f"""
fn put(mut v: Vec<str>, s: str) {{
    v.insert(0usize, s)
}}
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    let x = s.as_str()
    put(mut v, x)
    println(v[0])
    s.clear()
    println(s.len())
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "A helper receives a fresh as_str view and stores it via Vec.insert",
    f"""
fn put(mut v: Vec<str>, s: str) {{
    v.insert(0usize, s)
}}
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    put(mut v, s.as_str())
    s.clear()
    println(v[0])
}}
""",
    f"""
fn put(mut v: Vec<str>, s: str) {{
    v.insert(0usize, s)
}}
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    put(mut v, s.as_str())
    println(v[0])
    s.clear()
    println(s.len())
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "Vec.insert stores a named view variable and a copy read from the row",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    let x = s.as_str()
    v.insert(0usize, x)
    let y = v[0]
    s.clear()
    println(y)
}}
""",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    let x = s.as_str()
    v.insert(0usize, x)
    let y = v[0]
    println(y)
    s.clear()
    println(s.len())
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "Vec.insert stores views of two owners; clearing the first leaves it stale",
    f"""
fn main() {{
    let mut a = String.from({STRING})
    let mut b = String.from("second owner text")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, a.as_str())
    v.insert(1usize, b.as_str())
    a.clear()
    println(v[0])
}}
""",
    f"""
fn main() {{
    let mut a = String.from({STRING})
    let mut b = String.from("second owner text")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, a.as_str())
    v.insert(1usize, b.as_str())
    println(v[0])
    a.clear()
    println(a.len())
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "Vec.insert stores views of two owners; clearing the second leaves it stale",
    f"""
fn main() {{
    let mut a = String.from({STRING})
    let mut b = String.from("second owner text")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, a.as_str())
    v.insert(1usize, b.as_str())
    b.clear()
    println(v[1])
}}
""",
    f"""
fn main() {{
    let mut a = String.from({STRING})
    let mut b = String.from("second owner text")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, a.as_str())
    v.insert(1usize, b.as_str())
    println(v[1])
    b.clear()
    println(b.len())
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "A helper stores two str parameters into a Vec",
    f"""
fn put2(mut v: Vec<str>, a: str, b: str) {{
    v.insert(0usize, a)
    v.insert(1usize, b)
}}
fn main() {{
    let mut a = String.from({STRING})
    let mut b = String.from("second owner text")
    let mut v: Vec<str> = Vec.new()
    put2(mut v, a.as_str(), b.as_str())
    a.clear()
    println(v[0])
}}
""",
    f"""
fn put2(mut v: Vec<str>, a: str, b: str) {{
    v.insert(0usize, a)
    v.insert(1usize, b)
}}
fn main() {{
    let mut a = String.from({STRING})
    let mut b = String.from("second owner text")
    let mut v: Vec<str> = Vec.new()
    put2(mut v, a.as_str(), b.as_str())
    println(v[0])
    a.clear()
    println(a.len())
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "Vec.insert stores the same owner's view twice then the owner is cleared",
    f"""
fn main() {{
    let mut s = String.from({STRING})
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    v.insert(1usize, s.as_str())
    s.clear()
    println(v[0])
}}
""",
    f"""
fn main() {{
    let mut s = String.from({STRING})
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, s.as_str())
    v.insert(1usize, s.as_str())
    println(v[0])
    s.clear()
    println(s.len())
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "Vec.insert stores a split view then the owner grows",
    f"""
fn main() {{
    let mut o = String.from({STRING})
    let parts = o.split("zz")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, parts[0])
    o.push_str(" more")
    println(v[0])
}}
""",
    f"""
fn main() {{
    let mut o = String.from({STRING})
    let parts = o.split("zz")
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, parts[0])
    println(v[0])
    o.push_str(" more")
    println(o.len())
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "Vec.insert stores a lines() view then a copied view is read after clear",
    f"""
fn main() {{
    let mut o = String.from("alpha beta alpha beta")
    let ls = o.lines()
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, ls[0])
    let x = v[0]
    o.clear()
    println(x)
}}
""",
    f"""
fn main() {{
    let mut o = String.from("alpha beta alpha beta")
    let ls = o.lines()
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, ls[0])
    let x = v[0]
    println(x)
    o.clear()
    println(o.len())
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "A helper inserts then the owner is moved by loop break and cleared",
    f"""
fn put(mut v: Vec<str>, s: str) {{
    v.insert(0usize, s)
}}
fn main() {{
    let mut s = String.from({STRING})
    let mut v: Vec<str> = Vec.new()
    put(mut v, s.as_str())
    let mut w = loop {{ break s }}
    w.clear()
    println(v[0])
}}
""",
    f"""
fn put(mut v: Vec<str>, s: str) {{
    v.insert(0usize, s)
}}
fn main() {{
    let mut s = String.from({STRING})
    let mut v: Vec<str> = Vec.new()
    put(mut v, s.as_str())
    println(v[0])
    let mut w = loop {{ break s }}
    w.clear()
    println(w)
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "A split view is copied into another Vec through insert then the source is cleared",
    f"""
fn main() {{
    let mut o = {STRING}
    let parts = o.split("zz")
    let mut pv: Vec<str> = Vec.new()
    pv.insert(0usize, parts[0])
    o.clear()
    println(pv[0])
}}
""",
    f"""
fn main() {{
    let mut o = {STRING}
    let parts = o.split("zz")
    let mut pv: Vec<str> = Vec.new()
    pv.insert(0usize, parts[0])
    println(pv[0])
    o.clear()
    println(o.len())
}}
""",
)

add(
    "vec_insert",
    "vec_insert",
    "A lines() view is copied into another Vec through insert then the source is cleared",
    f"""
fn main() {{
    let mut o = String.from("alpha beta alpha beta")
    let ls = o.lines()
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, ls[0])
    o.clear()
    println(v[0])
}}
""",
    f"""
fn main() {{
    let mut o = String.from("alpha beta alpha beta")
    let ls = o.lines()
    let mut v: Vec<str> = Vec.new()
    v.insert(0usize, ls[0])
    println(v[0])
    o.clear()
    println(o.len())
}}
""",
)

# ---------------------------------------------------------------------------
# Vec index assignment stores a view (15)
# ---------------------------------------------------------------------------

add(
    "vec_index_assign",
    "vec_index_assign",
    "Vec index assignment stores a view, copied out before the owner is cleared",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots[0] = s.as_str()
    let x = slots[0]
    s.clear()
    println(x)
}}
""",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots[0] = s.as_str()
    let x = slots[0]
    println(x)
    s.clear()
    println(s.len())
}}
""",
)

add(
    "vec_index_assign",
    "vec_index_assign",
    "Vec index assignment stores a view read directly after clear",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots[0] = s.as_str()
    s.clear()
    println(slots[0])
}}
""",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots[0] = s.as_str()
    println(slots[0])
    s.clear()
    println(s.len())
}}
""",
)

add(
    "vec_index_assign",
    "vec_index_assign",
    "Vec index assignment stores a view then the owner grows",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots[0] = s.as_str()
    s.push_str(" grown")
    println(slots[0])
}}
""",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots[0] = s.as_str()
    println(slots[0])
    s.push_str(" grown")
    println(s.len())
}}
""",
)

add(
    "vec_index_assign",
    "vec_index_assign",
    "Vec index assignment stores a view then a loop-break move clears the owner",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots[0] = s.as_str()
    let mut w = loop {{ break s }}
    w.clear()
    println(slots[0])
}}
""",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots[0] = s.as_str()
    println(slots[0])
    let mut w = loop {{ break s }}
    w.clear()
    println(w)
}}
""",
)

add(
    "vec_index_assign",
    "vec_index_assign",
    "Vec index assignment stores a view then the owner is moved into another binding",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots[0] = s.as_str()
    let mut other = String.from("other")
    other = s
    other.clear()
    println(slots[0])
}}
""",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots[0] = s.as_str()
    println(slots[0])
    let mut other = String.from("other")
    other = s
    other.clear()
    println(other)
}}
""",
)

add(
    "vec_index_assign",
    "vec_index_assign",
    "Vec index assignment runs in a loop before the owner is cleared",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    for i in 0..2 {{ slots[0] = s.as_str() }}
    s.clear()
    println(slots[0])
}}
""",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    for i in 0..2 {{ slots[0] = s.as_str() }}
    println(slots[0])
    s.clear()
    println(s.len())
}}
""",
)

add(
    "vec_index_assign",
    "vec_index_assign",
    "A helper writes a str parameter through Vec index assignment",
    f"""
fn set_one(mut v: Vec<str>, s: str) {{
    v[0] = s
}}
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    v.push("static")
    let x = s.as_str()
    set_one(mut v, x)
    s.clear()
    println(v[0])
}}
""",
    f"""
fn set_one(mut v: Vec<str>, s: str) {{
    v[0] = s
}}
fn main() {{
    let mut s = {STRING}
    let mut v: Vec<str> = Vec.new()
    v.push("static")
    let x = s.as_str()
    set_one(mut v, x)
    println(v[0])
    s.clear()
    println(s.len())
}}
""",
)

add(
    "vec_index_assign",
    "vec_index_assign",
    "Vec index assignment stores a named view variable",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    let x = s.as_str()
    slots[0] = x
    s.clear()
    println(slots[0])
}}
""",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    let x = s.as_str()
    slots[0] = x
    println(slots[0])
    s.clear()
    println(s.len())
}}
""",
)

add(
    "vec_index_assign",
    "vec_index_assign",
    "A helper receives a fresh as_str view and writes it through Vec index assignment",
    f"""
fn set_one(mut v: Vec<str>, s: str) {{
    v[0] = s
}}
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    set_one(mut slots, s.as_str())
    s.clear()
    println(slots[0])
}}
""",
    f"""
fn set_one(mut v: Vec<str>, s: str) {{
    v[0] = s
}}
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    set_one(mut slots, s.as_str())
    println(slots[0])
    s.clear()
    println(s.len())
}}
""",
)

add(
    "vec_index_assign",
    "vec_index_assign",
    "Vec index assignment at slot one then the owner is cleared",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots.push("static")
    slots[1] = s.as_str()
    s.clear()
    println(slots[1])
}}
""",
    f"""
fn main() {{
    let mut s = {STRING}
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots.push("static")
    slots[1] = s.as_str()
    println(slots[1])
    s.clear()
    println(s.len())
}}
""",
)

add(
    "vec_index_assign",
    "vec_index_assign",
    "Vec index assignment stores two owners' views; clearing the second leaves it stale",
    f"""
fn main() {{
    let mut a = String.from({STRING})
    let mut b = String.from("second owner text")
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots.push("static")
    slots[0] = a.as_str()
    slots[1] = b.as_str()
    b.clear()
    println(slots[1])
}}
""",
    f"""
fn main() {{
    let mut a = String.from({STRING})
    let mut b = String.from("second owner text")
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots.push("static")
    slots[0] = a.as_str()
    slots[1] = b.as_str()
    println(slots[1])
    b.clear()
    println(b.len())
}}
""",
)

add(
    "vec_index_assign",
    "vec_index_assign",
    "A loop assigns a local view into a Vec slot then the owner is cleared",
    f"""
fn main() {{
    let mut s = String.from({STRING})
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    for i in 0..2 {{ let x = s.as_str(); slots[0] = x }}
    s.clear()
    println(slots[0])
}}
""",
    f"""
fn main() {{
    let mut s = String.from({STRING})
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    for i in 0..2 {{ let x = s.as_str(); slots[0] = x }}
    println(slots[0])
    s.clear()
    println(s.len())
}}
""",
)

add(
    "vec_index_assign",
    "vec_index_assign",
    "A view copied from a slot is copied again before the owner is cleared",
    f"""
fn main() {{
    let mut s = String.from({STRING})
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots[0] = s.as_str()
    let x = slots[0]
    let y = x
    s.clear()
    println(y)
}}
""",
    f"""
fn main() {{
    let mut s = String.from({STRING})
    let mut slots: Vec<str> = Vec.new()
    slots.push("static")
    slots[0] = s.as_str()
    let x = slots[0]
    let y = x
    println(y)
    s.clear()
    println(s.len())
}}
""",
)

add(
    "vec_index_assign",
    "vec_index_assign",
    "A split view is copied into another Vec through index assignment then the source is cleared",
    f"""
fn main() {{
    let mut o = {STRING}
    let parts = o.split("zz")
    let mut pv: Vec<str> = Vec.new()
    pv.push("static")
    pv[0] = parts[0]
    o.clear()
    println(pv[0])
}}
""",
    f"""
fn main() {{
    let mut o = {STRING}
    let parts = o.split("zz")
    let mut pv: Vec<str> = Vec.new()
    pv.push("static")
    pv[0] = parts[0]
    println(pv[0])
    o.clear()
    println(o.len())
}}
""",
)

add(
    "vec_index_assign",
    "vec_index_assign",
    "A lines() view is copied into another Vec through index assignment then the source is cleared",
    f"""
fn main() {{
    let mut o = String.from("alpha beta alpha beta")
    let ls = o.lines()
    let mut v: Vec<str> = Vec.new()
    v.push("static")
    v[0] = ls[0]
    o.clear()
    println(v[0])
}}
""",
    f"""
fn main() {{
    let mut o = String.from("alpha beta alpha beta")
    let ls = o.lines()
    let mut v: Vec<str> = Vec.new()
    v.push("static")
    v[0] = ls[0]
    println(v[0])
    o.clear()
    println(o.len())
}}
""",
)

# ---------------------------------------------------------------------------
# Map.entry or_insert moves the owner while a stored view is live (8)
# ---------------------------------------------------------------------------

add(
    "map_entry",
    "map_entry_or_insert",
    "Supplied entry program: Map.entry or_insert moves o while parts is live, then m.clear",
    """
pub fn main() {
    let o: String = "alpha alpha alpha alpha alpha"
    let parts = o.split("zz")
    let mut m: Map<i32, String> = Map.new()
    { let e = m.entry(1).or_insert(o) }
    m.clear()
    let mut z: Vec<String> = Vec.new()
    for i in 0..20 { z.push("omega omega omega omega {i}") }
    println(parts[0])
}
""",
    """
pub fn main() {
    let o: String = "alpha alpha alpha alpha alpha"
    let parts = o.split("zz")
    let mut m: Map<i32, String> = Map.new()
    println(parts[0])
    { let e = m.entry(1).or_insert(o) }
    m.clear()
    let mut z: Vec<String> = Vec.new()
    for i in 0..20 { z.push("omega omega omega omega {i}") }
    println(z.len())
}
""",
)

add(
    "map_entry",
    "map_entry_or_insert",
    "Map.entry or_insert moves the owner while a lines() view is live",
    """
fn main() {
    let o = String.from("alpha alpha alpha alpha alpha")
    let ls = o.lines()
    let mut m: Map<i32, String> = Map.new()
    { let e = m.entry(1).or_insert(o) }
    m.clear()
    println(ls[0])
}
""",
    """
fn main() {
    let o = String.from("alpha alpha alpha alpha alpha")
    let ls = o.lines()
    let mut m: Map<i32, String> = Map.new()
    println(ls[0])
    { let e = m.entry(1).or_insert(o) }
    m.clear()
    println(m.len())
}
""",
)

add(
    "map_entry",
    "map_entry_or_insert",
    "Map.entry insert followed by Map.remove drops the owner while a split view is live",
    """
fn main() {
    let o = String.from("alpha alpha alpha alpha alpha")
    let parts = o.split("zz")
    let mut m: Map<i32, String> = Map.new()
    { let e = m.entry(1).or_insert(o) }
    let _ = m.remove(1)
    println(parts[0])
}
""",
    """
fn main() {
    let o = String.from("alpha alpha alpha alpha alpha")
    let parts = o.split("zz")
    let mut m: Map<i32, String> = Map.new()
    println(parts[0])
    { let e = m.entry(1).or_insert(o) }
    let _ = m.remove(1)
    println(m.len())
}
""",
)

add(
    "map_entry",
    "map_entry_or_insert",
    "Map.entry or_insert on a direct binding then m.clear leaves split view stale",
    """
fn main() {
    let o = String.from("alpha alpha alpha alpha alpha")
    let parts = o.split("zz")
    let mut m: Map<i32, String> = Map.new()
    let e = m.entry(2).or_insert(o)
    m.clear()
    println(parts[0])
}
""",
    """
fn main() {
    let o = String.from("alpha alpha alpha alpha alpha")
    let parts = o.split("zz")
    let mut m: Map<i32, String> = Map.new()
    println(parts[0])
    let e = m.entry(2).or_insert(o)
    m.clear()
    println(m.len())
}
""",
)

add(
    "map_entry",
    "map_entry_or_insert",
    "Map.entry insert in a block, then bare Map.remove call, then stale split read",
    """
fn main() {
    let o = String.from("alpha alpha alpha alpha alpha")
    let parts = o.split("zz")
    let mut m: Map<i32, String> = Map.new()
    { let e = m.entry(1).or_insert(o) }
    m.remove(1)
    println(parts[0])
}
""",
    """
fn main() {
    let o = String.from("alpha alpha alpha alpha alpha")
    let parts = o.split("zz")
    let mut m: Map<i32, String> = Map.new()
    println(parts[0])
    { let e = m.entry(1).or_insert(o) }
    m.remove(1)
    println(m.len())
}
""",
)

add(
    "map_entry",
    "map_entry_or_insert",
    "A split view is stored in another Vec before entry move and m.clear",
    """
fn main() {
    let o = String.from("alpha alpha alpha alpha alpha")
    let parts = o.split("zz")
    let mut pv: Vec<str> = Vec.new()
    pv.insert(0usize, parts[0])
    let mut m: Map<i32, String> = Map.new()
    { let e = m.entry(1).or_insert(o) }
    m.clear()
    println(pv[0])
}
""",
    """
fn main() {
    let o = String.from("alpha alpha alpha alpha alpha")
    let parts = o.split("zz")
    let mut pv: Vec<str> = Vec.new()
    pv.insert(0usize, parts[0])
    let mut m: Map<i32, String> = Map.new()
    println(pv[0])
    { let e = m.entry(1).or_insert(o) }
    m.clear()
    println(m.len())
}
""",
)

add(
    "map_entry",
    "map_entry_or_insert",
    "A lines() view is stored in another Vec before entry move and m.clear",
    """
fn main() {
    let o = String.from("alpha alpha alpha alpha alpha")
    let ls = o.lines()
    let mut pv: Vec<str> = Vec.new()
    pv.insert(0usize, ls[0])
    let mut m: Map<i32, String> = Map.new()
    { let e = m.entry(1).or_insert(o) }
    m.clear()
    println(pv[0])
}
""",
    """
fn main() {
    let o = String.from("alpha alpha alpha alpha alpha")
    let ls = o.lines()
    let mut pv: Vec<str> = Vec.new()
    pv.insert(0usize, ls[0])
    let mut m: Map<i32, String> = Map.new()
    println(pv[0])
    { let e = m.entry(1).or_insert(o) }
    m.clear()
    println(m.len())
}
""",
)

add(
    "map_entry",
    "map_entry_or_insert",
    "A split view is stored in another Vec by index assignment before entry move and m.clear",
    """
fn main() {
    let o = String.from("alpha alpha alpha alpha alpha")
    let parts = o.split("zz")
    let mut pv: Vec<str> = Vec.new()
    pv.push("static")
    pv[0] = parts[0]
    let mut m: Map<i32, String> = Map.new()
    { let e = m.entry(1).or_insert(o) }
    m.clear()
    println(pv[0])
}
""",
    """
fn main() {
    let o = String.from("alpha alpha alpha alpha alpha")
    let parts = o.split("zz")
    let mut pv: Vec<str> = Vec.new()
    pv.push("static")
    pv[0] = parts[0]
    let mut m: Map<i32, String> = Map.new()
    println(pv[0])
    { let e = m.entry(1).or_insert(o) }
    m.clear()
    println(m.len())
}
""",
)

# ---------------------------------------------------------------------------
# Loop-break moves with a stored view (2)
# ---------------------------------------------------------------------------

add(
    "loop_break",
    "loop_break_move",
    "Supplied loop program: loop-break moves o while parts is live, then w.clear",
    """
pub fn main() {
    let mut o: String = "alpha alpha alpha alpha alpha"
    let parts = o.split("zz")
    let mut w = loop { break o }
    w.clear()
    w.push_str("omega omega omega omega omega")
    println(parts[0])
}
""",
    """
pub fn main() {
    let mut o: String = "alpha alpha alpha alpha alpha"
    let parts = o.split("zz")
    println(parts[0])
    let mut w = loop { break o }
    w.clear()
    w.push_str("omega omega omega omega omega")
    println(w)
}
""",
)

add(
    "loop_break",
    "loop_break_move",
    "loop-break moves o while a lines() view is live, then w.clear",
    """
pub fn main() {
    let mut o: String = "alpha alpha alpha alpha alpha"
    let ls = o.lines()
    let mut w = loop { break o }
    w.clear()
    println(ls[0])
}
""",
    """
pub fn main() {
    let mut o: String = "alpha alpha alpha alpha alpha"
    let ls = o.lines()
    println(ls[0])
    let mut w = loop { break o }
    w.clear()
    println(w)
}
""",
)


def main() -> None:
    assert len(CASES) == 43, len(CASES)
    UNSAFE.mkdir(parents=True, exist_ok=True)
    VALID.mkdir(parents=True, exist_ok=True)
    for d in (UNSAFE, VALID):
        for old in d.glob("*.slime"):
            old.unlink()
    manifest = []
    for c in CASES:
        (REPO / c["unsafe"]).write_text(c["unsafe_source"])
        (REPO / c["valid"]).write_text(c["valid_source"])
        manifest.append(
            {
                "id": c["id"],
                "family": c["family"],
                "mechanism": c["mechanism"],
                "description": c["description"],
                "unsafe": c["unsafe"],
                "valid": c["valid"],
            }
        )
    (ROOT / "programs" / "manifest.json").write_text(
        json.dumps(
            {
                "schema": "slime-e05-reconstructed-ownership-pairs/1",
                "note": "Reconstructed cases for E05; not the missing historical 1,167-case Linux corpus.",
                "path_base": "repository root",
                "count": len(manifest),
                "cases": manifest,
            },
            indent=2,
        )
        + "\n"
    )
    print(f"wrote {len(manifest)} unsafe and {len(manifest)} valid programs")
    mechanisms: dict[str, int] = {}
    for c in manifest:
        mechanisms[c["mechanism"]] = mechanisms.get(c["mechanism"], 0) + 1
    print("mechanisms:", mechanisms)


if __name__ == "__main__":
    main()
