"""Compare unkeyed Slime BLAKE3 with the locked Rust crate on four backends."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[4]
WASM = """
const mod = new WebAssembly.Module(require("node:fs").readFileSync("out/main.wasm"))
const {main, memory, __slime_trap_code} = new WebAssembly.Instance(mod).exports
const result = main()
const trap = new DataView(memory.buffer).getUint32(__slime_trap_code.value, true)
if (result || trap) throw Error("Wasm result " + result + ", trap " + trap)
"""


def vectors(work):
    artifacts = subprocess.check_output([
        "cargo", "build", "--locked", "--offline", "-p", "blake3", "--message-format=json"
    ], cwd=ROOT, text=True)
    # New Cargo versions put each rlib in its own artifact directory.
    cmd = ["rustc", "--edition", "2021", str(Path(__file__).with_name("oracle.rs"))]
    for artifact in map(json.loads, artifacts.splitlines()):
        if artifact.get("target", {}).get("kind") != ["lib"]:
            continue
        path = Path(artifact["filenames"][0])
        cmd.extend(["-L", "dependency=" + str(path.parent)])
        if artifact["target"]["name"] == "blake3":
            cmd.extend(["--extern", "blake3=" + str(path)])
    oracle = work / "oracle"
    subprocess.run([*cmd, "-o", oracle], check=True)
    return subprocess.check_output([oracle], text=True).splitlines()


def limbs(digest, size):
    data = bytes.fromhex(digest)
    values = [int.from_bytes(data[i:i+size], "little") for i in range(0, len(data), size)]
    return "[" + ", ".join(f"{x}u{size*8}" for x in values) + "]"


def program(cases):
    body = ["""
pub fn main() -> i32 {
    let mut data=[0u8;8241]
    for i in 0usize..8241usize {data[i]=(i%251usize).to_u8()}
    let before=heap_allocs()
"""]
    for index, line in enumerate(cases, 1):
        kind, n, chunk, digest = line.split()
        data = f"data[0usize..{n}usize]"
        if kind == "digest":
            call = f"blake3({data})"
            expected = limbs(digest, 1)
        else:
            fn = "blake3_chunk_cv" if int(n) <= 1024 else "blake3_subtree_cv"
            call = f"{fn}({data},{chunk}u64)"
            expected = limbs(digest, 4)
        body.append(f"    if {call} != {expected} {{ return {index}i32 }}")
    body.append("""
    let a=blake3_chunk_cv(data[0usize..1024usize],0u64)
    let b=blake3_chunk_cv(data[1024usize..2048usize],1u64)
    if blake3_parent_cv(a,b) != blake3_subtree_cv(data[0usize..2048usize],0u64) {return 31i32}
    if blake3_parent_root(a,b) != blake3(data[0usize..2048usize]) {return 32i32}
    let mut stream = Blake3.new()
    stream.update(data[0usize..0usize])
    if stream.finish() != blake3(data[0usize..0usize]) {return 34i32}
    let mut previous=0usize
    for end in [1usize,63usize,64usize,65usize,1024usize,1024usize,1025usize,3072usize,4095usize,4096usize,8241usize] {
        stream.update(data[previous..end])
        if stream.finish() != blake3(data[0usize..end]) {return 35i32}
        previous=end
    }
    if before != heap_allocs() {return 33i32}
    0
}""")
    return "\n".join(body)


def test_hash():
    cli = Path(os.environ["SLIME_BIN"]).resolve()
    with tempfile.TemporaryDirectory() as directory:
        work = Path(directory)
        cases = vectors(work)
        assert len(cases) == 21
        assert cases[0].endswith("af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262")
        src = work / "main.slime"
        src.write_text((ROOT / "std/hash.slime").read_text() + "\n" + program(cases))
        for engine in ("vm", "jit", "native"):
            result = subprocess.check_output([
                cli, "run", src, "--backend", engine, "--no-record", "--json"
            ], cwd=work, text=True)
            assert json.loads(result)["result"] == 0, (engine, result)
            print(engine, len(cases), "vectors, reconstruction and allocation passed", flush=True)
        subprocess.run([cli, "build", src, "--target", "wasm", "-o", "out"], cwd=work, check=True)
        subprocess.run(["node", "-e", WASM], cwd=work, check=True)
        print("wasm", len(cases), "vectors, reconstruction and allocation passed")
        for call in [
            "blake3_chunk_cv(data[0usize..1025usize], 0u64)",
            "blake3_subtree_cv(data[0usize..2048usize], 1u64)",
            "blake3_subtree_cv(data[0usize..3072usize], 0u64)",
            "blake3_subtree_cv(data[0usize..0usize], 0u64)",
        ]:
            src.write_text((ROOT / "std/hash.slime").read_text() +
                           "\npub fn main()->i32 { let data=[0u8;3072]\n" +
                           "let _ = " + call + "\n0 }\n")
            rejected = subprocess.run([
                cli, "run", src, "--backend", "vm", "--no-record", "--json"
            ], cwd=work, text=True, capture_output=True)
            assert rejected.returncode and "AssertFailed" in rejected.stderr, rejected
        print("four out-of-contract ranges rejected")


if __name__ == "__main__":
    test_hash()
