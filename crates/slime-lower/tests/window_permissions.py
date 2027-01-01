"""Check that writing through a new range cannot upgrade a shared view."""
import json
import os
from pathlib import Path
import subprocess
import tempfile


def check(body, expected):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp)/"main.slime"
        path.write_text("fn f(mut x:[u64], shared:[u64]) {\n" + body + "\n}")
        run = subprocess.run([os.environ["SLIME_BIN"], "check", path, "--json"],
                             text=True, capture_output=True)
        codes = [d["code"] for d in json.loads(run.stdout)]
        print(codes)
        assert run.returncode and expected in codes, run.stdout + run.stderr


sort = "z.sort_by(|a,b| a < b)"
for src in ["shared", "x.as_slice()", "[3u64,1u64]", "x[..]"]:
    check(f"let mut z: mut [u64] = {src}[0usize..2usize]; {sort}", "E0405")
check(f"let mut z = x[..]; {sort}", "E0405")
check(f"let mut z: mut [u64] = x[..]; x[0usize] = 7u64; {sort}", "E0409")
check(f"let mut z: mut [u64] = x[..]; let saved = z.as_slice(); {sort}; assert saved[0usize] == 1u64", "E0409")
check(f"let mut z: mut [u64] = x[..]; let n = x[0usize]; {sort}; assert n == 1u64", "E0404")
check("let mut z: mut [u64] = x[..]; z.sort_by(|a,b| a < x[0usize])", "E0404")
check("let mut z: mut [u64] = x[..]; z.sort_by(|a,b| a < z[0usize])", "E0404")
check(f"let z: mut [u64] = x[..]; {sort}", "E0405")
check(f"let mut z: mut [u64] = x[..]; z = shared; {sort}", "E0405")
check(f"let mut z: mut [u32] = x[..]; {sort}", "E0301")
