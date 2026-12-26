"""Exercise actual VM dispatch changes through both the CLI and JSON-RPC."""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib

from programs import ARCHIVE, HERE, control_test, digest, run


def mcp(cli, cwd, params, tool="slime_prove"):
    request = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
               "params": {"name": tool, "arguments": params}}
    proc = subprocess.run([cli, "mcp"], cwd=cwd, text=True, check=True, timeout=15,
                          input=json.dumps(request) + "\n", capture_output=True)
    reply = json.loads(proc.stdout)["result"]
    return json.loads(reply["content"][0]["text"]), reply.get("isError", False)


def check(cli, root, name, requested, passed, attempted, verdict):
    file = name + ".slime"
    params = {"source": file, "path": ARCHIVE, "expect": "u64:18"}
    args = ["prove", ARCHIVE, "--source", file, "--expect", params["expect"], "--json"]
    if requested is None:
        params["continue_sim"] = True
        args.extend(["--continue", "sim"])
    else:
        params["sims"] = requested
        args.extend(["--sims", str(requested)])
    code = {"fixed_for_case": 0, "still_broken": 1, "inconclusive": 4}[verdict]
    row = json.loads(run(cli, root, *args, status=code).stdout)
    response, failed = mcp(cli, root, params)
    assert response == row and failed == bool(code), (response, failed, row)
    assert row["verdict"] == verdict and row["sim_model"] == "vm_sibling_order", row
    assert row["original_sha256"] == digest(root / "orig.slime")
    assert row["candidate_sha256"] == digest(root / file)
    assert row["sim_requested"] == (requested or 1), row
    assert (row["sim_runs_passed"], row["sim_attempted"]) == (passed, attempted), row
    print(json.dumps({"case": name, **row}))
    return row


def dispatch_case(cli, root, name, contract):
    folder = root / name
    folder.mkdir()
    sample, expected = contract["sample"]
    source, old = contract["source"], contract["old"]
    assert source.count(old) == 1
    patches = [old, contract["fix"], *contract["wrong"]]
    assert len(set(patches)) == len(patches) == 4
    files = {}
    for variant, patch in zip(("original", "fix", "wrong1", "wrong2"), patches, strict=True):
        file = folder / f"{variant}.slime"
        file.write_text(source.replace(old, patch))
        files[variant] = file
    recorded = run(cli, folder, "run", "original.slime", "--fn", name, "--arg", sample,
                   "--save-run", ARCHIVE, status=1)
    assert "vm trap " + contract["trap"] + " " in recorded.stderr, recorded.stderr
    count = contract["orders"]
    options = ["--sims", str(count)]
    receipt = None
    verdicts = {}
    for variant in ("fix", "wrong1", "wrong2"):
        failed = int(variant != "fix")
        file = files[variant].name
        args = [ARCHIVE, "--source", file, "--expect", expected, "--json"]
        normal = json.loads(run(cli, folder, "prove", *args).stdout)
        assert normal["verdict"] == "fixed_for_case" and normal["sim_runs_passed"] == 0
        checked = json.loads(run(cli, folder, "prove", *args, *options, status=failed).stdout)
        assert checked["verdict"] == ("still_broken" if failed else "fixed_for_case"), checked
        assert checked["candidate_sha256"] == digest(files[variant])
        assert checked["original_sha256"] == digest(files["original"])
        verdicts[variant] = checked
        out = folder / f"{variant}-guard.slime"
        kept = run(cli, folder, "keep", *args, *options, "--name", name, "--out", out.name,
                   status=failed)
        params = dict(path=ARCHIVE, source=file, expect=expected, name=name, sims=count)
        if failed:
            rpc, error = mcp(cli, folder, {**params, "out": out.name}, "slime_keep")
            assert error and "still_broken" in rpc["error"], rpc
            assert not out.exists() and "still_broken" in kept.stderr, kept
            assert checked["sim_attempted"] == checked["sim_runs_passed"] + 1
            continue
        receipt = json.loads(kept.stdout)
        assert receipt["verified"] and receipt["source"] == out.read_text()
        assert receipt["sim_runs_passed"] == count
        assert receipt["sim_history_blake3"] == checked["sim_history_blake3"]
        rpc, error = mcp(cli, folder, params, "slime_keep")
        assert not error and rpc == {**receipt, "out": None}
        exhausted = run(cli, folder, "keep", *args, "--sims", str(count + 1),
                        "--name", name, "--out", "extra.slime", status=1)
        assert "exhausted" in exhausted.stderr and not (folder / "extra.slime").exists()

    # Only the source test crosses into this directory. No failure archive.
    standalone = folder / "offline"
    standalone.mkdir()
    for variant, path in files.items():
        text = path.read_text() + receipt["source"]
        if variant in ("original", "fix"):
            text += control_test(name, contract["control"])
        target = standalone / path.name
        target.write_text(text)
        test = ["test", path.name, "--no-record", "--offline", "--json"]
        for backend in (("vm", "jit") if variant in ("original", "fix") else ("vm",)):
            code = int(variant == "original")
            plain = json.loads(run(cli, standalone, *test, "--backend", backend, status=code).stdout)
            wanted = {name: not code}
            if variant in ("original", "fix"):
                wanted["normal"] = True
            assert {t["name"]: t["passed"] for t in plain["tests"]} == wanted, plain
        if variant == "original":
            continue
        code = int(variant != "fix")
        if code:
            # A previously cached ordinary pass cannot satisfy this request.
            run(cli, standalone, *test, "--reuse")
            forced = json.loads(run(cli, standalone, *test, "--reuse", *options, status=1).stdout)
            assert forced["reused"] == 0 and forced["executed"] == 1, forced
        checked = run(cli, standalone, *test, "--filter", name, *options, status=code)
        row, = json.loads(checked.stdout)["tests"]
        assert row["passed"] == (code == 0)
        for key, value in verdicts[variant].items():
            if key.startswith("sim_"):
                assert row[key] == value, (key, row, verdicts[variant])
    for code, invalid in [(1, ["--filter", "absent"]), (2, ["--backend", "jit"]),
                          (2, ["--gpu-oracle"]), (2, ["--save-run", "false.slimerun"])]:
        failure = run(cli, standalone, "test", "fix.slime", *options, *invalid, status=code)
        assert "--sims" in failure.stderr, failure
    assert not list(standalone.rglob("*.slimerun"))
    print(json.dumps({"case": name, "domain": "scheduling", "sample": contract["sample"],
                      "control": contract["control"], "trap": contract["trap"],
                      "test_sha256": digest(folder / "fix-guard.slime"), "verified": ["vm", "jit"],
                      "dispatch": verdicts}), flush=True)


def main():
    if not __debug__:
        raise RuntimeError("validation requires Python assertions")
    cli = Path(sys.argv[1]).resolve()
    compiler = digest(cli)
    contracts = HERE / "dispatch.toml"
    root = Path(tempfile.mkdtemp(prefix="slime-orders-"))
    print("Reproduction files:", root, file=sys.stderr)
    for path in (HERE / "schedules").glob("*.slime"):
        shutil.copyfile(path, root / path.name)
    print(json.dumps({"compiler": compiler, "driver": digest(Path(__file__)), "contracts": digest(contracts),
                      "sources": {p.name: digest(p) for p in sorted(root.glob("*.slime"))}}))
    failure = run(cli, root, "run", "orig.slime", "--fn", "settle", "--arg", "u64:0",
                  "--save-run", ARCHIVE, status=1)
    assert "DivideByZero" in failure.stderr, failure.stderr
    # The ordinary VM order hides both mistakes. A different ordering exposes them.
    for file in ("fixed.slime", "race.slime", "trapping.slime"):
        result = run(cli, root, "prove", ARCHIVE, "--source", file, "--expect", "u64:18", "--json")
        assert json.loads(result.stdout)["verdict"] == "fixed_for_case"
    first = check(cli, root, "fixed", None, 1, 1, "fixed_for_case")
    assert first["sim_last_choices"] == [[3, 0], [2, 1]]
    all_orders = check(cli, root, "fixed", 5, 5, 5, "fixed_for_case")
    exhausted = check(cli, root, "fixed", 6, 5, 5, "inconclusive")
    assert all_orders["sim_history_blake3"] == exhausted["sim_history_blake3"]
    assert all_orders["sim_last_choices"] == [[3, 2], [2, 1]]
    for case, reason in (("race", "U64(15)"), ("trapping", "trapped")):
        broken = check(cli, root, case, 5, 1, 2, "still_broken")
        assert broken["sim_last_choices"] == [[3, 1], [2, 0]] and reason in broken["detail"]
    nested = check(cli, root, "nested", 3, 3, 3, "fixed_for_case")
    assert nested["sim_last_choices"] == [[2, 1], [2, 1]]
    check(cli, root, "nested", 4, 3, 3, "inconclusive")
    for name, contract in tomllib.loads(contracts.read_text()).items():
        dispatch_case(cli, root, name, contract)
    assert digest(cli) == compiler


if __name__ == "__main__":
    main()
