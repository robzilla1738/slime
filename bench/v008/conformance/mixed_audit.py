"""Rebuild mixed conformance expectations from the pinned Slime files."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import struct


CORPUS = {
    2: "53272660eebb0431b898fbe9ef8131e2d156e75d97503bfb1274d9f7f442e0cc",
    24: "d4ac3e958862aa5c3e23060aaaadd81a56357e76fa498e9a2e278ee7d7aae667",
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def binary32(value):
    return struct.unpack(">f", struct.pack(">f", value))[0]


def predictions(source):
    gain, base = [
        struct.unpack(">f", int(word).to_bytes(4, "big"))[0]
        for word in re.findall(r"f32\.from_bits\((\d+)u32\)", source)
    ]
    tag = int(re.search(r"tag: x \+ (\d+)", source)[1])
    for x in (-7, 11, 29):
        product = x / gain if "/ original.gain" in source else x * gain
        total = binary32(base + binary32(product)) + (x + tag)
        yield "score", x, int.from_bytes(struct.pack(">f", total), "big", signed=True)

    prefix, suffix, alternate, tail = re.findall(r'\("([^"]+)"\)', source.split("fn caption")[1].split("@export")[0])
    repeat = int(re.search(r"0usize\.\.(\d+)usize", source)[1])
    for sign, middle in [(1, alternate), (-1, suffix)]:
        encoded = (prefix + middle * repeat + tail).encode()
        start = 0 if sign == 1 else -1
        yield "chunk", start, len(encoded)
        for i in range(0, len(encoded), 3):
            value = int.from_bytes(encoded[i:i + 3].ljust(3, b"\0"), "big")
            yield "chunk", start + sign * (1 + i), value


def audit(out, count, report):
    require(report["seed"] == 0x008F3201, "seed")
    require(report["compiler"] == sha256((out / "slime").read_bytes()).hexdigest(), "compiler")
    require(report["positive"] == report["refusals"] == len(report["records"]) == count, "source count")
    keys = []
    executions = 0
    for index, row in enumerate(report["records"]):
        name = f"mixed_{index}"
        require(row["name"] == name, name)
        source = (out / f"{name}.slime").read_bytes()
        invalid = (out / f"{name}_invalid.slime").read_bytes()
        require(invalid == source.replace(b"let mut edited", b"let edited"), name)
        pair = [sha256(data).hexdigest() for data in (source, invalid)]
        require(pair == [row["source"], row["invalid"]], name)
        keys.extend(pair)
        errors = [(d["severity"], d["code"], d["primary_span"]["start_line"]) for d in row["diagnostics"]]
        require(errors == [("error", "E0405", 12), ("error", "E0405", 13)], f"{name} diagnostics")
        expected = list(predictions(source.decode()))
        require(len(row["observations"]) == len(expected), f"{name} call count")
        for obs, (fn, x, value) in zip(row["observations"], expected):
            actual = {key: value for key in ("native", "wasm", "vm", "jit")}
            require(all(type(v) is int for v in [obs["x"], obs["expected"], *obs["actual"].values()]), name)
            require(obs == {"fn": fn, "x": x, "expected": value, "actual": actual}, f"{name} {fn}({x})")
            executions += 4
    require(report["backendExecutions"] == executions, "execution count")
    require(sha256("\n".join(keys).encode()).hexdigest() == report["corpus"] == CORPUS[count], "corpus")
    return executions


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--smoke", action="store_true")
    args = parser.parse_args()
    data = json.loads((args.output / "mixed.json").read_bytes())
    total = audit(args.output, 2 if args.smoke else 24, data)
    print(f"Verified {total} mixed backend executions")
