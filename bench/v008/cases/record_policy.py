"""Exercise native recorder limits and publication using a real register and fixed frames."""
import argparse
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent / "purchases"))
from redaction import MARKER, inconclusive, inspect, send_probe
from run import HERE, POLICY, REQUEST, ROOT, build, post, receipt, server


def check(slime, out):
    source = ROOT / "runtime/slime-rt-record/test_runtime_policy.c"
    test = out / "check-policy"
    subprocess.run(["cc", "-std=c11", "-O2", "-pthread", source, "-o", test], check=True)
    subprocess.run([test], cwd=out, check=True, timeout=10)

    binary = build(slime, out / "register", (HERE / "service.slime").read_text())
    policy = out / "policy.toml"
    for i, bad in enumerate([
        b'mode = "alligator"', b'mode = "all"\nmode = "failed"', b'deny_fields = [private]',
        b'deny_fields = ["private" "second"]', b'deny_fields = ["private"] trailing',
        b'deny_fields = []\nredact_fields = ["private"]', b'max_bytes = -1',
        b'max_bytes = 18446744073709551616', b'max_bytes = 100__000',
        b'unknown = true', b'#' * 65537, b'#\0\ndeny_fields = ["private"]',
        b'mode = "off"',
    ]):
        policy.write_bytes(bad)
        archive = out / f"disabled-{i}.slimerun"
        with server(binary, out / f"disabled-{i}.db", archive, policy) as port:
            assert post(port, 4101, REQUEST) == (201, receipt(4101))
        assert not archive.exists(), bad[:80]

    policy.write_text('[record]\nmode = "all"\n[limits]\nmax_bytes = 262_144\n'
                      '[redaction]\ndeny_fields = [\n' + '"unused",' * 155 +
                      '"field#one", # comment\n "X-Private",\n]\n')
    archive = out / "private.slimerun"
    with server(binary, out / "private.db", archive, policy) as port:
        send_probe(port, "/bad", {"X-Private": MARKER})
    header, frames = inspect(archive)
    assert "x-private" in header["redacted_fields"]
    assert frames[0]["headers"]["X-Private"] == "<REDACTED>"
    assert archive.stat().st_mode & 0o777 == 0o600

    for budget in (0, 4096):
        policy.write_text(f"[limits]\nmax_bytes = {budget}\n")
        archive = out / f"limit-{budget}.slimerun"
        with server(binary, out / f"limit-{budget}.db", archive, policy) as port:
            for key in (4101, 4102):
                assert post(port, key, REQUEST) == (201, receipt(key))
        header, _ = inspect(archive)
        assert not header["complete"] and header["incomplete_reason"] == "byte_limit_exceeded"
        assert header["dropped_events"] and header["dropped_bytes"]
        raw = archive.read_bytes()
        used = len(raw) - 20 - int.from_bytes(raw[8:12], "little")
        assert 0 <= used <= budget and (used > 0) == bool(budget)
        inconclusive(slime, binary, archive, POLICY)
    print("Native policy, truncation and publication checks passed")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    check(args.slime.resolve(), args.out.resolve())
