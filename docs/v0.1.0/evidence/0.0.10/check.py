"""Check the selected regression cases with a packaged Slime compiler on Unix."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory

here = Path(__file__).resolve().parent

def run(args, *, env=None):
    try:
        proc = subprocess.run(args, cwd=here, text=True, capture_output=True, timeout=10, env=env)
        return proc.returncode, (proc.stdout + proc.stderr).strip()
    except subprocess.TimeoutExpired:
        return None, "10-second timeout"

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("source", type=Path, help="Slime source root containing runtime/")
    args = parser.parse_args()
    slime = args.compiler.resolve(strict=True)
    rt = args.source.resolve(strict=True) / "runtime/slime-rt-desktop"
    failures = []

    def report(name, passed, observed):
        print("PASS" if passed else "FAIL", name, observed.splitlines()[0] if observed else "", flush=True)
        if not passed:
            failures.append(name)

    # Never execute the invalid ownership example.
    code, out = run([slime, "check", "move.slime"])
    report("owner move", code == 1 and "E0404" in out and ":6:17" in out, out)
    for case in sorted((here / "check-only").glob("*.slime")):
        code, out = run([slime, "check", case.relative_to(here)])
        report("reject " + case.stem, code == 1 and any(e in out for e in ("E0404", "E0409", "E_ALIAS_CONFLICT")), out)
    code, out = run([slime, "check", "http"])
    report("HTTP import", code == 0, out)
    code, out = run([slime, "check", "sort.slime"])
    report("nested sort", code == 0, out)
    code, out = run([slime, "check", "sort-team.slime"])
    report("team sort", code == 0, out)
    for backend in ("vm", "jit", "native"):
        code, out = run([slime, "run", "decimal.slime", "--backend", backend, "--no-record"])
        lines = out.splitlines()
        try:
            values = [float(t) for t in lines]
        except ValueError:
            values = []
        correct = values == [0.001, 1e18, 19.995, 19.995] and lines[2:] == ["19.995", "19.995"]
        report(backend + " decimal display", code == 0 and correct, " | ".join(lines))
    for backend in ("native", "jit"):
        for case in ("control", "refill", "controlforever", "forever"):
            code, out = run([slime, "run", case + ".slime", "--backend", backend, "--no-record"])
            report(backend + " " + case, code == 0 and out == "42", out)
    with TemporaryDirectory() as tmp:
        exe = Path(tmp) / "paste"
        cc = shutil.which("clang") or "cc"
        files = [rt / file for file in ("slime_desktop_v1.c", "slime_cap_desktop.c", "slime_a11y_v1.c")]
        subprocess.run([cc, "-std=c11", "-pthread", here / "clipboard.c", *files, "-lm", "-o", exe], check=True)
        env = {k:v for k,v in os.environ.items() if not k.startswith("SLIME_")}
        code, out = run([exe], env={**env, "SLIME_DESKTOP_HEADLESS": "1"})
        report("headless clipboard", code == 0, out.replace("\n", " | "))
    return int(bool(failures))

if __name__ == "__main__":
    raise SystemExit(main())
