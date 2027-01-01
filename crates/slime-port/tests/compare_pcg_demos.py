"""Compare complete pcg-c-basic applications, including the real native argv boundary."""
import difflib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile


ARGS = [[], ["0"], ["1"], ["  +3tail"], ["-7"], ["no-digits"]]


def run(*cmd):
    return subprocess.check_output(cmd, timeout=45, text=True)


def same(label, expected, actual):
    if actual != expected:
        delta = difflib.unified_diff(expected.splitlines(), actual.splitlines())
        raise AssertionError(f"{label}\n" + "\n".join(delta)[:1800])


def check_random(output):
    assert output.count("Round ") == 1, output
    coins = output.split("Coins: ")[1].splitlines()[0]
    assert re.fullmatch("[HT]{65}", coins), coins
    rolls = output.split("Rolls:")[1].splitlines()[0].split()
    assert len(rolls) == 33 and set(rolls) <= set("123456"), rolls
    cards = output.split("Cards:")[1].split()
    deck = {f"{n}{s}" for n in "A23456789TJQK" for s in "hcds"}
    assert len(cards) == 52 and set(cards) == deck, cards


def compare(source, port, slime):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        out = root / "out"
        strict = json.loads(run(port, "pkg", "c", source, "-o", root / "strict", "--json"))
        assert strict["diag_counts"]["M_C_ADDR_OF"] >= 3, strict
        report = json.loads(run(port, "pkg", "c", source, "-o", out, "--json",
                                "--c-opaque-addresses"))
        assert report["files_total"] == 4 and report["parse_errors"] == 0, report
        assert report["prod_fns_total"] == report["prod_fns_clean"] == 12, report
        assert not report["diag_counts"] and not report["uses_trusted"], report
        assert report["comments_emitted"] == report["comments_total"] == 170, report
        run(slime, "check", out, "--offline")
        demos = sorted(source.glob("*-demo.c"))
        assert len(demos) == 3
        expected = []
        imports = []
        calls = []
        random_calls = []
        for path in demos:
            name = path.stem.replace("-", "_")
            oracle = root / f"oracle_{name}"
            subprocess.run(["clang", "-std=c11", source / "pcg_basic.c", path,
                            "-o", oracle], check=True)
            target = root / f"build_{name}"
            run(slime, "build", out / "bin" / name, "--offline",
                "--target", "native", "--out", target)
            binary = target / name
            imports.append(f'use {report["package"]}.{name}.c_entry as {name}_entry')
            for args in ARGS:
                text = run(oracle, *args)
                same(f"{name} {args}", text, run(binary, *args))
                expected.append(text)
                calls.append("    {\n        let mut args: Vec<String> = Vec.new()")
                for value in [name, *args]:
                    calls.append(f"        args.push(String.from({json.dumps(value)}))")
                calls.append(f"        assert {name}_entry(args.as_slice(), 4096u64) == 0i32\n    }}")
            random_calls.extend([
                '    println("BEGIN-RANDOM-TRIAL")',
                '    {',
                '        let args = [String.from("run"), String.from("-r"), String.from("1")]',
                f'        assert {name}_entry(args, 4096u64) == 0i32',
                '    }',
            ])
            check_random(run(oracle, "-r", "1"))
            first, second = (run(binary, "-r", "1") for _ in range(2))
            check_random(first)
            check_random(second)
            assert first != second, name
            print(name, "native stdout matches Clang, -r yields fresh valid rounds")
        # VM and JIT run inside the Slime CLI process. Inject the same argv
        # vectors into the generated process entry instead of using CLI flags.
        (root / "src").mkdir()
        (root / "slime.toml").write_text(
            '[package]\nname = "demo_driver"\nversion = "1.0.0"\nedition = "0.5"\n'
            '[[bin]]\nname = "driver"\npath = "src/main.slime"\n[dependencies]\n'
            f'{report["package"]} = {{ path = "out", capabilities = ["Console", "Clock", "Process"] }}\n'
        )
        (root / "src/main.slime").write_text("\n".join(
            imports + ["pub fn main() uses { Clock, Console } {"] + calls + random_calls + ["}\n"]))
        for backend in ["vm", "jit"]:
            actual = run(slime, "run", root, "--backend", backend, "--no-record")
            deterministic, *trials = actual.split("BEGIN-RANDOM-TRIAL\n")
            same(backend, "".join(expected), deterministic)
            assert len(trials) == 3, backend
            for output in trials:
                check_random(output)
            print(backend, len(expected), "argv vectors,", len(deterministic), "bytes match Clang")


if __name__ == "__main__":
    compare(*map(Path, sys.argv[1:]))
