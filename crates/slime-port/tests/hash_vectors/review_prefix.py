"""Check an evolving stream against independent Rust one-shot digests."""

import json
import os
from pathlib import Path
import subprocess

LENGTHS = [0, 1, 63, 64, 64, 65, 127, 128, 1023, 1024, 1024, 1025, 2048,
           3072, 4095, 4096, 4097, 8192, 8193]

RUST = """
fn main() {
    let data: Vec<u8> = (0..8193).map(|i| ((i * 37 + 11) % 251) as u8).collect();
    for len in LENGTHS {
        for byte in blake3::hash(&data[..len]).as_bytes() {
            println!("{byte}");
        }
    }
}
"""

SLIME = """
pub fn main() {
    let mut bytes: Vec<u8> = Vec.new()
    for i in 0usize..8193usize {
        bytes.push(((i * 37usize + 11usize) % 251usize).to_u8())
    }
    let mut stream = Blake3.new()
    let mut cursor = 0usize
    for end in LENGTHS {
        stream.update(bytes[cursor..end])
        let result = stream.finish()
        stream.update(bytes[end..end])
        let repeated = stream.finish()
        for i in 0usize..32usize {
            assert result[i] == repeated[i]
            println(result[i].to_i32())
        }
        cursor = end
    }
}
"""


def review(slime):
    root = Path("target/review-prefix")
    root.mkdir(parents=True, exist_ok=True)
    source = root / "prefix.rs"
    source.write_text(RUST.replace("LENGTHS", str(LENGTHS)))
    metadata = subprocess.check_output(
        ["cargo", "build", "--offline", "--locked", "-p", "blake3", "--message-format=json"],
        text=True,
    )
    flags = []
    for message in map(json.loads, metadata.splitlines()):
        if message.get("reason") != "compiler-artifact":
            continue
        for filename in message["filenames"]:
            lib = Path(filename)
            if lib.suffix == ".rlib":
                flags.append(f"-Ldependency={lib.parent}")
                if message["target"]["name"] == "blake3":
                    flags.extend(["--extern", f"blake3={lib}"])
    binary = root / "prefix"
    subprocess.run(["rustc", "--edition=2021", source, *flags, "-o", binary], check=True)
    expected = subprocess.check_output([binary]).splitlines()
    assert len(expected) == len(LENGTHS) * 32
    program = root / "prefix.slime"
    stops = "[" + ", ".join(f"{end}usize" for end in LENGTHS) + "]"
    program.write_text(Path("std/hash.slime").read_text() + SLIME.replace("LENGTHS", stops))
    for backend in ("vm", "jit", "native"):
        got = subprocess.check_output(
            [slime, "run", "--backend", backend, "--no-record", program],
            timeout=90,
        ).splitlines()
        assert got == expected, (backend, len(got))
        print(backend, len(LENGTHS), "prefixes matched")


if __name__ == "__main__":
    review(os.environ["SLIME_BIN"])
