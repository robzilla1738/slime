"""Copies must retain backing loans and may not grant writable access."""
import json
import os
from pathlib import Path
import subprocess
import tempfile


def reject(src, expected):
    with tempfile.TemporaryDirectory() as tmp:
        file = Path(tmp) / "bad.slime"
        file.write_text(src)
        result = subprocess.run([os.environ["SLIME_BIN"], "check", file, "--json"],
                                text=True, capture_output=True)
        codes = {issue["code"] for issue in json.loads(result.stdout)}
        print(codes)
        assert result.returncode and codes & expected, (src, result.stdout)


cursor = "@copy\nview struct Cursor { bytes: [u8], pos: usize }\n"
chunk = "@copy\nenum Chunk { Data([u8]), Empty }\n"
reject("@copy\nstruct Bad { bytes: [u8] }", {"E0401"})
reject("@copy\nenum Bad { Data(mut [u8]) }", {"E0401", "E0405"})
reject("@copy\nview struct Bad { bytes: mut [u8] }", {"E0405"})
reject("@copy\nenum Bad { Data(Vec<u8>) }", {"E0401"})
reject(cursor + """fn bad() -> u8 {
    let mut b = [1u8, 4u8]
    let x = Cursor { bytes: b[..], pos: 0usize }
    let y = x
    b[0usize] = 8u8
    y.bytes[0usize]
}""", {"E0404", "E0409"})
reject(chunk + """fn bad() -> u8 {
    let mut b = [1u8, 4u8]
    let x = Chunk.Data(b[..])
    let y = x
    b[0usize] = 9u8
    match y { .Data(v) => v[0usize], .Empty => 0u8 }
}""", {"E0404", "E0409"})
reject(cursor + """fn bad(mut x: Cursor) { x.bytes[0usize] = 0u8 }""", {"E0405"})
reject(cursor + """fn bad() -> Cursor {
    let data = [17u8]
    let a = Cursor { bytes: data[..], pos: 0usize }
    let b = a
    b
}""", {"E0409", "E0401", "E0408", "E0410"})

reject(cursor + """fn start(bytes: [u8]) -> Cursor from bytes {
    Cursor {bytes: bytes, pos: 0usize}
}
fn bad(other: [u8]) -> Cursor from other {
    let c = start([42u8])
    c
}""", {"E0409"})
for param in ["take b: Blob", "unused: str"]:
    init = "" if param.startswith("take") else 'let b = Blob.Text(String.from("short"))'
    reject(f"""enum Blob {{ Text(String), Empty }}
fn bad({param}) -> str {{
    {init}
    match b {{ .Text(s) => s.as_str(), _ => "" }}
}}""", {"E0409"})
reject(cursor + """impl Cursor {
    fn new(bytes: [u8]) -> Cursor from bytes {
        Cursor {bytes: bytes, pos: 0usize}
    }
}
fn bad(other: [u8]) -> Cursor from other {
    let c = Cursor.new([42u8])
    c
}""", {"E0409"})
reject("""fn borrow(data: str) -> str from data { data }
fn make() -> String { String.from("local") }
fn bad() -> str { borrow(make().as_str()) }""", {"E0409"})
