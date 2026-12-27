"""Tamper with a real cancellation rotation and rehash every file."""

import argparse
import json
from pathlib import Path
from shutil import copyfile, copytree
from tempfile import TemporaryDirectory

from audit_edits import audit, read
from run import digest


def wrong_status(group):
    path = group / "rollback/client.json"
    responses = read(path)
    assert responses[2][1] == 499
    responses[2][1] = 201
    path.write_text(json.dumps(responses))


def early_commit(group):
    # Final state and both retries still match. Only the cancellation boundary changes.
    copyfile(group / "rollback/retry_2.sqlite", group / "rollback/cancelled.sqlite")


def wrong_peer(group):
    # Same busy response and ID, but the writer ran in a different transaction window.
    copyfile(group / "original/peer.slimerun", group / "rollback/peer.slimerun")


def wrong_statement(group):
    # These captures agree on commit, receipts and timing, but use the original SQL.
    for name in ("register.slimerun", "peer.slimerun"):
        copyfile(group / "original" / name, group / "commit" / name)


def missing_disconnect(group):
    # Keep all frame checksums intact. Only the blind variant skipped observing EOF.
    copyfile(group / "blind/register.slimerun", group / "rollback/register.slimerun")


def wrong_case(group):
    # Replace both halves of a retained test so the companion hash still matches.
    for name in ("cancellation.slimecase", "cancellation.slime"):
        copyfile(group / name, group / "missing" / name)


def mcp_success(group):
    path = group / "commit/case.mcp.json"
    response = read(path)
    response["result"]["isError"] = False
    path.write_text(json.dumps(response))


def mcp_disagreement(group):
    path = group / "rollback/companion.mcp.json"
    response = read(path)
    content = response["result"]["content"][0]
    report = json.loads(content["text"])
    report["proof"]["ownership"]["leaked"] = ["DbTx"]
    content["text"] = json.dumps(report)
    path.write_text(json.dumps(response))


def rewrite_proofs(folder, **changes):
    # Make all six reports agree so transport parity alone cannot catch the error.
    for route in ("direct", "case", "companion"):
        path = folder / f"{route}.json"
        report = read(path)
        decision = report["proof"] if route == "companion" else report
        assert any(decision.get(k) != v for k, v in changes.items())
        decision.update(changes)
        path.write_text(json.dumps(report))
        rpc = folder / f"{route}.mcp.json"
        message = read(rpc)
        message["result"]["content"][0]["text"] = json.dumps(report)
        rpc.write_text(json.dumps(message))


def late_divergence(group):
    retry = read(group / "commit/client.json")[3][0]
    rewrite_proofs(group / "commit", request_id=retry)


def lost_provenance(group):
    rewrite_proofs(group / "blind", candidate_sha256=None)


def invented_provenance(group):
    rewrite_proofs(group / "missing", candidate_sha256=digest(group / "rollback/service"))


def check(slime, out):
    count = read(out / "rotation.json")["groups"]
    audit(slime, out, count)
    controls = (
        wrong_status, early_commit, wrong_peer, wrong_statement, missing_disconnect, wrong_case,
        mcp_success, mcp_disagreement, late_divergence, lost_provenance, invented_provenance,
    )
    # Keep the full rotation. Refresh the group under test and its manifest
    # for each negative control without copying all other binaries again.
    with TemporaryDirectory() as temp:
        trial = copytree(out, Path(temp) / "trial")
        for change in controls:
            copytree(out / "000", trial / "000", dirs_exist_ok=True)
            change(trial / "000")
            manifest = read(out / "rotation.json")
            updated = {name: digest(trial / name) for name in manifest["files"]}
            assert updated != manifest["files"], change.__name__
            manifest["files"] = updated
            (trial / "rotation.json").write_text(json.dumps(manifest))
            try:
                audit(slime, trial, count)
            except AssertionError as error:
                if str(error) == "rotation evidence digest mismatch":
                    raise
            except ValueError as error:
                # The exact SQL lookup requires one matching prepare event.
                if change is not wrong_statement or "not enough values to unpack" not in str(error):
                    raise
            else:
                raise AssertionError(f"audit accepted {change.__name__}")
    print(f"Rejected {len(controls)} rehashed cancellation mutations.")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True, help="Completed cancellation rotation")
    args = parser.parse_args()
    check(args.slime.resolve(), args.out.resolve())
