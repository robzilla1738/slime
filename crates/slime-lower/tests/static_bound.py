"""Bound arguments and Self must remain distinct in static calls."""
import json
import os
from pathlib import Path
import subprocess
import tempfile


def check(body, expected=None):
    with tempfile.TemporaryDirectory() as root:
        src = Path(root) / "static.slime"
        src.write_text("trait Read<P> { fn load(data: [Self], p: P) -> P }\n" + body)
        run = subprocess.run([os.environ["SLIME_BIN"], "check", src, "--json"],
                             text=True, capture_output=True)
        if expected is None:
            assert run.returncode == 0, run.stdout + run.stderr
        else:
            assert run.returncode and expected in {d["code"] for d in json.loads(run.stdout)}, run.stdout


check("fn f<T: Read<u32>>(xs: [T])->u32 { T.load(xs, 7u32) }")
check("fn f<T: Read<u32>>(xs: [T])->u32 { T.load(xs, true) }", "E0301")
check("fn f<T: Read<u32>>(xs: [u32])->u32 { T.load(xs, 7u32) }", "E0301")
check("fn f<T: Read<u32>>(xs: [T])->bool { T.load(xs, 7u32) }", "E0301")
check("fn f<P, T: Read<P>>(xs: [T], p:P)->P { T.load(xs, p) }")
