"""Generate matched parallel and channel checks for VM, JIT, release native and Wasm."""

import argparse
import json
import re
import subprocess
from hashlib import sha256
from pathlib import Path


def parameters(i):
    return dict(index=i, start=i % 7, width=1 + i * 17 % 113, step=1 + i * 7 % 23,
                a=100 + i, b=400 + 3 * i, delayed=900 + 13 * i)


def function(index, start, width, step, a, b, delayed, parked):
    # The VM cannot park a task. Use a bounded queue and join before
    # receiving in the common program. Exercise the actual wait separately.
    producer = f"""    let ch: Chan<u64> = Chan.bounded(1usize)
    match ch.recv_state() {{
        RecvState.Empty => (),
        _ => {{ return -1i32 }},
    }}
    tasks {{
        spawn {{
            assert ch.send({delayed}u64)
            ch.close()
        }}
    }}
    let delivery = match ch.recv_state() {{ RecvState.Item(v) => v, _ => 0u64 }}"""
    if parked:
        producer = f"""    let ch: Chan<u64> = Chan.rendezvous()
    let ready: Chan<u64> = Chan.rendezvous()
    let value = AtomicU64.new(0u64)
    tasks {{
        spawn {{
            match ch.recv_state() {{
                RecvState.Empty => (),
                _ => {{ assert false }},
            }}
            match ready.send_wait(1u64, 18446744073709551615u64) {{
                SendWaitResult.Ok => (),
                _ => {{ assert false }},
            }}
            match ch.recv_wait(18446744073709551615u64) {{
                RecvWaitResult.Item(v) => {{ let _ = value.fetch_add(v) }},
                _ => {{ assert false }},
            }}
        }}
        spawn {{
            match ready.recv_wait(18446744073709551615u64) {{
                RecvWaitResult.Item(token) => {{ assert token == 1u64 }},
                _ => {{ assert false }},
            }}
            match ch.send_wait({delayed}u64, 18446744073709551615u64) {{
                SendWaitResult.Ok => (),
                _ => {{ assert false }},
            }}
            ch.close()
        }}
    }}
    ready.close()
    let delivery = value.load()"""
    return f"""fn probe_{index}() -> i32 {{
    let count = AtomicU64.new(0u64)
    par for i in {start}usize..{start + width}usize {{ let _ = count.fetch_add({step}u64) }}
    par for j in {start}usize..{start}usize {{ let _ = count.fetch_add(1000000u64) }}
{producer}
    match ch.recv_state() {{
        RecvState.Closed => (),
        _ => {{ return -2i32 }},
    }}
    let fifo: Chan<i32> = Chan.bounded(2usize)
    assert fifo.send({a}i32)
    assert fifo.send({b}i32)
    fifo.close()
    let first = match fifo.recv_state() {{ RecvState.Item(v) => v, _ => -3i32 }}
    let second = match fifo.recv_state() {{ RecvState.Item(v) => v, _ => -4i32 }}
    match fifo.recv_state() {{
        RecvState.Closed => 1000i32 * first + second + delivery.to_i32() + count.load().to_i32(),
        _ => -5i32,
    }}
}}

"""


def source(cases, parked):
    functions = "".join(function(**case, parked=parked) for case in cases)
    calls = "".join(f"    println(probe_{case['index']}())\n" for case in cases)
    return functions + "fn main() {\n" + calls + "}\n"


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def execute(out, name, command, runs, expected):
    stdout = out / f"{name}.stdout"
    stderr = out / f"{name}.stderr"
    with stdout.open("xb") as output, stderr.open("xb") as errors:
        proc = subprocess.run(command, cwd=out, timeout=120, stdout=output, stderr=errors)
    runs[name] = dict(exit_code=proc.returncode, stdout_sha256=digest(stdout), stderr_sha256=digest(stderr))
    refusal = name in ("parked-vm", "parked-web-build")
    assert proc.returncode == int(refusal), (name, proc.returncode, stderr.read_text()[-2000:])
    if refusal:
        assert not stdout.read_bytes() and re.search(r"\[E0426\].*parked-task", stderr.read_text()), stderr
    elif expected is not None:
        assert stdout.read_bytes() == expected, (name, stdout, stdout.read_bytes()[:100])


def run(slime, out, smoke):
    out.mkdir(parents=True)
    cases = [parameters(i) for i in range(4 if smoke else 64)]
    expected = "".join(
        f"{c['a'] * 1000 + c['b'] + c['delayed'] + c['step'] * c['width']}\n" for c in cases
    ).encode()
    runs = {}
    report = dict(schema="slime-channel-conformance/1", smoke=smoke, compiler_sha256=digest(slime),
                  cases=cases, runs=runs)
    for parked in (False, True):
        name = "parked" if parked else "channels"
        prefix = "parked-" if parked else ""
        key = "parked_" if parked else ""
        path = out / f"{name}.slime"
        path.write_text(source(cases, parked))
        report[key + "source_sha256"] = digest(path)
        for backend in ("vm", "jit"):
            args = [slime, "run", path, "--no-record", "--backend", backend]
            if parked and backend == "vm":
                args.append("--json")
            execute(out, prefix + backend, args, runs, expected)
        directory = out / (prefix + "native")
        execute(out, prefix + "build", [slime, "build", path, "--backend", "native", "--release",
                                       "-o", directory], runs, None)
        binary = directory / name
        report[key + "native_sha256"] = digest(binary)
        execute(out, prefix + "native", [binary], runs, expected)
        assert report[key + "source_sha256"] == digest(path)
        # The portable library exports the same probes without console I/O.
        library = out / f"web-{name}.slime"
        body = path.read_text().split("fn main()")[0]
        library.write_text(re.sub(r'fn (probe_\d+)\(', r'@export("\1")\npub fn \1(', body))
        report[key + "web_source_sha256"] = digest(library)
        web = out / library.stem
        execute(out, prefix + "web-build", [slime, "build", library, "--target", "web", "--lib",
                                            "--release", "--out", web], runs, None)
        assert digest(library) == report[key + "web_source_sha256"]
        wasm = web / (library.stem.replace("-", "_") + ".wasm")
        if parked:
            assert not wasm.exists()
        else:
            report["wasm_sha256"] = digest(wasm)
            runner = Path(__file__).with_name("channels.mjs").resolve()
            execute(out, "wasm", ["node", runner, wasm, str(len(cases))], runs, expected)
            assert digest(wasm) == report["wasm_sha256"]
    assert report["compiler_sha256"] == digest(slime)
    (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(f"Passed {len(cases)} channel cases across six executions and explicit VM and Wasm refusals.")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--smoke", action="store_true")
    args = parser.parse_args()
    run(args.slime.resolve(), args.out.resolve(), args.smoke)
