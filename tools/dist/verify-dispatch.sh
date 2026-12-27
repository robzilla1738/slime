#!/usr/bin/env bash
# Exercise the installed resources only. No repository, Rust or GPU required.
set -euo pipefail
bin="${1:?absolute path to installed CLI}"
[[ "$bin" = /* && -x "$bin" ]]
export PATH="$(dirname "$bin"):$PATH" SLIME_BIN="$bin"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cd "$work"
# Refuse a hidden dependency on a previously populated Cargo cache.
mkdir guard
printf '#!/bin/sh\necho "installed CLI called Cargo" >&2\nexit 99\n' > guard/cargo
chmod +x guard/cargo
export PATH="$work/guard:$PATH"
# Verify the fast CPU-only first result before building any server.
python3 -B - "$bin" <<'PY'
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys
from time import monotonic

binary = sys.argv[1]
start = monotonic()
subprocess.run([binary, "new", "routing", "--template", "dispatch"], check=True)
root = Path("routing/packages/dispatch_score")
subprocess.run([binary, "test", root, "--offline"], check=True)
symbol = "dispatch_score.score"
cli = subprocess.check_output([binary, "context", symbol, "--path", root,
                               "--target", "native", "--json"])
request = dict(jsonrpc="2.0", id=1, method="tools/call", params=dict(name="slime_context",
               arguments=dict(target=symbol, path=str(root), compile_target="native")))
reply = json.loads(subprocess.check_output([binary, "mcp"], input=(json.dumps(request)+"\n").encode()))
report = json.loads(cli)
api = report["api"]
if (reply["id"] != 1 or json.loads(reply["result"]["content"][0]["text"]) != report
        or report["truncated"] or api["compile_target"] != "native"
        or api["source_sha256"] != sha256((root / "src/lib.slime").read_bytes()).hexdigest()
        or api["signature"] != "pub fn score(p: Point, @uniform query: Query) -> Rank"
        or api["attributes"] != ["@cpu_gpu"]
        or "best(best(a, b), c).id == 7u32" not in api["example"]["source"]):
    raise SystemExit("installed Dispatch compiler facts or example mismatch")
elapsed = monotonic() - start
print(f"Dispatch offline CPU test and lookup took {elapsed:.3f} seconds")
if elapsed > 60:
    raise SystemExit("Dispatch first result exceeded 60 seconds")
PY
cd routing
bash apps/dispatch/compute/build.sh | sed 's/^/dispatch compute | /'
python3 -B apps/dispatch/replay/reproduce.py --slime "$bin" --report target/dispatch/proof.json
node apps/dispatch/bundle.mjs target/dispatch/proof.json | sed 's/^/dispatch bundle | /'
test -s target/dispatch/index.html
echo "ISOLATED_DISPATCH: PASS"
