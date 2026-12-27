"""A missing reply cannot erase an earlier observed durable mismatch."""
import argparse
from pathlib import Path
import tempfile

from dispatch import APP, HERE, ROOT, build, candidate_source
from native_matrix import check, retain


def run(slime, work):
    contract = HERE / "dispatch.contract"
    fixture = (APP.parent / "replay/incident.slimecase").read_bytes()
    length = int.from_bytes(fixture[8:12], "little")
    assert fixture[:8] == b"SLMCASE1" and fixture[44:44 + length] == contract.read_bytes()
    archive = work / "dispatch.slimerun"
    archive.write_bytes(fixture[44 + length:])
    retained = retain(slime, archive, contract, work)
    src = (APP / "dispatch.slime").read_text()
    marker = "    match Http.encode_response(reply.status,"
    assert src.count(marker) == 1
    manifest = (APP / "slime.toml").read_text().replace("../../../packages", str(ROOT / "packages"))
    for status, interrupted, gap, covered in [
        (409, "rival", "candidate_http_error", ["reserve"]),
        (400, "probe_invalid", "validation_probe_unavailable", ["reserve", "rival", "retry", "cancel", "repeat"]),
    ]:
        for broken in (True, False):
            project = work / f"drop-{status}-{'wrong' if broken else 'healthy'}"
            project.mkdir()
            (project / "slime.toml").write_text(manifest)
            original = candidate_source(src, "broken") if broken else src
            # A real native candidate closes the connection without a reply.
            (project / "dispatch.slime").write_text(original.replace(
                marker, f"    if reply.status == {status}u32 {{ return }}\n" + marker))
            binary = build(slime, project, project / "out")
            report = check(slime, archive, contract, retained, binary, 1 if broken else 4)
            assert report["confidence_scope"]["covered_requests"] == covered, report
            assert report["confidence_scope"]["contract_checked"] is False, report
            assert gap in report["missing_evidence"], report
            assert report["interrupted_request"] == interrupted, report
            if broken:
                assert report["error_code"] == "E_DURABLE_MISMATCH", report
                assert (report["request_id"], report["expected"], report["actual"]) == ("reserve", 1, 2)
                assert report["first_wrong_effect"]["column"] == "version"
            else:
                assert report["request_id"] == interrupted and report["verdict"] == "inconclusive"


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, default=ROOT / "target/release/slime")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="interrupted-replay-") as tmp:
        run(args.slime.resolve(), Path(tmp))
    print("Verified first failures survive missing later replies and missing validation probes")
