"""R09 independent scheduler checks for the compiler's supported targets."""
from pathlib import Path
import os
import subprocess
import sys
import tempfile


def run(args, workers=1, timeout=12):
    return subprocess.run(
        args, capture_output=True, timeout=timeout,
        env=dict(os.environ, SLIME_TASK_WORKERS=str(workers)),
    )


def check(cli, work):
    sources = Path(__file__).parent
    cases = {name: sources / f"{name}.slime" for name in ("active", "rolling", "failure", "pair")}
    rolling = cases["rolling"].read_text()
    cases["blocked"] = work / "blocked.slime"
    cases["blocked"].write_text(rolling.replace("max: 2u32", "max: 1u32"))
    cases["reverse"] = work / "reverse.slime"
    cases["reverse"].write_text(cases["failure"].read_text().replace(
        "println(a[pending.load().to_u32()])",
        "println(1u64 / (pending.load() - 2u64))",
    ))

    def build(target, source):
        result = run([cli, "build", source, "--target", target, "--out", work], timeout=90)
        assert result.returncode == 0, result

    build("web", cases["active"])
    node = """
    import fs from 'node:fs';
    const bytes = fs.readFileSync(process.argv[1]);
    const {instance} = await WebAssembly.instantiate(bytes, {env:{__slime_print_str(){}}});
    if (instance.exports.exercise() !== 42) throw new Error('Wasm lost work');
    """
    wasm = run(["node", "--input-type=module", "-e", node, work / "active.wasm"])
    assert wasm.returncode == 0, wasm
    vm = run([cli, "run", cases["active"], "--backend", "vm", "--no-record"])
    assert vm.returncode == 0 and vm.stdout == b"42\n", vm
    print("PASS active, VM and Wasm")
    for name, source in cases.items():
        build("native", source)
        for backend in ("jit", "native"):
            cmd = [work / name] if backend == "native" else [
                cli, "run", source, "--backend", backend, "--no-record",
            ]
            worker_counts = (2, 4) if name == "pair" else (1, 2, 4)
            for workers in worker_counts:
                for repeat in range(4):
                    result = run(cmd, workers)
                    if name in ("active", "rolling", "pair"):
                        assert result.returncode == 0 and result.stdout == b"42\n", result
                        continue
                    assert result.returncode == (105 if backend == "native" else 1), result
                    assert not result.stdout and b"Panic (5)" in result.stderr, result
                    if name == "blocked":
                        assert b"task #" in result.stderr and b"recv_wait" in result.stderr, result
                    else:
                        assert b"deadlock" not in result.stderr, result
                        if backend == "jit":
                            cause = b"OutOfBounds (3)" if name == "failure" else b"DivideByZero (2)"
                            assert cause in result.stderr, result
            print(f"PASS {name}, {backend}, {worker_counts} workers x4", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="r09-review-") as directory:
        check(Path(sys.argv[1]).resolve(), Path(directory))
