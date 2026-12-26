"""Record real clock inputs, replay without host access and run exported tests offline."""
import json
from pathlib import Path
import sys
import tempfile

from programs import ARCHIVE, HERE, digest, run
from schedules import mcp


def record(cli, folder, source):
    folder.mkdir()
    (folder / "original.slime").write_text(source)
    failure = run(cli, folder, "run", "original.slime", "--fn", "rate", "--arg", "u32:0",
                  "--save-run", ARCHIVE, "--record-clock", status=1)
    assert "DivideByZero" in failure.stderr, failure.stderr
    return json.loads(run(cli, folder, "open", ARCHIVE, "--json").stdout)


def experiment(cli, root, name):
    folder = root / name
    source = (HERE / "clock" / (name + ".slime")).read_text()
    fixed = source.replace("/ divisor", "/ max(divisor, 1u32)")
    timeline = record(cli, folder, source)
    calls = [r for r in timeline["items"] if r["summary"].startswith("Clock.")]
    tasks = [r["task"] for r in calls]
    assert tasks == ([1, 2] if name == "children" else [0] * 5), timeline
    if name == "children":
        assert [r["task"] for r in timeline["items"] if r["summary"].startswith("write ")] == [1, 2]
        changed = fixed.replace("spawn { let _now", "spawn { let _idle = 0u32 }\n        spawn { let _now")
        reason = "changed task"
    else:
        changed = fixed.replace("sleep_until_ns(now)", "sleep_until_ns(now + 1u64)")
        reason = "changed arguments"
    edits = {
        "fixed": (fixed, 0, "fixed_for_case", ""),
        "wrong": (fixed.replace("10u32 /", "999u32 /"), 1, "still_broken", "999"),
        "changed": (changed, 2, "diverged", reason),
        "extra": (fixed.replace("10u32 /", "let _extra = Clock.now_ns()\n    10u32 /"),
                  2, "diverged", "unrecorded"),
        "skipped": (fixed.replace("Clock.delta_secs()", "0.0f32"), 2, "diverged",
                    "skipped" if name == "children" else "expected Clock.delta_secs"),
    }
    standalone = folder / "standalone"
    standalone.mkdir()
    guard = None
    outcomes = {}
    for label, (text, code, verdict, reason) in edits.items():
        file = label + ".slime"
        (folder / file).write_text(text)
        args = [ARCHIVE, "--source", file, "--expect", "u32:10", "--json"]
        row = json.loads(run(cli, folder, "prove", *args, status=code).stdout)
        assert row["verdict"] == verdict and reason in row["detail"], row
        params = dict(path=ARCHIVE, source=file, expect="u32:10")
        rpc, error = mcp(cli, folder, params)
        assert rpc == row and error == bool(code), rpc
        outcomes[label] = row["verdict"]
        output = label + "-test.slime"
        result = run(cli, folder, "keep", *args, "--name", "clock", "--out", output, status=int(bool(code)))
        rpc, error = mcp(cli, folder, {**params, "name": "clock"}, "slime_keep")
        if code:
            assert error and verdict in result.stderr and not (folder / output).exists()
        else:
            guard = (folder / output).read_text()
            assert not error and rpc["verified"] and rpc["source"] == guard == json.loads(result.stdout)["source"]
            assert 'uses { Clock } replay "clock-v1|' in guard
            denied = run(cli, folder, "prove", *args, "--sims", "1", status=4)
            assert json.loads(denied.stdout)["verdict"] == "inconclusive"
    backends = ("vm",) if name == "children" else ("vm", "jit")
    for label, text in [("original", source), *((key, value[0]) for key, value in edits.items())]:
        target = standalone / (label + ".slime")
        target.write_text(text + guard)
        for backend in backends:
            args = ["test", target.name, "--backend", backend, "--json", "--offline", "--no-record"]
            check = json.loads(run(cli, standalone, *args, status=int(label != "fixed")).stdout)
            assert check["passed"] == int(label == "fixed") and check["executed"] == 1, check
    warm = ["test", "fixed.slime", "--reuse", "--offline", "--json", "--no-record"]
    run(cli, standalone, *warm)
    invalid = guard.replace('replay "clock-v1', 'replay "clock-v1|0,now_ns,,u64:1')
    (standalone / "fixed.slime").write_text(fixed + invalid)
    rerun = json.loads(run(cli, standalone, *warm, status=1).stdout)
    assert rerun["reused"] == 0 and rerun["failed"] == 1
    assert not list(standalone.rglob("*.slimerun"))
    return dict(case=name, calls=tasks, verdicts=outcomes, offline=backends,
                guard_sha256=digest(folder / "fixed-test.slime"), source_sha256=digest(folder / "original.slime"))


def main():
    if not __debug__:
        raise RuntimeError("validation requires Python assertions")
    cli = Path(sys.argv[1]).resolve()
    root = Path(tempfile.mkdtemp(prefix="clock-replay-", dir=cli.parent))
    print("Reproduction files:", root, file=sys.stderr)
    compiler = digest(cli)
    print(json.dumps(dict(compiler=compiler, suite=digest(Path(__file__)))))
    for case in ("timers", "children"):
        print(json.dumps(experiment(cli, root, case)))
    source = (HERE / "clock/timers.slime").read_text()
    for coverage, prefix in [
        ("redacted", "let _secret = Secret.new(123456789u32)"),
        ("truncated", "let mut n = 0u32\n    for i in 0usize..3000usize { n += 1u32 }"),
    ]:
        folder = root / coverage
        timeline = record(cli, folder, source.replace("let now", prefix + "\n    let now"))
        assert timeline["coverage"] == coverage, timeline["coverage"]
        if coverage == "redacted":
            assert b"123456789" not in (folder / ARCHIVE).read_bytes()
            assert all("u64:" not in r["summary"] for r in timeline["items"])
        result = run(cli, folder, "prove", ARCHIVE, "--expect", "u32:10", "--json", status=4)
        assert json.loads(result.stdout)["verdict"] == "inconclusive"
        print(json.dumps(dict(case=coverage, verdict="inconclusive")))
    assert compiler == digest(cli)


if __name__ == "__main__":
    main()
