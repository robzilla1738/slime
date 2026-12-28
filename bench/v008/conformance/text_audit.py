"""Recompute the scalar encoding, equality bits and ownership diagnostics."""

import argparse
import hashlib
import json
import unicodedata
from pathlib import Path

INPUTS = (
    0,
    1,
    127,
    128,
    2047,
    2048,
    ord("中"),
    55295,
    55296,
    57343,
    57344,
    65535,
    65536,
    1114111,
    1114112,
    2147483647,
)
SUFFIXES = ("", "👩‍💻", "हिन्दी", "雨" * 24 + "🎵")


def predict(prefix, other, suffix, x):
    try:
        inserted = chr(x).encode("utf-8")
    except ValueError:  # chr rejects out-of-range values and UTF-8 rejects surrogates.
        inserted = b""
    full = prefix.encode() + inserted + suffix.encode()
    flags = [
        bool(inserted),
        full == (prefix + suffix).encode(),
        full == (other + suffix).encode(),
        full == (prefix + "中" + suffix).encode(),
    ]
    tag = sum(1 << i for i, enabled in enumerate(flags) if enabled)
    return int.from_bytes(bytes([tag, len(full)]) + inserted.ljust(4, b"\0"), "big")


def unique(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("duplicate UTF-8 observation field")
    return result


def audit_range(folder, record, prefix, other, suffix):
    count = 0x110001
    assert (folder / "range.c").read_bytes() == Path(__file__).with_name("text_range.c").read_bytes()
    data = {name: (folder / (name + ".bin")).read_bytes() for name in ("native", "wasm")}
    assert record == dict(count=count, **{k: hashlib.sha256(v).hexdigest() for k, v in data.items()})
    for values in data.values():
        assert len(values) == count * 8
    for x in range(count):
        expected = predict(prefix, other, suffix, x).to_bytes(8, "big")
        for backend, values in data.items():
            if values[8*x : 8*x+8] != expected:
                raise ValueError(f"{backend} UTF-8 result at U+{x:04X}")
    return count * len(data)


def audit(folder):
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    report = json.loads((folder / "text.json").read_bytes(), object_pairs_hook=unique)
    assert report["compiler"] == hashlib.sha256((folder / "slime").read_bytes()).hexdigest()
    template = Path(__file__).with_name("text.slime.in").read_text()
    checks = swept = 0
    for i, (suffix, record) in enumerate(zip(SUFFIXES, report["records"], strict=True)):
        name = f"text_{i}"
        assert record["name"] == name
        forms = ["NFC", "NFD"]
        prefix = unicodedata.normalize(forms[i % 2], "é")
        other = unicodedata.normalize(forms[1 - i % 2], "é")
        source = (
            template.replace("PREFIX", prefix)
            .replace("OTHER", other)
            .replace("SUFFIX", suffix)
            .replace("LEFT", str(len(prefix.encode())))
            .replace("RIGHT", str(len(suffix.encode())))
        )
        moved = source.replace("result.as_str()", "value.as_str()")
        for field, text, stem in [("source", source, name), ("moved", moved, name + "_moved")]:
            assert (folder / f"{stem}.slime").read_bytes() == text.encode()
            assert record[field] == hashlib.sha256(text.encode()).hexdigest()
        (diagnostic,) = record["diagnostics"]
        span = diagnostic["primary_span"]
        assert (diagnostic["severity"], diagnostic["code"]) == ("error", "E0407")
        assert (span["start_line"], span["start_col"], span["file"]) == (11, 16, name + "_moved.slime")
        assert moved.encode()[span["start_byte"] : span["end_byte"]] == b"value"
        driver = [
            f'#include "{name}.h"',
            "#include <stdio.h>",
            "int main(void) {",
            *(f'  printf("%lld\\n", (long long)scalar({x}));' for x in INPUTS),
            "  return 0;",
            "}",
            "",
        ]
        assert (folder / name / "check.c").read_bytes() == "\n".join(driver).encode()
        for x, row in zip(INPUTS, record["observations"], strict=True):
            assert type(row["x"]) is int and row["x"] == x
            actual = row["actual"]
            assert set(actual) == {"native", "wasm", "vm", "jit"}
            expected = predict(prefix, other, suffix, x)
            for backend, value in actual.items():
                assert type(value) is int and value == expected, (name, x, backend, expected, value)
                checks += 1
        if i == 3:
            swept = audit_range(folder / name, record["range"], prefix, other, suffix)
    assert report["backendExecutions"] == checks == 256
    assert swept == 2 * 0x110001
    return checks + swept


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    print(audit(parser.parse_args().folder), "UTF-8 backend observations verified")
