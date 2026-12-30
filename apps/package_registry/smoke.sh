#!/usr/bin/env bash
# End-to-end Slime registry snapshot server smoke test using a committed test-only
# signed fixture registry. Requires a built slime compiler (SLIME or target/release/slime).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
slime="${SLIME:-$root/target/release/slime}"
[[ -x "$slime" ]] || { echo "missing slime binary: $slime" >&2; exit 1; }
work="$(mktemp -d "${TMPDIR:-/tmp}/slime-pkg-registry.XXXXXX")"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin"
"$slime" build "$here" --backend native --release --no-strip -o "$work/bin" >/dev/null
tar -xzf "$here/fixture_registry.tar.gz" -C "$work"
python3 - "$work/bin/package_registry" "$work" <<'PY'
import json, os, shutil, signal, subprocess, sys, urllib.request
binary, work = sys.argv[1:]
db = os.path.join(work, "tables.sqlite")
reg = os.path.join(work, "registry")
env = dict(os.environ, SLIME_GRANT_DB=db, SLIME_GRANT_NET="loopback",
           SLIME_GRANT_FS_ROOT=work, SLIME_GRANT_FS_RO="1")
def start(args):
    p = subprocess.Popen([binary, "--db", db] + args, cwd=work, env=env,
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    port = p.stdout.readline().strip()
    if not port.isdigit():
        raise SystemExit(f"server failed to start: {port!r} {p.stderr.read()}")
    return p, int(port)
def get(port, path):
    with urllib.request.urlopen(f"http://127.0.0.1:{port}{path}", timeout=5) as r:
        return r.status, r.read()
p, port = start(["--registry", "registry", "--port", "0"])
index = json.load(open(os.path.join(reg, "index", "math.json")))
digest = index["versions"][0]["sha256"]
checks = [
    ("/registry.json", os.path.join(reg, "registry.json")),
    ("/log/checkpoint.json", os.path.join(reg, "log/checkpoint.json")),
    ("/log/entries.jsonl", os.path.join(reg, "log/entries.jsonl")),
    ("/index/math.json", os.path.join(reg, "index/math.json")),
    (f"/content/sha256/{digest}/src/lib.slime",
     os.path.join(reg, "content", "sha256", digest, "src", "lib.slime")),
]
for path, disk in checks:
    st, body = get(port, path)
    if st != 200 or body != open(disk, "rb").read():
        raise SystemExit(f"imported file mismatch for {path}")
p.send_signal(signal.SIGTERM)
p.wait(timeout=5)
shutil.rmtree(reg)
p, port = start(["--port", "0"])
assert get(port, "/log/entries.jsonl")[1]
assert json.loads(get(port, "/index/math.json")[1])["name"] == "math"
assert b"42" in get(port, f"/content/sha256/{digest}/src/lib.slime")[1]
try:
    get(port, "/missing")
    raise SystemExit("missing path unexpectedly succeeded")
except urllib.error.HTTPError as e:
    assert e.code == 404
p.send_signal(signal.SIGTERM)
p.wait(timeout=5)
print("package_registry smoke: signed registry served from Slime SQLite tables offline OK")
PY
