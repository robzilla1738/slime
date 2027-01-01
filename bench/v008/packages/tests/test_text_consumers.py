"""Call public text APIs in fresh packages using independent seeded oracles."""
import fnmatch
import json
import os
from pathlib import Path
import random
import re
import subprocess
import tempfile
import textwrap
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {
    "suffix_array": "suffixes",
    "palindrome": "longest",
    "least_rotation": "minimum",
    "lcs_sequence": "common_length",
    "byte_glob": "matches",
    "utf8_scan": "offsets",
    "word_wrap": "wrap",
    "line_index": "starts, line_at",
    "tab_expand": "expand",
    "newline_codec": "normalize",
}


def literal(seq, ty="u8"):
    return "[" + ", ".join(f"{v}{ty}" for v in seq) + "]"


def oracle(name, n, rng):
    raw = bytes(rng.choice(b"ababaac db") for _ in range(n))
    src = f"let src = {literal(raw)}"
    if name == "suffix_array":
        expected = sorted(range(n), key=lambda i: raw[i:])
        return src, f"let mut order = [0usize; {n}]\nlet mut rank = [0usize; {n}]\nlet mut temp = [0usize; {n}]\nsuffixes(src, mut order, mut rank, mut temp)?\n" + compare("order", expected, "usize")
    if name == "palindrome":
        size, start = max((j-i, -i) for i in range(n) for j in range(i+1,n+1)
                          if raw[i:j] == raw[i:j][::-1])
        return src, f"let mut scratch = [0usize; {n}]\nlet (begin, length) = longest(src, mut scratch)?\nassert begin == {-start}usize && length == {size}usize"
    if name == "least_rotation":
        start = min(range(n), key=lambda i: raw[i:]+raw[:i])
        return src, f"assert minimum(src) == {start}usize"
    if name == "lcs_sequence":
        other = raw[::-1]
        dp = [[0]*(n+1) for _ in range(n+1)]
        for i,x in enumerate(raw):
            for j,y in enumerate(other):
                dp[i+1][j+1] = dp[i][j]+1 if x == y else max(dp[i][j+1], dp[i+1][j])
        return src, f"let mut row = [0usize; {n+1}]\nassert common_length(src, {literal(other)}, mut row)? == {dp[n][n]}usize"
    if name == "byte_glob":
        patterns = [b"*"+raw[1:]+b"*", raw+b"?", b"**?", b"*z*",
                    bytes(rng.choice(b"*?ab") for _ in range(n))]
        return src, "\n".join(f"assert matches(src, {literal(p)}) == {str(fnmatch.fnmatchcase(raw,p)).lower()}" for p in patterns)
    if name == "utf8_scan":
        chars = [rng.choice("A\0éλ中🎯") for _ in range(n)]
        raw = "".join(chars).encode()
        expected = [i for i,b in enumerate(raw) if b & 0xc0 != 0x80]
        return f"let src = {literal(raw)}", f"let mut out = [0usize; {n}]\nassert offsets(src, mut out)? == {n}usize\n" + compare("out", expected, "usize")
    if name == "line_index":
        raw = bytes(rng.choice(b"a\n\rb") for _ in range(n))
        expected = [0] + [m.end() for m in re.finditer(rb"\r\n|[\r\n]", raw)]
        return f"let src = {literal(raw)}", f"let mut out = [0usize; {len(expected)}]\nassert starts(src, mut out)? == {len(expected)}usize\n" + compare("out", expected, "usize") + f"\nassert line_at(out, {n}usize)? == {len(expected)-1}usize"
    if name == "word_wrap":
        words = [rng.choice(["a", "by", "ccc", "dove", "water"]) for _ in range(n)]
        raw = " ".join(words).encode()
        expected = textwrap.fill(raw.decode(), width=8).encode()
        call = "wrap(src, 8usize, mut out)"
    elif name == "tab_expand":
        raw = bytes(rng.choice(b"a\n\rb\t") for _ in range(n))
        expected = raw.expandtabs(5)
        call = "expand(src, 5usize, mut out)"
    else:
        raw = bytes(rng.choice(b"a\n\rb") for _ in range(n))
        expected = re.sub(rb"\r\n|[\r\n]", b"\r\n", raw)
        call = "normalize(src, true, mut out)"
    return f"let src = {literal(raw)}", f"let mut out = [0u8; {len(expected)}]\nassert {call}? == {len(expected)}usize\n" + compare("out", expected, "u8")


def compare(var, seq, ty):
    return f"let expected = {literal(seq,ty)}\nfor i in 0usize..expected.len() {{ assert {var}[i] == expected[i] }}"


def cases(name):
    rng = random.Random(91074)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in (1, 2, 3, 6, 15, 31, 79):
        src, checks = oracle(name, n, rng)
        text.extend([f'test "input {n}" {{', src, checks, '}'])
    return "\n".join(text)


class TextClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "text_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
                    f'[dependencies]\n{name} = {{ path = "{package}" }}\n')
                self.assertTrue((package / "slime.toml").is_file(), name)
                example = (package / "README.md").read_text().split("```slime\n",1)[1].split("```",1)[0]
                inputs = [(example, 1)]
                if name in LIBS:
                    inputs.append((cases(name), 7))
                for code, count in inputs:
                    (root / "src/main.slime").write_text(code)
                    result = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                            cwd=root, text=True, capture_output=True, timeout=45)
                    self.assertEqual(result.returncode, 0, result.stderr+result.stdout)
                    report = json.loads(result.stdout)
                    self.assertEqual((report["executed"], report["passed"]), (count, count))


if __name__ == "__main__":
    unittest.main()
