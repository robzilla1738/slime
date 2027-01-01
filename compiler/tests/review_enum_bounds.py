"""Check type boundaries at a named constructor and its matching arm."""
from pathlib import Path
import os
import subprocess
import sys
import tempfile


def check(compilers):
    assert len(compilers) == 2
    with tempfile.TemporaryDirectory(dir="target") as root:
        src = Path(root) / "cell.slime"
        for literal, pattern, valid in [
            ("255u8", "255u8", True),
            ("256u8", "0u8", False),
            ("123u8", "256u8", False),
            ("true", "0u8", False),
        ]:
            src.write_text(f'''
enum Event {{ Key {{ code: u8 }}, Skip }}
fn main() {{
    let v: Event = Event.Key {{ code: {literal} }}
    match v {{
        .Key {{ code: {pattern} }} => println(1i32),
        _ => println(0i32),
    }}
}}
''')
            for compiler in compilers:
                p = subprocess.run([compiler, "check", src], capture_output=True, text=True,
                                   env={**os.environ, "SLIME_GRANT_FS_ROOT": os.getcwd()})
                if not valid:
                    expected = "E0301" if literal == "true" else "E0319"
                    assert expected in p.stderr + p.stdout
                assert (p.returncode == 0) == valid


if __name__ == "__main__":
    check(sys.argv[1:])
