"""Verify read arguments and projected row matches without transferring ownership."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
from vec_capacity import WASM

SLIME = Path(os.environ["SLIME_BIN"]).resolve()

TYPES = """
enum Node { Leaf { n:i32 }, Branch { child:Box<Node> } }
enum Key { Label { text:String }, Index { id:u64 } }
struct Entry { key:Key, count:u64 }
"""

PROGRAM = TYPES + """
fn depth(n: Node) -> i32 {
    match n {
        .Leaf { n } => n,
        .Branch { child } => 1i32 + depth(child.get()),
    }
}
fn count(data: Vec<Entry>, want:str) -> u64 {
    for i in 0usize..data.len() {
        if let .Label {text} = data[i].key {
            if text.as_str() == want { return data[i].count }
        }
    }
    0u64
}

pub fn main() -> i32 {
    let leaf = Node.Leaf { n: 37i32 }
    let branch = Node.Branch { child: Box.new(leaf) }
    let root = Box.new(Node.Branch { child: Box.new(branch) })
    let mut rows: Vec<Entry> = Vec.new()
    rows.push(Entry { key: Key.Label {text: String.from("bee")}, count: 2u64 })
    rows.push(Entry { key: Key.Index {id: 9u64}, count: 12u64 })
    let allocations = heap_allocs()
    if depth(root.get()) != 39i32 { return 1i32 }
    let shared = root.get()
    if depth(shared) != 39i32 { return 2i32 }
    if count(rows, "bee") != 2u64 { return 3i32 }
    if count(rows, "ant") != 0u64 { return 4i32 }
    if heap_allocs() != allocations { return 5i32 }
    0i32
}
"""

REJECT = [
    "fn steal(take x:Node) {} fn bad(n:Box<Node>) { steal(take n.get()) }",
    "fn replace(mut x:Node) {} fn bad(n:Box<Node>) { replace(mut n.get()) }",
    "fn bad(n:Box<Node>)->Node { n.get() }",
    """fn bad(rows:Vec<Entry>) -> String {
        if let .Label {text} = rows[0usize].key { return text }
        String.new()
    }""",
    """fn bad(mut rows:Vec<Entry>) {
        if let .Label {text} = rows[0usize].key { rows.clear(); println(text.as_str()) }
    }""",
    "fn bad(rows:Vec<Entry>)->Key { rows[0usize].key }",
    """fn read(x:Node, mut whole:Box<Node>) {}
    fn bad(mut b:Box<Node>) { read(b.get(),mut b) }""",
    """struct Text { s:String }
    fn read(x:Text) -> str from x { x.s.as_str() }
    fn bad()->str {
        let b=Box.new(Text {s:String.from("hi")})
        read(b.get())
    }""",
]


def test_box_and_row_reads():
    with tempfile.TemporaryDirectory() as work:
        source = Path(work) / "main.slime"
        codes = ["E0301", "E0301", "E0409", "E_MOVE_OUT_OF_BORROW",
                 "E0409", "E0401", "E0404", "E0409"]
        for case, expected in zip(REJECT, codes, strict=True):
            source.write_text(TYPES + case + "\nfn main() {}")
            check = subprocess.run([SLIME, "check", source, "--json"], cwd=work, capture_output=True)
            errors = [d["code"] for d in json.loads(check.stdout) if d["severity"] == "error"]
            print("reject", errors)
            assert expected in errors, (case, errors)
            assert check.returncode and errors and all(not e.startswith("E01") for e in errors), case
        source.write_text(PROGRAM)
        for engine in ["vm", "jit", "native"]:
            output = subprocess.check_output([SLIME, "run", source, "--no-record",
                                              "--backend", engine, "--json"], cwd=work)
            result = json.loads(output)["result"]
            print(engine, result, flush=True)
            assert result == 0
        subprocess.run([SLIME, "build", source, "--target", "wasm", "-o", "out"],
                       cwd=work, check=True, stdout=subprocess.DEVNULL)
        subprocess.run(["node", "-e", WASM], cwd=work, check=True)


if __name__ == "__main__":
    test_box_and_row_reads()
