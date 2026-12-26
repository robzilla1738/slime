"""Compare emitted bytes across hosts, and portable gzip counts across different host compressors."""
from pathlib import Path
import json
import re
import sys

# Acceptance limits are independent of the build script.
CLIENTS = {"Apex-Vela": 250000, "Atlas": 500000, "Editor": 300000, "Orbit": 50000,
           "Relay": 200000, "Studio": 100000, "Undertow": 30000}
SERVICE_FILES = {
    ("Relay", "client"): {"index.html", "client.mjs", "engine.mjs", "relay.wasm"},
    ("Relay", "server"): {"server.mjs", "engine.mjs", "relay.wasm"},
    ("Editor", "client"): {"index.html", "app.mjs", "editor.css", "highlight.wasm",
                           "highlight.mjs", "slime_host.mjs"},
    ("Editor", "server"): {"server.mjs"},
}
SERVICES = {"Relay", "Editor"}


def manifest(file):
    apps = json.loads(Path(file).read_text())["apps"]
    if set(apps) != set(CLIENTS):
        raise ValueError(f"{file}: unexpected application set {sorted(apps)}")
    entries = {}
    for app, data in apps.items():
        roles = {"client", "server"} if app in SERVICES else {"client"}
        if set(data) != roles | {"limit"}:
            raise ValueError(f"{file}: incomplete roles for {app}")
        if data["limit"] != CLIENTS[app]:
            raise ValueError(f"{file}: changed budget for {app}")
        for role in roles:
            delivery = data[role]
            expected = SERVICE_FILES.get((app, role), {app + ".html"})
            names = [re.sub(r"^slime_host\.[0-9a-f]+\.mjs$", "slime_host.mjs", item["file"])
                     for item in delivery["files"]]
            if set(names) != expected or len(names) != len(expected):
                raise ValueError(f"{file}: unexpected file list for {app}/{role}")
            for metric in ("raw", "gzip", "referenceGzip", "brotli"):
                sizes = [row[metric] for row in delivery["files"]]
                if not sizes or min(sizes) <= 0 or sum(sizes) != delivery[metric]:
                    raise ValueError(f"{file}: inconsistent {metric} total for {app}/{role}")
            if role == "client" and max(delivery["gzip"], delivery["referenceGzip"]) > data["limit"]:
                raise ValueError(f"{file}: exceeded budget for {app}")
            for item in delivery["files"]:
                key = (app, role, item["file"])
                if key in entries or item["raw"] <= 0 or not re.fullmatch("[0-9a-f]{64}", item["sha256"]):
                    raise ValueError(f"{file}: invalid entry {key}")
                entries[key] = (item["raw"], item["sha256"], item["referenceGzip"])
    return entries


if __name__ == "__main__":
    _, first, second = sys.argv
    a, b = manifest(first), manifest(second)
    changed = [p for p in sorted(a.keys() | b.keys()) if a.get(p) != b.get(p)]
    for key in changed:
        print("/".join(key), a.get(key), b.get(key), file=sys.stderr)
    if changed:
        raise SystemExit("Cross-host showcase artifacts differ")
    print(f"Matched {len(CLIENTS)} clients and {len(SERVICES)} services across {len(a)} entries.")
