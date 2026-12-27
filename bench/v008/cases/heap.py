"""Direct and retained proof must catch an unnecessary generated heap allocation."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import tempfile

from dispatch import APP, HERE, ROOT, build
from native_matrix import check, retain


def verify_companion(slime, case, candidate, expected):
    source = case.with_suffix(".slime")
    if not source.exists():
        subprocess.run([slime, "keep", case, "--out", source], check=True)
    direct = subprocess.run([slime, "test", source, "--offline", "--candidate", candidate, "--json"],
                            text=True, capture_output=True, timeout=30)
    assert direct.returncode == expected, direct
    call = dict(jsonrpc="2.0", id=1, method="tools/call",
                params=dict(name="slime_prove", arguments=dict(path=str(source), candidate=str(candidate))))
    response = subprocess.run([slime, "mcp"], input=json.dumps(call) + "\n", text=True,
                              capture_output=True, timeout=30, check=True)
    result = json.loads(response.stdout)["result"]
    assert result.get("isError", False) == (expected != 0)
    mcp, cli = json.loads(result["content"][0]["text"]), json.loads(direct.stdout)
    assert mcp["exit_code"] == cli["exit_code"] == expected
    assert mcp["executed"] == cli["executed"] == (expected != 4)
    for key in ("verdict", "first_wrong_effect", "actual", "expected", "slime_heap", "missing_evidence"):
        assert mcp["proof"].get(key) == cli["proof"].get(key), (key, mcp["proof"].get(key), cli["proof"].get(key))


def run(slime, work, legacy=None):
    template = (HERE / "dispatch.contract").read_text()
    original = (APP.parent / "replay/incident.slimecase").read_bytes()
    size = int.from_bytes(original[8:12], "little")
    assert original[:8] == b"SLMCASE1" and original[44:44 + size] == template.encode()
    archive = work / "dispatch.slimerun"
    archive.write_bytes(original[44 + size:])
    good = build(slime, APP, work / "good")
    plain = build(slime, APP, work / "plain", record=False)
    project = work / "copy"
    project.mkdir()
    manifest = (APP / "slime.toml").read_text().replace("../../../packages", str(ROOT / "packages"))
    (project / "slime.toml").write_text(manifest)
    source = (APP / "dispatch.slime").read_text()
    start = '    match Http.encode_response(reply.status, status_reason(reply.status), "application/json", headers,'
    assert source.count(start) == 1
    copied = '    let duplicate = String.from(headers)\n' + start.replace(' headers,', ' duplicate.as_str(),')
    (project / "dispatch.slime").write_text(source.replace(start, copied))
    extra = build(slime, project, work / "extra")
    base_case = retain(slime, archive, HERE / "dispatch.contract", work)
    def observed(binary):
        proof = check(slime, archive, HERE / "dispatch.contract", base_case, binary, 0)
        data = proof["slime_heap"]
        assert data["complete"] and data["gap"] is None, data
        assert [r["request_id"] for r in data["requests"]] == [
            "reserve", "rival", "retry", "cancel", "repeat", "probe_invalid"]
        return data["requests"]
    baseline, copy = observed(good), observed(extra)
    assert all(b["allocations"] == a["allocations"] + 1 and b["allocated_bytes"] > a["allocated_bytes"]
               for a, b in zip(baseline, copy)), (baseline, copy)
    for metric in ("allocations", "allocated_bytes", "peak_live_bytes"):
        limit = max(row[metric] for row in baseline)
        assert limit > 0
        def budget(n, label):
            contract = work / f"{metric}-{label}.contract"
            contract.write_text(template.replace("[contract]", f"[contract]\nmax_request_{metric} = {n}"))
            return contract, retain(slime, archive, contract, work)
        policy, case = budget(limit, "exact")
        check(slime, archive, policy, case, good, 0)
        if metric == "allocations":
            check(slime, archive, policy, case, plain, 4)
            for binary, code in [(good, 0), (extra, 1), (plain, 4)]:
                verify_companion(slime, case, binary, code)
            if legacy:
                old = build(legacy, APP, work / "legacy")
                check(slime, archive, HERE / "dispatch.contract", base_case, old, 0)
                gap = check(slime, archive, policy, case, old, 4)
                assert "missing_input:slime_heap" in gap["missing_evidence"], gap
            report = check(slime, archive, policy, case, extra, 1)
            assert report["actual"] == limit + 1 and report["expected"] == limit, report
        policy, case = budget(limit - 1, "below")
        report = check(slime, archive, policy, case, good, 1)
        assert report["error_code"] == "E_REQUEST_HEAP_BUDGET"
        assert report["first_wrong_effect"]["metric"] == metric
        assert report["expected"] == limit - 1 and report["actual"] == limit
        assert report["request_id"] == next(r["request_id"] for r in baseline if r[metric] == limit)
    return dict(schema="slime-dispatch-heap/1", compiler_sha256=sha256(slime.read_bytes()).hexdigest(),
                source_sha256=sha256(source.encode()).hexdigest(), baseline=baseline, additional_copy=copy)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, default=ROOT / "target/release/slime")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--legacy", type=Path, help="Optional pre-heap CLI to build a compatibility control")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="dispatch-heap-") as tmp:
        result = run(args.slime.resolve(), Path(tmp), args.legacy)
    if args.out:
        with args.out.open("x") as f:
            json.dump(result, f, indent=2)
    print("Verified six measured windows, exact limits, one extra allocation and absent evidence")
