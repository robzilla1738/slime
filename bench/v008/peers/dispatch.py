"""Validate matched native Dispatch kernels against independent integer answers."""
from argparse import ArgumentParser
import hashlib
import json
from pathlib import Path
import platform
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE.parent))
from oracle.dispatch import winner

PACKAGE = Path("packages/dispatch_score")
PEERS = HERE.relative_to(ROOT)
ORDER = ("slime", "rust", "rust", "slime")
FIXTURE_SHA256 = "2281001b26fab1328af8120ae96d4a0e147b7d45663a430998d5a2734328006e"


def corpus():
    # Force both tie orientations, a closed nearer point, full and empty
    # results, an actual winner with ID 0 and the maximum legal distance.
    tie = [(9, 2, 1, 1, 0), (0, 0, 1, 1, 0), (7, 1, 1, 1, 1), (1, 1, 1, 0, 0)]
    yield [], [(0, 0, 1)]
    for points in (tie, tie[::-1]):
        yield points, [(1, 1, 1), (1, 1, 0), (2, 1, 0)]
    yield [(2**32 - 1, 32767, 32767, 1, 0)], [(0, 0, 65535), (0, 0, 32767)]
    points = [(i, i * 129 % 32768, i * 31 % 32768, i % 5, int(i % 11 == 0))
              for i in range(100003)]
    queries = [(113 + 1877 * i, 101 + 167 * i, 1536 if i else 0) for i in range(16)]
    yield points, [queries[i % 16] for i in range(100)]


def fixture():
    lines, answers = [], []
    for points, queries in corpus():
        lines.append(f"{len(points)} {len(queries)}")
        lines.extend(" ".join(map(str, p)) for p in points)
        data = [dict(id=k, x=x, y=y, capacity=c, closed=bool(cl)) for k, x, y, c, cl in points]
        locations = {k: (x, y) for k, x, y, _, _ in points}
        lookup = {}
        for x, y, radius in queries:
            lines.append(f"{x} {y} {radius**2}")
            key = x, y, radius
            if key not in lookup:
                index = winner(data, dict(x=x, y=y, radius=radius))
                if index is None:
                    lookup[key] = (2**32 - 1, 0)
                else:
                    px, py = locations[index]
                    lookup[key] = ((px - x)**2 + (py - y)**2, index)
            answers.append(lookup[key])
    raw = ("\n".join(lines) + "\n").encode()
    if hashlib.sha256(raw).hexdigest() != FIXTURE_SHA256:
        raise ValueError("the reviewed inputs have changed")
    return raw, answers


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check(peer, rows, expected):
    for i, (answer, row) in enumerate(zip(expected, rows, strict=True)):
        if (not isinstance(row, list) or len(row) != 3 or not all(type(v) is int for v in row)
                or tuple(row[:2]) != answer or row[2] < 0):
            raise ValueError(f"{peer} query {i}: got {row}, expected {answer}")


def hashes(out, slime):
    sources = [PEERS / name for name in ("driver.c", "dispatch.rs", "dispatch.py")]
    sources.append(PEERS.parent / "oracle/dispatch.py")
    sources.extend(PACKAGE / name for name in ("src/lib.slime", "slime.toml", "slime.lock"))
    artifacts = ("driver.o", "rust.o", "libdispatch_score.a", "dispatch_score.h",
                 "slime", "rust", "inputs.txt")
    return {"compiler": digest(slime),
            **{p.as_posix(): digest(ROOT / p) for p in sources},
            **{"out/" + name: digest(out / name) for name in artifacts}}


def build_commands(out, slime):
    flags = ["-std=c11", "-Wall", "-Wextra", "-Werror", "-O3", "-I", str(out)]
    commands = [
        [slime, "build", PACKAGE, "--target", "c", "--lib",
         "--locked", "--offline", "--release", "--out", out],
        ["rustc", "--edition=2024", "--crate-type=lib", "-O", "--emit=obj", PEERS / "dispatch.rs",
         "-o", out / "rust.o"],
        ["clang", *flags, "-c", PEERS / "driver.c", "-o", out / "driver.o"],
    ]
    for name, obj in [("rust", "rust.o"), ("slime", "libdispatch_score.a")]:
        commands.append(["clang", out / "driver.o", out / obj, "-lm", "-o", out / name])
    return [list(map(str, cmd)) for cmd in commands]


def provenance(out, slime):
    return dict(scope="matched C ABI correctness only", platform=platform.platform(),
                commands=build_commands(Path("$OUT"), "$SLIME"),
                versions=[subprocess.check_output([tool, "--version"], text=True, timeout=15,
                                                  cwd=ROOT).strip() for tool in (slime, "rustc", "clang")],
                sha256=hashes(out, slime))


def unique(pairs):
    fields = dict(pairs)
    if len(fields) != len(pairs):
        raise ValueError("duplicate Dispatch report key")
    return fields


def audit(out, slime):
    """Check the pinned fixture, build evidence and answers without running either peer."""
    report = json.loads((out / "results.json").read_text(), object_pairs_hook=unique)
    for field, value in provenance(out, slime).items():
        if report.get(field) != value:
            raise ValueError(f"wrong or missing Dispatch {field}")
    raw, expected = fixture()
    if raw != (out / "inputs.txt").read_bytes():
        raise ValueError("wrong Dispatch points or queries")
    for pair, row in zip(expected, report["expected"], strict=True):
        if not isinstance(row, list) or not all(type(v) is int for v in row) or tuple(row) != pair:
            raise ValueError("wrong Dispatch reference")
    for peer, run in zip(ORDER, report["runs"], strict=True):
        if run["peer"] != peer:
            raise ValueError("wrong peer order")
        check(peer, run["distance_id_elapsed_ns"], expected)


def run(args):
    out, slime = args.out.resolve(), args.slime.resolve()
    out.mkdir(parents=True)
    for cmd in build_commands(out, slime):
        subprocess.run(cmd, check=True, timeout=180, cwd=ROOT)
    raw, expected = fixture()
    (out / "inputs.txt").write_bytes(raw)
    report = dict(**provenance(out, slime), expected=expected, runs=[])
    for peer in ORDER:
        output = subprocess.check_output([out / peer], input=raw, timeout=60)
        rows = [list(map(int, line.split())) for line in output.splitlines()]
        check(peer, rows, expected)
        report["runs"].append(dict(peer=peer, distance_id_elapsed_ns=rows))
    (out / "results.json").write_text(json.dumps(report, indent=2) + "\n")
    print(f"Matched {len(expected)} queries in each of four runs. No comparative speed verdict.")


if __name__ == "__main__":
    cli = ArgumentParser(description=__doc__)
    cli.add_argument("--slime", required=True, type=Path)
    cli.add_argument("--out", required=True, type=Path)
    cli.add_argument("--verify", action="store_true")
    args = cli.parse_args()
    if args.verify:
        audit(args.out.resolve(), args.slime.resolve())
        print("Dispatch peer results checked")
    else:
        run(args)
