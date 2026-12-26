"""Measure complete 'slime check' processes on identical generated view and transfer histories."""
import argparse
import hashlib
import itertools
import json
import os
from pathlib import Path
import platform
import statistics
import sys
import tempfile
import time


WORKLOADS = {
    "string": ("String", "as_str"),
    "array": ("[i32; 4]", "as_slice"),
    "vector": ("Vec<i32>", "as_slice"),
}


def program(count, reassign, workload):
    ty, method = WORKLOADS[workload]
    lines = [f"fn measure(a: {ty}, b: {ty}, flag: bool) -> bool {{"]
    for i in range(count):
        lines.append(f"let mut v{i} = a.{method}()")
        if reassign:
            lines.append(f"if flag {{ v{i} = b.{method}() }}")
            lines.append(f"let _ = v{i}.len()")
        else:
            lines.append(f"if flag {{ let _ = v{i}.len() }}")
    return "\n".join([*lines, "flag", "}\n"])


def generic_program(count, send):
    body = "let _ = ch.send(x)" if send else ""
    lines = [
        f"fn write<T>(ch: Chan<T>, x: T) {{ {body} }}",
        "fn relay<U>(ch: Chan<U>, x: U) { write(ch, x) }",
        "fn run(ch: Chan<u64>) {",
    ]
    lines.extend(f"relay(ch, {i}u64)" for i in range(count))
    return "\n".join([*lines, "}", ""])


def run(compiler, source, output):
    with output.open("wb") as stdout:
        start = time.perf_counter_ns()
        pid = os.posix_spawn(compiler, [compiler, "check", str(source), "--json"], os.environ,
                             file_actions=[(os.POSIX_SPAWN_DUP2, stdout.fileno(), 1)])
        _, status, usage = os.wait4(pid, 0)
        elapsed = time.perf_counter_ns() - start
    if status or json.loads(output.read_bytes()) != []:
        raise RuntimeError(f"{compiler}: {status} {output.read_text()}")
    scale = 1 if sys.platform == "darwin" else 1024
    return {"ns": elapsed, "rss_bytes": usage.ru_maxrss * scale}


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def measure(compilers, workload):
    if not 1 <= len(compilers) <= 3:
        raise SystemExit("supply one to three compiler paths")
    hashes = list(map(digest, compilers))
    if len(set(hashes)) != len(hashes):
        raise SystemExit("supply distinct compiler binaries")
    orders = list(itertools.permutations(range(len(compilers))))
    report = {"platform": platform.platform(), "workload": workload, "compilers": hashes, "groups": []}
    with tempfile.TemporaryDirectory() as directory:
        source = Path(directory) / "views.slime"
        output = Path(directory) / "diagnostics.json"
        for count, active in itertools.product([200, 1200], [False, True]):
            if workload == "generic":
                case = {"calls": count, "send": active}
                source.write_text(generic_program(count, active))
            else:
                case = {"slots": count, "reassign": active}
                source.write_text(program(count, active, workload))
            for compiler in compilers:
                run(compiler, source, output)
            samples = []
            for order in orders * (6 // len(orders)):
                for index in order:
                    samples.append({"compiler": index, **run(compilers[index], source, output)})
            medians = []
            for index in range(len(compilers)):
                medians.append({key: statistics.median(s[key] for s in samples if s["compiler"] == index)
                                for key in ["ns", "rss_bytes"]})
            report["groups"].append({**case, "source": digest(source),
                                     "samples": samples, "medians": medians})
    if hashes != list(map(digest, compilers)):
        raise RuntimeError("compiler changed during measurement")
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workload", choices=[*WORKLOADS, "generic"], default="string")
    parser.add_argument("compilers", nargs="+")
    args = parser.parse_args()
    print(json.dumps(measure(args.compilers, args.workload), indent=2))
