"""Report unsupported replays separately from the repair campaign."""
import json
from pathlib import Path
import sys
import tempfile

from programs import ARCHIVE, HERE, check_verdict, digest, run


def prepare(cli, root, name):
    directory = root / name
    directory.mkdir()
    source = (HERE / "limits" / (name + ".slime")).read_text()
    (directory / "original.slime").write_text(source)
    (directory / "fix.slime").write_text(source.replace("/ divisor", "/ max(divisor, 1u32)"))
    for file in ("original.slime", "fix.slime"):
        run(cli, directory, "check", file, "--offline")
    return directory


def refusal(cli, directory, expected, *extra):
    args = ("--expect", expected)
    detail = check_verdict(cli, directory, "fix.slime", "inconclusive", *args, *extra)
    if not extra:
        keep = run(cli, directory, "keep", ARCHIVE, "--name", "guard", "--source", "fix.slime",
                   *args, "--out", "guard.slime", status=1)
        assert "inconclusive" in keep.stderr and not (directory / "guard.slime").exists()
    return {"verdict": "inconclusive", "detail": detail, "sim_runs_passed": 0}


def probe(cli, root):
    for name in ("clock", "record"):
        directory = prepare(cli, root, name)
        failure = run(cli, directory, "run", "original.slime", "--fn", "rate", "--arg", "u32:0",
                      "--save-run", ARCHIVE, status=1)
        assert "DivideByZero" in failure.stderr
        report = refusal(cli, directory, "u32:10")
        print(json.dumps({"case": name, "source": digest(directory / "original.slime"), **report}))

    issues = []
    for name in ("inline", "worker"):
        directory = prepare(cli, root, name)
        for backend in ("vm", "jit"):
            args = ("run", "original.slime", "--fn", "rate", "--backend", backend)
            control = run(cli, directory, *args, "--arg", "u32:2", "--no-record", "--json")
            assert json.loads(control.stdout)["result"] == 0
            archive = ARCHIVE if backend == "vm" else "jit.slimerun"
            failure = run(cli, directory, *args, "--arg", "u32:0", "--save-run", archive, status=1)
            saved = (directory / archive).is_file()
            row = {"case": name, "source": digest(directory / "original.slime"),
                   "backend": backend, "control": 0, "error": failure.stderr.strip(), "archive": saved}
            if backend == "vm" and saved:
                row["schedule_request"] = refusal(cli, directory, "u32:0", "--sims", "10")
            if "DivideByZero" not in failure.stderr or (backend == "vm" and not saved):
                issues.append((name, backend))
            print(json.dumps(row))
    return issues


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("validation requires Python assertions")
    exe = Path(sys.argv[1]).resolve()
    work = Path(tempfile.mkdtemp(prefix="replay-limits-", dir=exe.parent))
    print("Reproduction files:", work, file=sys.stderr)
    compiler = digest(exe)
    print(json.dumps({"compiler": compiler, "suite": digest(Path(__file__)),
                      "driver": digest(HERE / "programs.py")}))
    failures = probe(exe, work)
    assert compiler == digest(exe)
    if failures:
        sys.exit(f"Missing divide-by-zero attribution or VM recording: {failures}")
