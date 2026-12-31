"""Run all replay checks and compare the observations to both reviewed captures."""
from collections import Counter
from copy import deepcopy
import hashlib
import re
import tomllib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

from programs import HERE, digest, run

SUITES = ("scalars", "programs", "schedules", "limits")


def read_capture(directory):
    observations = {}
    compiler = None
    tests = set()
    cases = set()
    domains = Counter()
    for suite in SUITES:
        path = directory / f"{suite}.jsonl"
        header, *rows = map(json.loads, path.read_text().splitlines())
        current = header.pop("compiler")
        if compiler is None:
            compiler = current
        assert current == compiler, f"mixed compiler identities in {directory}"
        observations[suite] = [header, *rows]
        for row in rows:
            if suite == "limits" or (suite == "schedules" and "dispatch" not in row):
                continue
            name = row["case"]
            assert name not in cases and row["test_sha256"] not in tests, name
            cases.add(name)
            tests.add(row["test_sha256"])
            if suite == "scalars":
                assert row["verified"] is True and row["rejected"] == 2, name
                domains["arithmetic"] += 1
                continue
            domains[row["domain"]] += 1
            assert row["verified"] == ["vm", "jit"], name
            if suite == "programs":
                assert len(set(row["rejected"])) == 2 and row["repair"], name
                assert len(set(row["source_sha256"].values())) == 4, name
            else:
                results = row["dispatch"]
                fix = results["fix"]
                assert fix["verdict"] == "fixed_for_case", name
                assert fix["sim_runs_passed"] == fix["sim_requested"] > 0, name
                assert len({v["candidate_sha256"] for v in results.values()}) == 3, name
                for key in ("wrong1", "wrong2"):
                    bad = results[key]
                    assert bad["verdict"] == "still_broken" and bad["sim_last_choices"], name
                    assert bad["sim_attempted"] == bad["sim_runs_passed"] + 1, name
    # Median and midpoint share the same overflowing sum. Keep both
    # regressions but require 50 even after excluding that overlap.
    assert {"midpoint", "data_median"} <= cases
    assert len(cases - {"data_median"}) >= 50, domains
    assert {"arithmetic", "data", "cleanup", "ownership", "transaction", "scheduling"} <= domains.keys()
    return compiler, observations, domains


def compare(reference, candidate):
    for suite, expected in reference.items():
        actual = candidate[suite]
        assert len(expected) == len(actual), f"{suite}: row count changed"
        for index, (before, after) in enumerate(zip(expected, actual, strict=True)):
            if before != after:
                fields = sorted(k for k in before.keys() | after.keys() if before.get(k) != after.get(k))
                raise AssertionError(f"{suite} row {index} ({before.get('case', 'manifest')}): changed {fields}")


def release_reference(reference):
    """Pin full new test bytes and independently verify the previous scalar guards."""
    expected = deepcopy(reference)
    programs = {row["case"]: row for row in expected["programs"][1:]}
    guards = {}
    fixture = (HERE / "qualification/releases.slime").read_text()
    for source in fixture.split("\n\n"):
        guard = source.rstrip("\n") + "\n"
        match = re.match(r'^test "([a-z_]+)"( releases "v1:[0-9]+:[tc0-9,]+") \{', guard)
        assert match, guard
        name, clause = match.groups()
        assert name not in guards, name
        prior = guard.replace(clause, "", 1)
        row = programs[name]
        assert hashlib.sha256(prior.encode()).hexdigest() == row["test_sha256"], name
        row["test_sha256"] = hashlib.sha256(guard.encode()).hexdigest()
        guards[name] = (prior, guard)
    assert len(guards) == 18
    return expected, guards


def schedule_reference(reference):
    """Pin the two capture-balanced sources without changing a single dispatch observation."""
    expected = deepcopy(reference)
    header, *rows = expected["schedules"]
    # The new cases capture divisor once, like the reference program. The
    # previous sources capture it zero or two times and now fail at cleanup.
    sources = {
        "race": "73e4ac1831b50898effe6b8850268e86f30617e07fa633a0a055b1f38caa205b",
        "nested": "42cfb8ec317cf85b02b110e4a2336f4e64f85bbf4bd8b5aaa269af9322b0493f",
    }
    for case, checksum in sources.items():
        filename = case + ".slime"
        assert digest(HERE / "schedules" / filename) == checksum, filename
        old = header["sources"][filename]
        header["sources"][filename] = checksum
        for row in rows:
            if row["case"] == case:
                assert row["candidate_sha256"] == old, case
                row["candidate_sha256"] = checksum
    return expected


def trap_location_reference(reference):
    """Pin exact source locations added by da129d8a without altering v0.0.6 captures."""
    expected = deepcopy(reference)
    updates = {
        ("inline", "vm"): (
            "bd560994b9d32c76ff369b2f460237cbc8876c4d67bf9e7e91195034bac30c9f",
            "error: vm trap DivideByZero (2): 10 / 0 (saved .slimerun: failure.slimerun)",
            "error: vm trap DivideByZero (2): 10 / 0 at original.slime:2:18 (saved .slimerun: failure.slimerun)",
        ),
        ("inline", "jit"): (
            "bd560994b9d32c76ff369b2f460237cbc8876c4d67bf9e7e91195034bac30c9f",
            "error: trap DivideByZero (2): 10 / 0 at file#0:52..67",
            "error: trap DivideByZero (2): 10 / 0 at original.slime:2:18",
        ),
        ("worker", "vm"): (
            "a4b479d3f967f553eecb57215d835f6e5c9f00d60fa3a16915def9b86bc1759a",
            "error: vm trap Panic (5): panic after child task trapped with DivideByZero (2) (saved .slimerun: failure.slimerun)",
            "error: vm trap Panic (5): panic after child task trapped with DivideByZero (2) at original.slime:2:5 (saved .slimerun: failure.slimerun)",
        ),
        ("worker", "jit"): (
            "a4b479d3f967f553eecb57215d835f6e5c9f00d60fa3a16915def9b86bc1759a",
            "error: trap Panic (5): panic after child task trapped with DivideByZero (2) at file#0:39..99",
            "error: trap Panic (5): panic after child task trapped with DivideByZero (2) at original.slime:2:5",
        ),
    }
    seen = set()
    for row in expected["limits"][1:]:
        key = (row["case"], row.get("backend"))
        if key in updates:
            checksum, old, new = updates[key]
            assert digest(HERE / "limits" / (key[0] + ".slime")) == checksum, key
            assert row["source"] == checksum and row["error"] == old, key
            row["error"] = new
            seen.add(key)
    assert seen == updates.keys(), seen
    return expected


def verify_release_controls(cli, folder, reference, guards):
    """The old test must still pass. Corrupt only the new lifetime assertion."""
    folder.mkdir()
    contracts = {}
    for file in reference["programs"][0]["contracts"]:
        contracts.update(tomllib.loads((HERE / file).read_text()))
    for row in reference["programs"][1:]:
        name = row["case"]
        if name not in guards:
            continue
        spec = contracts[name]
        template = (HERE / "programs" / (name + ".slime")).read_text()
        fixed = template.replace(spec["old"], spec["fix"])
        assert hashlib.sha256(fixed.encode()).hexdigest() == row["source_sha256"]["fix"]
        prior, guard = guards[name]
        # Change only one observable. A singleton has no ordering pair.
        first = re.search(r':([tc]\d+),([tc]\d+)', guard)
        if first:
            wrong = guard.replace(first[0], f":{first[2]},{first[1]}", 1)
        else:
            wrong = guard.replace(":t", ":c", 1)
        assert wrong != guard
        for version, test, status in [("original", prior, 0), ("mutated", wrong, 1)]:
            filename = f"{name}-{version}.slime"
            (folder / filename).write_text(fixed + test)
            for backend in ("vm", "jit"):
                result = run(cli, folder, "test", filename, "--backend", backend, "--offline",
                             "--no-record", "--json", status=status)
                report = json.loads(result.stdout)
                assert report["executed"] == 1 and report["failed"] == status, report
                if status:
                    assert "collection release 1 changed" in report["tests"][0]["error"], report


def main():
    if not __debug__:
        raise RuntimeError("validation requires Python assertions")
    captures = HERE / "qualification"
    apple, reference, domains = read_capture(captures / "apple")
    linux, other, _ = read_capture(captures / "linux")
    assert apple != linux
    compare(reference, other)
    expected, guards = release_reference(reference)
    extended = HERE / "release-checks"
    mac_build, mac_rows, _ = read_capture(extended)
    linux_build, linux_rows, _ = read_capture(extended / "linux-x64")
    assert mac_build != linux_build
    compare(expected, mac_rows)
    compare(expected, linux_rows)
    expected = schedule_reference(expected)
    expected = trap_location_reference(expected)
    if sys.argv[1:] != ["--check-captures"]:
        cli = Path(sys.argv[1]).resolve(strict=True)
        identity = digest(cli)
        output = Path(tempfile.mkdtemp(prefix="replay-qualification-", dir=cli.parent))
        print(f"Capture directory {output}", flush=True)
        for suite in SUITES:
            with (output / f"{suite}.jsonl").open("x") as out:
                subprocess.run([sys.executable, "-B", HERE / f"{suite}.py", cli], stdout=out, check=True)
        compiler, current, _ = read_capture(output)
        assert identity == compiler == digest(cli)
        compare(expected, current)
        verify_release_controls(cli, output / "release-controls", reference, guards)
        assert identity == digest(cli)
        print(f"{len(guards)} historical guards passed and altered release expectations failed on VM and JIT")
    print(f"{domains.total()} verified repairs, {2 * domains.total()} rejected patches, {dict(domains)}")


if __name__ == "__main__":
    main()
