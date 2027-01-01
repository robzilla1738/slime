"""Direct mutable range operations honor both permissions and existing loans."""
import json
import os
from pathlib import Path
import subprocess
import tempfile


def check(body, code):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "main.slime"
        path.write_text("fn visit(mut x:[u64], shared:[u64]) {\n" + body + "\n}")
        run = subprocess.run([os.environ["SLIME_BIN"], "check", path, "--json"],
                             text=True, capture_output=True)
        if code is None:
            assert run.returncode == 0, run.stdout + run.stderr
        else:
            assert run.returncode and code in {d["code"] for d in json.loads(run.stdout)}, run.stdout


check("x.fill(0u64)", None)
check("shared[0usize..1usize].fill(0u64)", "E0405")
check("let mut t = x[..]; t[0usize..1usize].fill(0u64)", "E0405")
check("let t = [1u64,2u64]; t[0usize..1usize].fill(0u64)", "E0405")
check("let saved = x.as_slice(); x[0usize..1usize].fill(0u64); assert saved[0usize] == 1u64", "E0409")
check("let mut text = [String.from(\"x\")]; text[..].fill(String.from(\"z\"))", "E0401")
check("let mut v: Vec<u64> = Vec.new(); v.push(1u64); v[..].fill({v.push(2u64); 7u64})", "E0404")
check("let mut v = x.as_mut_slice(); let snapshot = v.as_slice(); v[..].fill(0u64); assert snapshot[0usize] == 1u64", "E0409")
check("let mut v = x.as_mut_slice(); v[..].fill({x[0usize] = 1u64; 2u64})", "E0404")
