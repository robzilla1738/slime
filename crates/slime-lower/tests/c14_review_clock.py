"""Check a captured M02 C harness against strict Windows and native headers."""
from pathlib import Path
import subprocess
import sys


def run(*cmd):
    return subprocess.run(cmd, check=True, text=True, capture_output=True).stdout


before, after, sysroot, output = map(Path, sys.argv[1:])
output.mkdir(exist_ok=True, parents=True)
captured = after.read_text()
assert captured.count("if (!near(") == 150
assert captured.count("i < 20000") == 2
source = Path(__file__).with_name("m02_fifty_backend_parity.rs").read_text()
clock = source.split("static double now_ns(void) {{", 1)[1].split("int main", 1)[0]
assert clock.format() in captured
native = ["clang", "-E", "-P", "-std=c11"]
assert run(*native, before).split() == run(*native, after).split()
cross = [
    "clang", "-target", "x86_64-w64-windows-gnu", f"--sysroot={sysroot}",
    "-std=c11", "-O3", "-D_STRICT_STDC", "-c",
]
red = subprocess.run([*cross, before, "-o", output / "old.o"], capture_output=True)
assert red.returncode != 0 and b"CLOCK_MONOTONIC" in red.stderr
obj = output / "strict.obj"
run(*cross, after, "-o", obj)
symbols = run("llvm-nm", "--undefined-only", obj)
assert "clock_gettime" not in symbols
for call in ("QueryPerformanceCounter", "QueryPerformanceFrequency"):
    assert call in symbols, symbols
print("Original host translation unit unchanged. Strict Windows clock imports verified.")
