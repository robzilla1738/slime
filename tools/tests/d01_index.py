"""Exercise the private ordered index against a dense vector after each change."""

import argparse
import hashlib
from pathlib import Path
import subprocess


ROOT = Path(__file__).resolve().parents[2]
# One wrapped cluster, seven overlapping clusters, and dispersed keys.
# At most 63 live rows in 128 buckets keeps resize out of this focused test.
ORACLE = """
fn home(key: u32, mode: u32) -> u32 {
    if mode == 0u32 { 126u32 }
    else if mode == 1u32 { key % 7u32 + 124u32 }
    else { key.wrapping_mul(2654435769u32) }
}

fn probe(slots: [(u32, u32, u32)], rows: Vec<u32>, key: u32, hash: u32) -> usize {
    let mut bucket = hash.to_usize() & 127usize
    while slots[bucket].0 != 0u32 {
        if rows[slots[bucket].0.to_usize() - 1usize] == key { break }
        bucket = (bucket + 1usize) & 127usize
    }
    bucket
}

fn check_index(mode: u32) {
    let mut slots = [(0u32, 0u32, 0u32); 128]
    let mut rows: Vec<u32> = Vec.new()
    let mut reference: Vec<u32> = Vec.new()
    let mut seed = 73513u32
    for trial in 0u32..50000u32 {
        seed = seed.wrapping_mul(1664525u32).wrapping_add(1013904223u32)
        let key = seed % 63u32
        let hash = home(key, mode)
        let bucket = probe(slots, rows, key, hash)
        let entry = slots[bucket].0
        let mut found = reference.len()
        for i in 0usize..reference.len() {
            if reference[i] == key { found = i; break }
        }
        assert (found < reference.len()) == (entry != 0u32)
        let op = seed >> 29u32
        if op < 4u32 {
            if entry == 0u32 {
                reference.push(key)
                rows.push(key)
                let n = rows.len()
                let last = slots[0usize].1 + 1u32
                slots[0usize].1 = last
                slots[bucket].0 = n.to_u32()
                slots[last.to_usize()].1 = n.to_u32()
                slots[n - 1usize].2 = last
                slots[128usize - n].2 = hash
            }
        } else if entry != 0u32 {
            if op < 6u32 { assert reference.remove(found) == Some(key) }
            else { assert reference.swap_remove(found) == Some(key) }
            erase_index(mut slots, bucket.to_u32(), rows.len().to_u32(), op >= 6u32)
            assert rows.swap_remove(entry.to_usize() - 1usize) == Some(key)
        }
        assert rows.len() == reference.len()
        let mut live = 0usize
        let tail = slots[0usize].1.to_usize()
        assert tail == 0usize || (tail - rows.len()) * 4usize < tail
        for i in 1usize..tail + 1usize {
            let row = slots[i].1.to_usize()
            if row != 0usize {
                assert slots[row - 1usize].2 == i.to_u32()
                assert rows[row - 1usize] == reference[live]
                let h = home(reference[live], mode)
                assert slots[128usize - row].2 == h
                let pos = probe(slots, rows, reference[live], h)
                assert slots[pos].0 == row.to_u32()
                live += 1usize
            }
        }
        assert live == rows.len()
    }
}

pub fn main() {
    for mode in 0u32..3u32 { check_index(mode) }
    println(150000u32)
}
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=ROOT / "target/debug/slime")
    args = parser.parse_args()
    folder = ROOT / "target/d01/index"
    folder.mkdir(exist_ok=True, parents=True)
    # Compile the implementation itself. It stays private in std.map.
    library = (ROOT / "std/map.slime").read_text()
    start = library.index("@no_alloc\nfn erase_index(")
    end = library.index("\n}", start) + 2
    source = folder / "oracle.slime"
    source.write_text(library[start:end] + "\n" + ORACLE)
    subprocess.run([args.cli, "build", source, "--release", "--out", folder],
                   check=True, stdout=subprocess.DEVNULL)
    binary = folder / "oracle"
    for path in (args.cli, source, binary):
        print(path.name, hashlib.sha256(path.read_bytes()).hexdigest())
    output = subprocess.check_output([binary], text=True, timeout=60).strip()
    if output != "150000":
        raise ValueError("incomplete index comparison")
    print("150,000 ordered-index updates matched the dense reference")


if __name__ == "__main__":
    main()
