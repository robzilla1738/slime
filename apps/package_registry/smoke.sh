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
python3 - "$work/bin/package_registry" "$work" "$here/fixture_registry.tar.gz" <<'PY'
import json, os, shutil, signal, subprocess, sys, urllib.request
binary, work, fixture_tar = sys.argv[1:]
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
orig_registry = get(port, "/registry.json")[1]
orig_log = get(port, "/log/entries.jsonl")[1]
assert orig_log
assert json.loads(get(port, "/index/math.json")[1])["name"] == "math"
assert b"42" in get(port, f"/content/sha256/{digest}/src/lib.slime")[1]
cat_all = json.loads(get(port, "/catalog")[1])["packages"]
assert [c["name"] for c in cat_all] == ["math"], f"unexpected catalog: {cat_all}"
cat_hit = json.loads(get(port, "/catalog/search?q=math")[1])["packages"]
assert [c["name"] for c in cat_hit] == ["math"], f"unexpected search hit: {cat_hit}"
cat_miss = json.loads(get(port, "/catalog/search?q=nonexistent_pkg_xyz")[1])["packages"]
assert cat_miss == [], f"unexpected miss result: {cat_miss}"
cat_sqli = json.loads(get(port, "/catalog/search?q='%20OR%201=1--")[1])["packages"]
assert cat_sqli == [], f"SQLi probe matched: {cat_sqli}"
cat_one = json.loads(get(port, "/catalog/packages/math")[1])
assert cat_one["name"] == "math" and cat_one["version"] == index["versions"][-1]["version"]
for bad_path, want in [("/catalog/packages/missing", 404), ("/catalog/search?q=%00", 400)]:
    try:
        get(port, bad_path)
        raise SystemExit(f"{bad_path} unexpectedly succeeded")
    except urllib.error.HTTPError as e:
        assert e.code == want, f"{bad_path}: expected {want}, got {e.code}"
post_req = urllib.request.Request(f"http://127.0.0.1:{port}/catalog/search", method="POST")
try:
    urllib.request.urlopen(post_req, timeout=5)
    raise SystemExit("POST /catalog/search unexpectedly succeeded")
except urllib.error.HTTPError as e:
    assert e.code == 405, f"POST expected 405, got {e.code}"
try:
    get(port, "/missing")
    raise SystemExit("missing path unexpectedly succeeded")
except urllib.error.HTTPError as e:
    assert e.code == 404
p.send_signal(signal.SIGTERM)
p.wait(timeout=5)
# Verify a partial/failing import rolls back atomically instead of wiping or corrupting tables.
bad_reg = os.path.join(work, "bad_registry")
os.makedirs(os.path.join(bad_reg, "log"), exist_ok=True)
with open(os.path.join(bad_reg, "registry.json"), "wb") as f:
    f.write(b'{"poisoned":true}\n')
with open(os.path.join(bad_reg, "log", "entries.jsonl"), "wb") as f:
    f.write(b"\xff\xfe\n")
bad = subprocess.run([binary, "--db", db, "--registry", "bad_registry", "--port", "0"],
                     cwd=work, env=env, capture_output=True, text=True, timeout=10)
if bad.returncode != 12:
    raise SystemExit(f"expected exit 12 on failed import, got {bad.returncode}: {bad.stderr}")
p, port = start(["--port", "0"])
assert get(port, "/registry.json")[1] == orig_registry, "registry.json changed on failed import"
assert get(port, "/log/entries.jsonl")[1] == orig_log, "log/entries.jsonl changed on failed import"
assert json.loads(get(port, "/index/math.json")[1])["name"] == "math", "index/math.json lost on failed import"
assert [c["name"] for c in json.loads(get(port, "/catalog/search?q=math")[1])["packages"]] == ["math"], "catalog_packages lost on failed import"
assert b"42" in get(port, f"/content/sha256/{digest}/src/lib.slime")[1], "content blob lost on failed import"
p.send_signal(signal.SIGTERM)
p.wait(timeout=5)
# Verify a suffix-sharing key like "filename" cannot hijack "name", and escapes decode cleanly.
spoof_reg = os.path.join(work, "spoof_registry")
os.makedirs(spoof_reg, exist_ok=True)
subprocess.run(["tar", "-xzf", fixture_tar, "-C", spoof_reg], check=True)
idx_path = os.path.join(spoof_reg, "registry", "index", "math.json")
idx_raw = json.load(open(idx_path))
spoof_obj = {"filename": "spoof_name", "summary": "line1\nline2\t\"ok\""}
spoof_obj.update(idx_raw)
open(idx_path, "w").write(json.dumps(spoof_obj))
spoof_db = os.path.join(work, "spoof.sqlite")
spoof_env = dict(env, SLIME_GRANT_DB=spoof_db)
sp = subprocess.Popen([binary, "--db", spoof_db, "--registry", os.path.join("spoof_registry", "registry"), "--port", "0"],
                      cwd=work, env=spoof_env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
sport = int(sp.stdout.readline().strip())
try:
    math_entry = json.loads(get(sport, "/catalog/packages/math")[1])
    assert math_entry["name"] == "math", f"filename hijacked name: {math_entry}"
    assert math_entry["summary"] == 'line1\nline2\t"ok"', f"escape decode mismatch: {math_entry!r}"
    try:
        get(sport, "/catalog/packages/spoof_name")
        raise SystemExit("spoof_name unexpectedly indexed")
    except urllib.error.HTTPError as e:
        assert e.code == 404
finally:
    sp.send_signal(signal.SIGTERM)
    sp.wait(timeout=5)
print("package_registry smoke: signed registry + catalog search served from Slime SQLite tables offline OK (rollback + JSON boundary verified)")
PY
