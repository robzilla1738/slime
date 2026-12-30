"""Attribute burst resets using a diagnostic W5 build with observed accept ports."""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import subprocess

from w5 import APP, ROOT


def instrument(*, admission=False):
    src = APP.read_text()
    start = src.index("fn accept_into_slot(")
    src = src[:start] + src[start:].replace(
        "Option<TcpStream> uses { Net, Clock }",
        "Option<TcpStream> uses { Net, Clock, Console }", 1)
    # Keep the admission and overload paths separate. No request data is logged.
    sites = [
        ("let (extra, _) = pair;", "extra", "full"),
        ("let (s, _) = pair", "s", "slot"),
        ("let (extra, _) = pair", "extra", "wait"),
    ]
    assert src.count("listener.accept(") == 4
    for (old, stream, site), count in zip(sites, (1, 1, 2), strict=True):
        assert src.count(old) == count, old
        trace = f'let ({stream}, peer) = pair; let mut msg = String.from("accept {site} "); '
        trace += "push_u64_dec(mut msg, peer.port().to_u64()); Console.eprintln(msg.as_str());"
        src = src.replace(old, trace)
    if admission:
        # Only split the waits in the admission regression. Burst attribution
        # still uses the original "accept wait <port>" diagnostic protocol.
        for delay, site in [(10000000, "idle"), (1000000, "busy")]:
            start = src.index(f"match listener.accept(Clock.deadline_after_ns({delay}u64))")
            src = src[:start] + src[start:].replace('"accept wait "', f'"accept {site} "', 1)
        assert '"accept wait "' not in src
    return src


def summarize(trace):
    """Compare client and server port observations without inferring reused identities."""
    paths = Counter()
    accepts = Counter()
    for line in trace["accepts"]:
        tag, site, port = line.split()
        assert tag == "accept" and site in {"slot", "full", "wait"}
        assert 0 < int(port) <= 65535
        accepts[int(port)] += 1
        paths[site] += 1

    ports = dict(trace["ports"])
    assert ports and len(ports) == len(trace["ports"])
    assert all(type(p) is int and 0 < p <= 65535 for p in ports.values())
    ids = []
    for wave in trace["bursts"]:
        assert wave["fresh"] == 80
        ids.extend(str(wave["firstId"] + i) for i in range(80))
    assert set(ports) == set(ids) and len(ports) == len(ids)
    failed = set()
    for failure in trace["failures"]:
        if failure["key"].startswith("burst/"):
            key = failure["id"]
            assert key not in failed and failure["localPort"] == ports[key]
            failed.add(key)

    uses = Counter(ports.values())
    buckets = Counter()
    for key, port in ports.items():
        group = "failed" if key in failed else "control"
        if accepts[port] == 0:
            buckets[group + "_absent"] += 1
        elif uses[port] > 1 or accepts[port] > 1:
            buckets[group + "_ambiguous"] += 1
        else:
            buckets[group + "_matched"] += 1
    assert buckets["control_matched"] > 0 and buckets["control_absent"] == 0, buckets
    return dict(paths=paths, burst_connections=len(ids), outcomes=buckets,
                other_failures=len(trace["failures"]) - len(failed))


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Enable Python assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--admission-only", action="store_true",
                        help="Check both blocking accept paths and all 128 sockets without the load run")
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True)
    source = out / "slime_order.slime"
    source.write_text(instrument(admission=args.admission_only))
    (out / "slime.toml").write_text('[package]\nname = "slime_order"\nedition = "0.4"\n')
    subprocess.run([args.slime.resolve(), "build", source, "--backend", "native", "--release",
                    "--fault-inject", "-o", out], check=True, timeout=600)
    env = dict(os.environ, SLIME_ORDER_BIN=str(out / "slime_order"),
               EXTRAS_JSON=str(out / "run.json"), SLIME_W5_ACCEPT_TRACE=str(out / "trace.json"))
    if args.admission_only:
        subprocess.run(["node", "--test", ROOT / "apps/order_service/slime_native/verify_connections.mjs"],
                       env=dict(env, SLIME_W5_WAIT_TRACE="1"), cwd=ROOT, check=True)
        raise SystemExit(0)
    result = subprocess.run(["node", ROOT / "apps/order_service/slime_native/verify_extras.mjs"],
                            env=env, cwd=ROOT)
    trace = out / "trace.json"
    if trace.exists():
        summary = summarize(json.loads(trace.read_text()))
        (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(summary)
    elif not result.returncode:
        raise RuntimeError("Missing peer observations")
    raise SystemExit(result.returncode)
