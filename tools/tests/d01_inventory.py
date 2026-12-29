"""Compile independent Slime workloads and check four-size collection growth."""

import argparse
from dataclasses import dataclass
import hashlib
import json
import math
import re
import tomllib
from pathlib import Path
import statistics
import subprocess


ROOT = Path(__file__).resolve().parents[2]
SIZES = (1024, 2048, 4096, 8192)


@dataclass(frozen=True)
class Case:
    name: str
    setup: str
    op: str
    verify: str
    curve: str = "linear"
    repeats: int = 16
    sizes: tuple = SIZES

    def source(self, index):
        return f"""
fn test_{index}(n: usize) uses {{Clock, Console}} {{
    let mut elapsed_ns = 0u64
    let mut sink = 17u64
    for round in 0usize..{self.repeats}usize {{
        {self.setup}
        let start = Clock.now_ns()
        {self.op}
        elapsed_ns += Clock.now_ns() - start
        {self.verify}
    }}
    println(elapsed_ns)
    println(sink)
}}
"""


VECTOR = """
let mut v: Vec<u32> = Vec.with_capacity(n)
for i in 0usize..n { v.push(i.to_u32()) }
"""

DRAIN = Case("Vec.drain", VECTOR, "let removed = v.drain(n / 4usize..n * 3usize / 4usize)", """
assert v.len() == n / 2usize && removed.len() == n / 2usize
for i in 0usize..n / 2usize {
    let expected = if i < n / 4usize { i } else { i + n / 2usize }
    assert v[i] == expected.to_u32() && removed[i] == (i + n / 4usize).to_u32()
}
sink += removed[0usize].to_u64()
""", repeats=1, sizes=(5000, 10000, 20000, 40000))


def drain_variants():
    for name, selected, retained, removed in [
        ("stepped", "(1usize..n + 100usize).step_by(2usize)", "2usize * i", "2usize * i + 1usize"),
        ("reversed", "(n / 2usize..n + 100usize).rev()", "i", "n - 1usize - i"),
        ("descending step", "(0usize..n + 100usize).rev().step_by(2usize)",
         "2usize * i", "n - 1usize - 2usize * i"),
    ]:
        check = f"""
assert v.len() == n / 2usize && removed.len() == n / 2usize
for i in 0usize..n / 2usize {{
    assert v[i] == ({retained}).to_u32() && removed[i] == ({removed}).to_u32()
}}
sink += removed[0usize].to_u64()
"""
        yield Case(f"Vec.drain ({name})", VECTOR, f"let removed = v.drain({selected})",
                   check, repeats=3, sizes=DRAIN.sizes)


def read(name, setup, expression, curve="constant"):
    # A fixed batch of queries covers every index at each size. Including
    # the iteration number keeps a zero answer from erasing the loop.
    body = f'''
    for i in 0usize..32768usize {{
        let idx = i % n
        let value = {expression}
        sink = sink.wrapping_mul(65537u64) ^ value.to_u64().wrapping_add(i.to_u64())
    }}
    '''
    return Case(name, setup, body, "", curve=curve, repeats=1)


def sequence(owner, setup):
    def case(method, operation, check, curve="linear", repeats=128):
        return Case(f"{owner}.{method}", setup, operation, check, curve, repeats)

    yield read(f"{owner}.len", setup, "v.len()")
    yield read(f"{owner}.is_empty", setup, "if v.is_empty() { 1usize } else { 0usize }")
    yield read(f"{owner}.get", setup, "v.get(idx).unwrap()")
    for method in ("as_slice", "as_mut_slice"):
        yield read(f"{owner}.{method}", setup, f"v.{method}()[idx]")
    yield read(f"{owner}.split_at", setup,
               "match v.split_at(idx) { Some((a,b)) => a.len() + b.len(), None => 0usize }")
    yield read(f"{owner}.split_at_mut", setup,
               "match v.split_at_mut(idx) { Some((mut a,mut b)) => a.len() + b.len(), None => 0usize }")
    yield case("swap", "for i in 0usize..n { v.swap(i, n - i - 1usize) }", "assert v[0usize] == 0u32")
    yield case("iter", "let sum = v.iter().sum()", "assert sum == (n * (n - 1usize) / 2usize).to_u32()")
    yield case("sort_by", "v.sort_by(|a,b| a > b)", "assert v[0usize] == n.to_u32() - 1u32", "nlogn", 3)
    if owner != "Vec":
        yield case("fill", "v.fill(37u32)", "assert v[n - 1usize] == 37u32", repeats=512)
        yield Case(f"{owner}.copy_from", setup + '''
            let mut other: Vec<u32> = Vec.with_capacity(n)
            for i in 0usize..n { other.push(i.to_u32() + round.to_u32() + 42u32) }
        ''', "v.copy_from(other.as_slice())",
                   "for i in 0usize..n { assert v[i] == i.to_u32() + round.to_u32() + 42u32 }",
                   repeats=512)


def vectors():
    yield from sequence("Vec", VECTOR)
    yield from sequence("Slice", VECTOR.replace("v:", "buffer:").replace("v.push", "buffer.push") +
                        "let mut v = buffer.as_mut_slice()\n")
    yield from sequence("Array", "let mut v = [0u32; SIZE]\nfor i in 0usize..n { v[i] = i.to_u32() }\n")
    yield DRAIN
    for method, arg in (("first", ""), ("last", ""), ("get_mut", "idx"), ("first_mut", ""), ("last_mut", "")):
        yield read(f"Vec.{method}", VECTOR, f"if v.{method}({arg}).is_some() {{ 1usize }} else {{ 0usize }}")
    for method in ("new", "with_capacity"):
        init = "Vec.new()" if method == "new" else "Vec.with_capacity(n)"
        yield Case("Vec." + method, "", f"let x: Vec<u32> = {init}", "assert x.is_empty()",
                   "constant" if method == "new" else "linear", 512)
    yield Case("Vec.push", "let mut v: Vec<u32> = Vec.new()",
               "for i in 0usize..n { v.push(i.to_u32()) }", "assert v.len() == n")
    for method in ("pop", "swap_remove"):
        action = "pop()" if method == "pop" else "swap_remove(0usize)"
        yield Case("Vec." + method, VECTOR, f"for i in 0usize..n {{ sink += v.{action}.unwrap().to_u64() }}",
                   "assert v.is_empty()")
    for method, action in {
        "next": "assert v.next() == Some(0u32)",
        "remove": "assert v.remove(0usize) == Some(0u32)",
        "clear": "v.clear()",
        "insert": "v.insert(1usize, 42u32)",
        "reserve": "v.reserve(n)",
        "reverse": "v.reverse()",
        "truncate": "v.truncate(1usize)",
        "dedup": "v.dedup()",
        "retain_mut": "v.retain_mut(|mut x| x % 2u32 == 0u32)",
    }.items():
        yield Case("Vec." + method, VECTOR, action, "sink += v.len().to_u64()", repeats=128)
    for method, expr in {
        "min": "v.min().unwrap()", "max": "v.max().unwrap()",
        "find": "v.find(|x| x == n.to_u32() - 1u32).unwrap()",
        "clone": "v.clone().len()", "chunks": "v.chunks(8usize).len()",
        "windows": "v.windows(4usize).len()",
    }.items():
        yield Case("Vec." + method, VECTOR, f"sink += {expr}.to_u64()", "", repeats=512 if method in ("min", "max", "find") else 8)
    yield Case("Vec.extend", VECTOR + "let other = v.clone()", "v.extend(other)", "assert v.len() == n * 2usize")
    yield Case("Vec.join", '''
        let mut strs: Vec<String> = Vec.new()
        for i in 0usize..n { strs.push(String.from("x")) }
    ''', 'let joined = strs.join(",")', "assert joined.len() == 2usize*n-1usize", repeats=4)


def iterations():
    # A lazy adaptor alone performs no traversal. Consume the result and
    # compare it with the closed-form answer for inputs 0, ..., n - 1.
    setup = VECTOR + """
        let sum = (n * (n - 1usize) / 2usize).to_u32()
        let half = n / 2usize
        let prefix = (half * (half - 1usize) / 2usize).to_u32()
    """
    for method, expression, expected in [
        ("filter", "filter(|x| x < half.to_u32()).sum()", "prefix"),
        ("map", "map(|x| x + 1u32).sum()", "sum + n.to_u32()"),
        ("fold", "fold(10u32, |acc,x| acc + x)", "sum + 10u32"),
        ("sum", "sum()", "sum"),
        ("count", "filter(|x| x < half.to_u32()).count()", "half"),
        ("any", "any(|x| x == n.to_u32() - 1u32)", "true"),
        ("all", "all(|x| x < n.to_u32())", "true"),
        ("skip", "skip(half).sum()", "sum - prefix"),
        ("take", "take(half).sum()", "prefix"),
        ("chain", "chain(v.iter()).sum()", "sum + sum"),
        ("flat_map", "flat_map(|x| [x, x * 2u32]).sum()", "sum * 3u32"),
        ("find", "find(|x| x == n.to_u32() - 1u32).unwrap()", "n.to_u32() - 1u32"),
    ]:
        yield Case("Iter." + method, setup, f"let answer = v.iter().{expression}",
                   f"assert answer == {expected}", repeats=128)
    for method, values, add in [
        ("enumerate", "v.iter().enumerate()", "a.to_u32() + b"),
        ("zip", "v.iter().zip(v.iter())", "a + b"),
    ]:
        operation = f"let mut total = 0u32\nfor (a,b) in {values} {{ total += {add} }}"
        yield Case("Iter." + method, setup, operation, "assert total == sum + sum", repeats=64)
    for method, chain, first in [
        ("rev", "rev().collect()", "n.to_u32() - 1u32"),
        ("collect", "map(|x| x + 1u32).collect()", "1u32"),
    ]:
        yield Case("Iter." + method, setup, f"let out: Vec<u32> = v.iter().{chain}",
                   f"assert out.len() == n && out[0usize] == {first}")
    for method, chain, expected in [
        ("step_by", "step_by(2usize)", "prefix + prefix"),
        ("rev", "rev()", "sum"),
    ]:
        operation = f"let mut total = 0u32\nfor i in (0usize..n).{chain} {{ total += i.to_u32() }}"
        yield Case("Range." + method, setup, operation, f"assert total == {expected}", repeats=128)


def associative():
    for owner, ty in [("Map", "Map<u32,u32>"), ("Set", "Set<u32>")]:
        create = f"let mut m: {ty} = {owner}.with_capacity(n)"
        insert = "m.insert(i.to_u32(), i.to_u32())" if owner == "Map" else "assert m.insert(i.to_u32())"
        fill = "for i in 0usize..n { " + insert + " }"
        setup = create + "\n" + fill + "\n"
        yield Case(owner + ".new", "", f"let m: {ty} = {owner}.new()", "assert m.is_empty()", "constant", 512)
        yield Case(owner + ".with_capacity", "", create, "assert m.is_empty()", repeats=32)
        yield read(owner + ".len", setup, "m.len()")
        yield read(owner + ".is_empty", setup, "if m.is_empty() { 1usize } else { 0usize }")
        yield Case(owner + ".insert", create, fill, "assert m.len() == n")
        yield Case(owner + ".clear", setup, "m.clear()", "assert m.is_empty()")
        for method in ("remove", "swap_remove"):
            body = f"m.{method}(i.to_u32())"
            if owner == "Map":
                body += " == Some(i.to_u32())"
            yield Case(owner + "." + method, setup, "for i in 0usize..n { assert " + body + " }",
                       "assert m.is_empty()", repeats=3)
        if owner == "Map":
            yield read("Map.get", setup, "m.get(idx.to_u32()).unwrap()")
            yield read("Map.get_mut", setup, "if m.get_mut(idx.to_u32()).is_some() { 1usize } else { 0usize }")
            yield read("Map.contains_key", setup, "if m.contains_key(idx.to_u32()) { 1usize } else { 0usize }")
            yield Case("Map.entry", setup, "for i in 0usize..n { let _ = m.entry(i.to_u32()) }", "assert m.len() == n")
            for method, arg in [("or_insert", "7u32"), ("or_insert_with", "|| 7u32")]:
                yield Case("MapEntry." + method, create, "for i in 0usize..n { let _ = m.entry(i.to_u32())." +
                           method + "(" + arg + ") }", "assert m.len() == n && m.get(0u32) == Some(7u32)")
            for method in ("keys", "values"):
                yield Case("Map." + method, setup, f"let vals = m.{method}()",
                           "assert vals.len() == n && vals[n-1usize] == n.to_u32()-1u32")
        else:
            yield read("Set.contains", setup, "if m.contains(idx.to_u32()) { 1usize } else { 0usize }")
            other = "let mut other: Set<u32> = Set.new()\nfor i in 0usize..n { let _ = other.insert((n/2usize+i).to_u32()) }"
            for method in ("union", "difference", "intersection"):
                expected = "n + n/2usize" if method == "union" else "n/2usize"
                yield Case("Set." + method, setup + other, f"let out = m.{method}(other)", f"assert out.len() == {expected}", repeats=4)


def stores():
    for owner in ("table", "columns"):
        create = f"let mut v = {owner}.<Row>.with_capacity(n)"
        yield Case(owner + ".new", "", f"let v = {owner}.<Row>.new()", "assert v.is_empty()", "constant", 512)
        yield Case(owner + ".with_capacity", "", create, "assert v.is_empty()", repeats=128)
        first = "Row { x: 0u32, y: 1u32 }"
        row = "Row { x: i.to_u32(), y: 1u32 }"
        is_table = owner == "table"
        method = "insert" if is_table else "push"
        put = f"let _ = v.{method}({row})"
        initial = f"let id = v.insert({first})" if is_table else f"v.push({first})"
        setup = create + "\n" + initial + "\nfor i in 1usize..n { " + put + " }\n"
        key = "id" if is_table else "0usize"
        yield read(owner + ".len", setup, "v.len()")
        yield read(owner + ".is_empty", setup, "if v.is_empty() { 1usize } else { 0usize }")
        yield read(owner + ".get", setup, f"v.get({key}).unwrap().x")
        verify = "assert v.len() == n"
        if not is_table:
            verify += "\nfor i in 0usize..n { let r = v.get(i).unwrap(); assert r.x == i.to_u32() && r.y == 1u32 }"
        yield Case(owner + "." + method, create, "for i in 0usize..n { " + put + " }", verify, repeats=128)
        yield Case(owner + ".try_" + method, create, "for i in 0usize..n { assert v.try_" + method +
                   "(" + row + ").is_ok() }", verify, repeats=512)
        yield Case(owner + ".remove", setup, f"let _ = v.remove({key})",
                   "assert v.len() == n-1usize", repeats=512)
        if is_table:
            slots = create + "\nlet mut ids: Vec<Id<Row>> = Vec.with_capacity(n)\n"
            slots += "for i in 0usize..n { ids.push(v.insert(" + row + ")) }"
            remove = "for i in 0usize..n { let _ = v.swap_remove(ids[i]) }"
        else:
            slots = setup
            remove = "for i in 0usize..n { let _ = v.swap_remove(0usize) }"
        yield Case(owner + ".swap_remove", slots, remove, "assert v.is_empty()")
        yield Case(owner + ".retain_mut", setup, "v.retain_mut(|mut r| r.x % 2u32 == 1u32)",
                   "assert v.len() == n / 2usize", repeats=128)
        convert = "into_columns" if is_table else "into_table"
        # Reading every converted row keeps conversion work observable after the timer.
        contents = ("for i in 0usize..n { assert out.get(i).unwrap().x == i.to_u32() }" if is_table else
                    "let mut i = 0u32\nfor id,r in out { assert r.x == i; i += 1u32 }\nassert i == n.to_u32()")
        yield Case(owner + "." + convert, setup, f"let out = v.{convert}()",
                   "assert out.len() == n\n" + contents, repeats=512)
        if is_table:
            yield Case("table.for_each_pair_mut", setup,
                       "v.for_each_pair_mut(|mut a,mut b| { a.x += b.y })",
                       "assert v.get(id).unwrap().x == n.to_u32()-1u32", "quadratic", 2, (128, 256, 512, 1024))
        else:
            yield read("columns.capacity", setup, "v.capacity()")
            yield read("columns.project", setup, "{ let p = v.project(x); p.len() }")
            yield Case("columns.reserve", setup, "v.reserve(n)", "assert v.capacity() >= n+n", repeats=64)
            yield Case("columns.clear", setup, "v.clear()", "assert v.is_empty()", repeats=512)
            yield Case("columns.set", setup, "for i in 0usize..n { v.set(i," + first + ") }",
                       "for i in 0usize..n { assert v.get(i).unwrap().x == 0u32 }", repeats=512)
            yield Case("columns.pop", setup, "for i in 0usize..n { sink += v.pop().unwrap().x.to_u64() }",
                       "assert v.is_empty()")


def library():
    queue = "let mut q: Deque<u32> = deque_new()"
    queue_fill = "for i in 0usize..n { deque_push_back(mut q, i.to_u32()) }"
    ready = queue + "\n" + queue_fill + "\n"
    heap = "let mut h: MinHeap<u32> = heap_new()"
    heap_fill = "for i in 0usize..n { heap_push(mut h, (n-i).to_u32()) }"
    built = heap + "\n" + heap_fill + "\n"

    yield Case("deque_new", "", queue, "assert deque_len(q) == 0usize", "constant", 4096)
    yield Case("heap_new", "", heap, "assert heap_len(h) == 0usize", "constant", 4096)
    for name in ("deque_len", "deque_capacity"):
        yield read(name, ready, f"{name}(q)")
    yield read("deque_get", ready, "deque_get(q,idx).unwrap()")
    yield Case("deque_clear", ready, "deque_clear(mut q)", "assert deque_len(q) == 0usize", "constant", 2048)
    for side in ("front", "back"):
        for prefix in ("deque_push_", "deque_try_push_"):
            method = prefix + side
            setup = queue
            action = f"{method}(mut q, i.to_u32())"
            if "try" in method:
                setup = ready + "deque_clear(mut q)"
                action = f"assert {action}.is_ok()"
            yield Case(method, setup, "for i in 0usize..n { " + action + " }", "assert deque_len(q) == n")
        method = "deque_pop_" + side
        yield Case(method, ready, "for i in 0usize..n { sink += " + method +
                   "(mut q).unwrap().to_u64() }", "assert deque_len(q) == 0usize")
    yield read("heap_len", built, "heap_len(h)")
    yield read("heap_peek", built, "heap_peek(h).unwrap()")
    yield Case("heap_push", heap, heap_fill, "assert heap_len(h) == n", "nlogn")
    yield Case("heap_pop", built, "for i in 0usize..n { assert heap_pop(mut h).unwrap() == i.to_u32()+1u32 }",
               "assert heap_len(h) == 0usize", "nlogn")
    yield read("lower_bound", VECTOR, "lower_bound(v.as_slice(),idx.to_u32())", "log")
    yield read("binary_search", VECTOR, "binary_search(v.as_slice(),idx.to_u32()).unwrap()", "log")
    shuffled = '''
        let mut v: Vec<u32> = Vec.with_capacity(n)
        let mut seed = 2027u32
        for i in 0usize..n {
            seed = seed.wrapping_mul(1664525u32).wrapping_add(1013904223u32)
            v.push(seed)
        }
    '''
    for name, args in (("sort_unstable", ""), ("sort_buffered_by", ", |a,b| a < b")):
        yield Case(name, shuffled, f"{name}(mut v.as_mut_slice(){args})",
                   "for i in 1usize..n { assert v[i-1usize] <= v[i] }", "nlogn", 4)
    rows = '''
        let mut rows: Vec<HeapEntry> = Vec.new()
        for i in 0usize..n {
            rows.push(HeapEntry { priority: (n-i).to_i32(), seq: i.to_u32(), value: 1 })
        }
    '''
    yield Case("insertion_sort_stable", rows, "insertion_sort_stable(mut rows.as_mut_slice())",
               "assert rows[0usize].priority == 1", "quadratic", 4, (128, 256, 512, 1024))


def fixed():
    # Fixed storage can contain at most 16 entries. Time one complete fill
    # or drain of n entries, excluding the fixture population.
    sizes = (2, 4, 8, 16)
    for owner in ("RingQueue16", "MinHeap16"):
        constructor = f"let mut v = {owner}.new()"
        yield Case(owner + ".new", "", constructor, "assert v.len == 0u32", "constant", 5000, sizes)
        ring = owner == "RingQueue16"
        arg = "i.to_i32()" if ring else "(n-i).to_i32(),i.to_i32()"
        fill = "for i in 0usize..n { assert v.try_push(" + arg + ") }"
        setup = constructor + "\n" + fill + "\n"
        curve = "linear" if ring else "nlogn"
        yield Case(owner + ".try_push", constructor, fill, "assert v.len == n.to_u32()", curve, 5000, sizes)
        if ring:
            for name in ("is_full", "is_empty"):
                getter = read(owner + "." + name, setup, f"if v.{name}() {{ 1usize }} else {{ 0usize }}")
                yield Case(getter.name, getter.setup, getter.op, getter.verify, "constant", 1, sizes)
        name = "pop" if ring else "pop_min"
        take = f"v.{name}().unwrap()" + ("" if ring else ".value")
        yield Case(owner + "." + name, setup, "for i in 0usize..n { sink += " + take +
                   ".to_u64() }", "assert v.len == 0u32", curve, 5000, sizes)


def inventory():
    '''Membership is defined by the published receiver and library APIs.'''

    names = set()
    contracts = tomllib.loads((ROOT / "contracts/v007_ops.toml").read_text())
    receivers = {"Vec", "Map", "MapEntry", "Set", "Slice", "Array", "table", "columns", "Iter", "Range"}
    for spec in contracts["builtins"]:
        types = set(spec.get("receivers", [spec.get("receiver")]))
        for owner in types & receivers:
            names.add(owner + "." + spec["method"])
    source = (ROOT / "std/collections.slime").read_text()
    names.update(re.findall(r"^pub fn (\w+)", source, re.MULTILINE))
    for owner, block in re.findall(r"^impl (\w+) \{(.*?)^\}", source, re.MULTILINE | re.DOTALL):
        names.update(owner + "." + method for method in re.findall(r"pub fn (\w+)", block))
    return names


def cases():
    yield from vectors()
    yield from iterations()
    yield from associative()
    yield from stores()
    yield from library()
    yield from fixed()


def fit(case, medians):
    xs = [math.log2(n) for n in case.sizes]
    ys = [math.log2(t / (x if "log" in case.curve else 1)) for x, t in zip(xs, medians)]
    return statistics.linear_regression(xs, ys).slope


def build(cli, folder, group):
    folder.mkdir(exist_ok=True, parents=True)
    source = folder / "growth.slime"
    code = " ".join(c.setup + " " + c.op + " " + c.verify for c in group)
    imports = sorted(name for name in inventory() if "." not in name and name + "(" in code)
    for ty in ("RingQueue16", "MinHeap16", "MinHeap", "Deque", "HeapEntry"):
        if any(ty in c.setup or ty in c.op for c in group):
            imports.append(ty)
    content = ("use std.collections.{" + ", ".join(imports) + "}\n") if imports else ""
    content += "@copy struct Row { x: u32, y: u32 }\n"
    for i, case in enumerate(group):
        if "SIZE" in case.setup:
            for size in case.sizes:
                content += case.source(f"{i}_{size}").replace("SIZE", str(size))
        else:
            content += case.source(i)
    content += "pub fn main() uses { Clock, Console } {\n"
    for index, case in enumerate(group):
        for size in case.sizes:
            name = f"{index}_{size}" if "SIZE" in case.setup else index
            content += f"    test_{name}({size}usize)\n"
    source.write_text(content + "}\n")
    subprocess.run([cli, "build", source, "--release", "--out", folder], check=True,
                   stdout=subprocess.DEVNULL)
    return folder / "growth"


def benchmark(binary, group, trials):
    results = []
    for _ in range(trials):
        values = subprocess.check_output([binary], timeout=90, text=True)
        sample = list(map(int, values.split()))
        if len(sample) != len(group) * 8:
            raise ValueError(f"missing timing or result: {binary}")
        results.append(sample)
    failures = []
    for i, case in enumerate(group):
        timings = [row[i * 8:(i + 1) * 8:2] for row in results]
        hashes = [row[i * 8 + 1:(i + 1) * 8:2] for row in results]
        if any(row != hashes[0] for row in hashes):
            raise ValueError(f"{case.name} returned inconsistent answers")
        medians = [statistics.median(column) for column in zip(*timings)]
        if min(medians) <= 0:
            failures.append(f"{case.name} below timer precision: {medians}")
            continue
        slope = fit(case, medians)
        limit = {"constant": 0, "log": 0, "linear": 1, "nlogn": 1, "quadratic": 2}[case.curve]
        print(json.dumps({"op": case.name, "curve": case.curve, "sizes": case.sizes,
             "repeats": case.repeats, "median_ns": medians, "slope": slope,
             "samples": timings, "results": hashes[0]}), flush=True)
        if slope > limit + 0.25:
            failures.append(f"{case.name} slope {slope:.3f} > {limit} + 0.25")
    return failures


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=ROOT / "target/debug/slime")
    parser.add_argument("--out", type=Path, default=ROOT / "target/d01/inventory")
    parser.add_argument("--only", nargs="+")
    parser.add_argument("--trials", type=int, default=7)
    args = parser.parse_args()
    expected = inventory()
    entries = list(cases())
    actual = [c.name for c in entries]
    for entry in entries:
        method = entry.name.split(".")[-1]
        if len(set(entry.sizes)) != 4 or not re.search(r"\b" + method + r"\(", entry.op):
            raise ValueError(f"missing operation or size in {entry.name}")
    if set(actual) != expected or len(actual) != len(expected):
        raise ValueError(f"method coverage mismatch {expected ^ set(actual)}")
    if args.trials < 1:
        parser.error("at least one trial is required")
    selected = [c for c in entries if not args.only or c.name in args.only]
    if not selected or (args.only and len(selected) != len(set(args.only))):
        parser.error("missing requested collection method")
    if not args.only or DRAIN.name in args.only:
        selected.extend(drain_variants())
    failures = []
    print(args.cli, hashlib.sha256(args.cli.read_bytes()).hexdigest(), flush=True)
    for i in range(0, len(selected), 10):
        group = selected[i:i + 10]
        exe = build(args.cli, args.out / str(i), group)
        print(exe, hashlib.sha256(exe.read_bytes()).hexdigest(), flush=True)
        failures.extend(benchmark(exe, group, args.trials))
    if failures:
        raise SystemExit("\n".join(failures))


if __name__ == "__main__":
    main()
