"""Compare guarded programs using the repository's original measurement functions."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import random
from statistics import median

from ci_perf_guard import measure_check_ms, measure_release_build


def measure(root, name, fixture, run):
    binary = root / "target/release/slime"
    target = fixture if name == "hello" else root / fixture
    check_ms = measure_check_ms(binary, target)
    build_ms, cache, size = measure_release_build(
        binary, target, run / "out", run / "cache", "size" if name == "hello" else None
    )
    return dict(check_ms=check_ms, build_ms=build_ms, binary_bytes=size, cache_bytes=cache)


def compare(reference, out, pairs):
    if pairs <= 0 or pairs % 2:
        raise ValueError("balanced ordering needs a positive even number of pairs")
    out.mkdir(parents=True)
    roots = {"reference": reference.resolve(), "candidate": Path.cwd()}
    hello = out.resolve() / "hello.slime"
    hello.write_text("pub fn main() -> i32 { 0 }\n", encoding="utf-8")
    inputs = dict(hello=hello, dispatch="apps/dispatch/server/dispatch.slime",
                  shop="apps/slime_shop/server/main.slime",
                  order="apps/order_service/slime_native/src/main.slime")
    sizes = []
    for side, root in roots.items():
        data = (root / "target/release/slime").read_bytes()
        sizes.append(len(data))
        print(json.dumps(dict(side=side, compiler_bytes=len(data),
                              compiler_sha256=sha256(data).hexdigest())), flush=True)
    passed = sizes[1] * 100 <= sizes[0] * 101
    print(json.dumps(dict(target="compiler", metric="binary_bytes", reference=sizes[0],
                          candidate=sizes[1], cap_percent=101,
                          passed=passed)), flush=True)
    order = [list(roots)[i % 2] for i in range(pairs)]
    random.Random(10).shuffle(order)
    by_name = {name: {side: [] for side in roots} for name in inputs}
    for pair, first in enumerate(order):
        for side in sorted(roots, key=lambda k: k != first):
            for name, fixture in inputs.items():
                run = out / str(pair) / side / name
                try:
                    record = measure(roots[side], name, fixture, run)
                except RuntimeError as error:
                    record = {"error": str(error).replace(str(Path.cwd()), ".")}
                by_name[name][side].append(record)
                print(json.dumps(dict(pair=pair, side=side, name=name, **record)), flush=True)
    for name, rows in by_name.items():
        if any("error" in row for group in rows.values() for row in group):
            passed = False
            print(json.dumps(dict(target=name, complete=False)))
            continue
        for key in ("check_ms", "build_ms", "binary_bytes", "cache_bytes"):
            summary = median if key.endswith("_ms") else max
            ref, candidate = (summary(row[key] for row in group) for group in rows.values())
            cap = 102 if key.endswith("_ms") else 101 if key == "binary_bytes" else 115
            within_cap = candidate * 100 <= cap * ref
            passed = passed and within_cap
            print(json.dumps(dict(target=name, metric=key, reference=ref, candidate=candidate,
                                  cap_percent=cap, passed=within_cap)))
    return passed


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("reference", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--pairs", type=int, default=10)
    args = parser.parse_args()
    raise SystemExit(0 if compare(args.reference, args.out, args.pairs) else 1)
