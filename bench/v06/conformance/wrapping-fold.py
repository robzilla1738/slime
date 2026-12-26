"""Differential test of loop-carried wrapping arithmetic against Python integers."""
import ctypes
import hashlib
import json
from pathlib import Path
import platform
import subprocess
import sys
import tempfile

MASK = (1 << 32) - 1
INPUTS = [0, 1, MASK, 1 << 31, MASK >> 1, 0x10402080, 0xdeadbeef]
TRIPS = [0, 1, 2, 19, 131]
CASES = ["plain", "observed", "self", "change", "branch", "exit", "second"]


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def function(name, kind, count, factor):
    lines = [f"@export\npub fn {name}(s: u32, a: u32, b: u32, n: u32) -> u32 {{",
             "let mut x = s", "let mut y = a", "for i in 0u32..n {"]
    for j in range(count):
        input_name = ["a", "b", "i", "s"][j % 4]
        if j == count // 2:
            if kind == "self":
                input_name = "x"
            elif kind == "observed":
                lines.append("y = y ^ x")
            elif kind == "change":
                lines.append("y = y.wrapping_add(b)")
                input_name = "y"
            elif kind == "branch":
                lines.append("if x < b { x = x ^ a }")
            elif kind == "exit":
                lines.append("if x < a { return x }")
        if kind == "second":
            lines.append(f"y = y.wrapping_mul({factor}u32).wrapping_add(b)")
            input_name = "y"
        lines.append(f"x = x.wrapping_mul({factor}u32).wrapping_add({input_name})")
    lines.extend(["}", "x ^ y" if kind in ("second", "observed") else "x", "}"])
    return "\n".join(lines)


def reference(kind, count, factor, seed, a, b, n):
    x, y = seed, a
    for i in range(n):
        for j in range(count):
            value = (a, b, i, seed)[j % 4]
            if j == count // 2:
                if kind == "self":
                    value = x
                if kind == "observed":
                    y ^= x
                if kind == "change":
                    y = (y + b) & MASK
                    value = y
                if kind == "branch" and x < b:
                    x ^= a
                if kind == "exit" and x < a:
                    return x
            if kind == "second":
                y = (y * factor + b) & MASK
                value = y
            x = (x * factor + value) & MASK
    return x ^ y if kind in ("second", "observed") else x


def main(binary, target):
    cases = [(kind, count, factor) for kind in CASES for count in (3, 5, 9)
             for factor in (0, 1, 7, 31, 65536, MASK)]
    with tempfile.TemporaryDirectory() as tmp:
        d = Path(tmp)
        source = d / "chains.slime"
        source.write_text("\n\n".join(function(f"fold{i}", *case) for i, case in enumerate(cases)))
        opts = ["--target", "c", "--release", "--lib", "--emit-llvm"]
        if platform.system() == "Darwin" and platform.machine() == "arm64":
            opts += ["--target-cpu", "apple-m1"]
        subprocess.run([binary, "build", source, *opts, "--out", d], check=True, stdout=subprocess.DEVNULL)
        obj = d / "libchains.o"
        subprocess.run(["cc", "-shared", obj, "-o", d / "test.so"], check=True)
        lib = ctypes.CDLL(str(d / "test.so"))
        output = hashlib.sha256()
        rows = 0
        for idx, case in enumerate(cases):
            fn = getattr(lib, f"fold{idx}")
            fn.argtypes = [ctypes.c_uint32] * 4
            fn.restype = ctypes.c_uint32
            for seed in INPUTS:
                for k, a in enumerate(INPUTS):
                    b = INPUTS[(k + 3) % len(INPUTS)]
                    for n in TRIPS:
                        args = seed, a, b, n
                        expected = reference(*case, *args)
                        actual = fn(*args)
                        if actual != expected:
                            raise ValueError((case, args, expected, actual))
                        output.update(actual.to_bytes(4, "little"))
                        rows += 1
        print(json.dumps(dict(driver=sha(Path(__file__)), compiler=sha(binary), flags=opts,
                              source=sha(source), object=sha(obj), bytes=obj.stat().st_size,
                              ir=sha(d / "chains.ll"), functions=len(cases), results=rows,
                              digest=output.hexdigest(), machine=target), indent=2))


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(), platform.machine())
