"""Check concrete source traps, repairs and competing policies with the installed CLI."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib

HERE = Path(__file__).resolve().parent
ARCHIVE = "failure.slimerun"


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def run(cli, cwd, *args, status=0):
    result = subprocess.run([cli, *args], cwd=cwd, capture_output=True, text=True, timeout=15)
    if result.returncode != status:
        raise AssertionError((cwd.name, args, result.returncode, result.stdout, result.stderr))
    return result


def check_verdict(cli, directory, candidate, verdict, *args):
    code = {"fixed_for_case": 0, "still_broken": 1, "no_longer_traps": 3, "inconclusive": 4}
    response = run(cli, directory, "prove", ARCHIVE, "--source", candidate, "--json",
                   *args, status=code[verdict])
    report = json.loads(response.stdout)
    assert report["verdict"] == verdict and report["sim_runs_passed"] == 0, report
    return report["detail"]


def control_test(name, control, label="normal"):
    def literal(spec):
        kind, value = spec.split(":")
        return value if kind == "bool" else value + kind

    arguments = ", ".join(map(literal, control[:-1]))
    expected = literal(control[-1])
    return f'\ntest "{label}" {{ assert {name}({arguments}) == {expected} }}\n'


def offline(cli, folder, name, variants, guard, spec):
    """No recording, manifest or test cache is copied into this directory."""
    folder.mkdir()
    for kind, text in variants.items():
        file = kind + ".slime"
        tests = guard + control_test(name, spec["control"])
        wanted = {name: kind in ("fix", "relax"), "normal": True}
        if "audit" in spec and kind in ("fix", "relax"):
            tests += control_test(name, spec["audit"], "order")
            wanted["order"] = kind == "fix"
        (folder / file).write_text(text + tests)
        for backend in ("vm", "jit"):
            status = int(kind != "fix")
            result = run(cli, folder, "test", file, "--backend", backend, "--no-record",
                         "--offline", "--json", status=status)
            report = json.loads(result.stdout)
            assert report["backend"] == backend and report["executed"] == len(wanted), report
            outcomes = {t["name"]: t["passed"] for t in report["tests"]}
            assert outcomes == wanted, report
    assert not list(folder.rglob("*.slimerun"))


def check(cli, root, name, spec):
    directory = root / name
    directory.mkdir()
    template = (HERE / "programs" / (name + ".slime")).read_text()
    assert template.count(spec["old"]) == 1
    first, second = spec["wrong"]
    patches = {"original": spec["old"], "fix": spec["fix"], "wrong1": first, "wrong2": second}
    variants = {kind: template.replace(spec["old"], patch) for kind, patch in patches.items()}
    assert len(set(variants.values())) == len(variants)
    files = {kind: directory / (kind + ".slime") for kind in variants}
    for kind, file in files.items():
        file.write_text(variants[kind])
    identities = {kind: digest(file) for kind, file in files.items()}

    *inputs, expected = spec["sample"]
    args = [arg for value in inputs for arg in ("--arg", value)]
    recording = run(cli, directory, "run", "original.slime", "--fn", name, *args,
                    "--save-run", ARCHIVE, status=1)
    assert "vm trap " + spec["trap"] + " " in recording.stderr, recording.stderr
    timeline = json.loads(run(cli, directory, "open", ARCHIVE, "--json").stdout)
    trap = timeline["items"][-1]["summary"]
    assert timeline["coverage"] == "vm_scalar" and trap.startswith("TRAP("), timeline
    observations = {}
    if "writer" in spec:
        target, before, after, statement = spec["writer"]
        query = run(cli, directory, "query", ARCHIVE, "last-write", "--target", target, "--json")
        hit = json.loads(query.stdout)["hit"]
        assert hit["target"] == target and hit["before"] == before and hit["after"] == after, hit
        assert template.splitlines()[hit["line"] - 1].strip() == statement, hit
        observations["last_write"] = hit
    expectation = ["--expect", expected]
    check_verdict(cli, directory, "original.slime", "still_broken", *expectation)
    rejected = []
    for kind in ("wrong1", "wrong2"):
        candidate = files[kind].name
        check_verdict(cli, directory, candidate, "no_longer_traps")
        detail = check_verdict(cli, directory, candidate, "still_broken", *expectation)
        assert "returned" in detail, detail
        rejected.append(detail)
        output = kind + "-rejected.slime"
        denied = run(cli, directory, "keep", ARCHIVE, "--source", candidate, *expectation,
                     "--name", name, "--out", output, status=1)
        assert "still_broken" in denied.stderr and not (directory / output).exists(), denied
    assert rejected[0] != rejected[1], rejected

    repair = check_verdict(cli, directory, "fix.slime", "fixed_for_case", *expectation)
    kept = run(cli, directory, "keep", ARCHIVE, "--source", "fix.slime", *expectation,
               "--name", name, "--out", "guard.slime", "--json")
    guard = directory / "guard.slime"
    receipt = json.loads(kept.stdout)
    assert receipt["verified"] and guard.read_text() == receipt["source"]
    assert identities == {kind: digest(file) for kind, file in files.items()}
    if "relax" in spec:
        old, weaker = spec["relax"]
        assert template.count(old) == 1
        variants["relax"] = template.replace(old, weaker)
        (directory / "relax.slime").write_text(variants["relax"])
        check_verdict(cli, directory, "relax.slime", "fixed_for_case", *expectation)
        observations["scope_control"] = {"relaxed_guard": "fixed_for_case", "order_test": "failed",
                                         "audit": spec["audit"]}
    offline(cli, directory / "standalone", name, variants, guard.read_text(), spec)
    return {"case": name, "domain": spec["domain"], "sample": spec["sample"],
            "control": spec["control"], "trap": trap, "repair": repair, "rejected": rejected,
            "verified": ["vm", "jit"], "source_sha256": identities, "test_sha256": digest(guard),
            **observations}


def main():
    if not __debug__:
        raise RuntimeError("validation requires Python assertions")
    cli = Path(sys.argv[1]).resolve()
    root = Path(tempfile.mkdtemp(prefix="replay-programs-", dir=cli.parent))
    print("Reproduction files:", root, file=sys.stderr)
    contracts = {}
    cases = {}
    for file in ("patches.toml", "transactions.toml", "ownership.toml", "data.toml"):
        path = HERE / file
        contracts[file] = digest(path)
        suite = tomllib.loads(path.read_text())
        assert cases.keys().isdisjoint(suite), file
        cases.update(suite)
    assert set(cases) == {path.stem for path in (HERE / "programs").glob("*.slime")}
    compiler = digest(cli)
    print(json.dumps({"compiler": compiler, "suite": digest(Path(__file__)),
                      "contracts": contracts}), flush=True)
    for name, spec in cases.items():
        result = check(cli, root, name, spec)
        print(json.dumps(result), flush=True)
    assert compiler == digest(cli), "compiler changed during campaign"


if __name__ == "__main__":
    main()
