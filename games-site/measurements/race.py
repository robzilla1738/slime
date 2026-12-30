"""Races Slime's benchmark programs against their Rust twins and writes race.json.

Run from a checkout of the Slime repository with the compiler built:
    python3 race.py /path/to/slime
Both sides live in bench/slime and bench/rust and are timed by bench/harness.c.
Rust gets cargo's release defaults (no overflow checks) plus one codegen unit.
Slime gets --release. Both target plain x86-64.
"""
import json, os, random, statistics as st, subprocess, sys, tempfile
repo = os.path.abspath(sys.argv[1]); out = tempfile.mkdtemp(); slime = f"{repo}/target/release/slime"
run = lambda *a: subprocess.run(a, check=True, capture_output=True, text=True).stdout
RUST = ["-C", "opt-level=3", "-C", "codegen-units=1", "-C", "target-cpu=x86-64"]
run("rustc", "--crate-type=staticlib", *RUST, f"{repo}/bench/rust/benches.rs", "-o", f"{out}/rust.a")
def build(name, define):
    run(slime, "build", f"{repo}/bench/slime/{name}.slime", "--lib", "--target", "c", "--release", "--out", out)
    run("clang", "-std=c11", "-O2", "-march=x86-64", f"-DWL_{define}", "-I", out, f"{repo}/bench/harness.c", f"{out}/lib{name}.o", f"{out}/rust.a", "-lm", "-lpthread", "-ldl", "-o", f"{out}/{name}")
    return f"{out}/{name}"
JOBS = [("particles", "PARTICLES", ["slime_soa", "rust_soa", "rust_aos"], ["100000", "40", "1234567"], 14),
        ("retain_filter", "RETAIN", ["slime_soa", "rust_soa", "rust_aos"], ["50000", "1234567"], 40),
        ("dsp", "DSP", ["slime_native", "rust_native"], ["128", "200", "220"], 40)]
result = {"slime": run(slime, "--version").strip(), "slime_commit": run("git", "-C", repo, "rev-parse", "HEAD").strip(), "rustc": run("rustc", "--version").strip(), "rust_flags": RUST,
          "cpu": next(l.split(":")[1].strip() for l in open("/proc/cpuinfo") if l.startswith("model name")), "rounds": 40, "jobs": {}}
for name, define, who, args, repeat in JOBS:
    exe = build(name, define); every = {w: [] for w in who}; rounds = []
    for r in range(result["rounds"]):
        order = who[:]; random.Random(r).shuffle(order); mid = {}
        for w in order:
            rows = [l.split() for l in run(exe, "--repeat", str(repeat), w, *args).splitlines()]
            every[w] += (ms := [int(x[1]) / 1e6 for x in rows[2:]]); mid[w] = st.median(ms)
            every.setdefault("answers", set()).add(rows[0][0])
        rounds.append(mid)
    answers = every.pop("answers")
    ratio = {w: sorted(m[who[0]] / m[w] for m in rounds) for w in who[1:]}
    boot = lambda v: sorted(st.median(random.Random(i).choices(v, k=len(v))) for i in range(4000))
    result["jobs"][name] = {"args": args, "same_answer": len(answers) == 1, "median_ms": {w: round(st.median(v), 3) for w, v in every.items()},
        "slime_over": {w: {"median": round(st.median(v), 3), "ci95": [round(boot(v)[100], 3), round(boot(v)[3899], 3)]} for w, v in ratio.items()}}
json.dump(result, open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "race.json"), "w"), indent=1)
print(json.dumps(result, indent=1))
