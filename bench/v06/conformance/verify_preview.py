"""Cross-check recorded preview runs against the two compiler identities."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
DATA = HERE / "preview"
sys.path.insert(0, str(HERE.parent / "replay"))
from qualify import compare, read_capture


def run(script, paths):
    output = subprocess.check_output(["node", script, *paths], text=True)
    return [json.loads(line) for line in output.splitlines()]


def main():
    if not __debug__:
        raise RuntimeError("verification requires Python assertions")
    hosts = ("mac", "linux")
    manifest = (DATA / "source.sha256").read_bytes()
    assert hashlib.sha256(manifest).hexdigest() == "3a14b8216b62a7b0d7a7777aee91bce9cdf2ff3e8420aa5b9cecd9168fa21776"
    preview, = run(HERE / "verify-preview.mjs", [DATA / f"{h}.log.txt" for h in hosts])
    traces = run(HERE.parent / "f100/verify-repairs.mjs",
                 [DATA / f"{h}-repairs.jsonl.gz" for h in hosts])
    _, reference, _ = read_capture(HERE.parent / "replay/release-checks")
    assert [(h["platform"], h["arch"]) for h in preview["hosts"]] == [
        ("darwin", "arm64"), ("linux", "x64")]
    for host, build, trace in zip(hosts, preview["hosts"], traces, strict=True):
        compiler, observations, domains = read_capture(DATA / host)
        assert compiler == trace["compiler"] == build["build_sha256"]
        compare(reference, observations)
        assert trace["incremental"] == trace["edits"] == 42
        assert trace["diagnostics"] == 570
        warnings = json.loads((DATA / f"{host}-warnings.json").read_text())
        assert warnings == dict(checks=17, incremental=3, warnings=14, bracePlans=12, suggestions=2)
        print(f"{host}  {compiler}  {domains.total()} repairs  {trace['edits']} edits  "
              f"{trace['elapsed_ms']:.2f} ms total")


if __name__ == "__main__":
    main()
