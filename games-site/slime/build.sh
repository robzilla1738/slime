#!/bin/sh
# Rebuilds what runs live on the site from its Slime source.
# Usage: SLIME=/path/to/slime sh slime/build.sh
set -e
cd "$(dirname "$0")"
SLIME=${SLIME:-slime}
OUT=$(mktemp -d)
"$SLIME" build show --lib --target web --release --opt speed --host-allocator --emit-shaders --emit-glsl-es --out "$OUT" > "$OUT/log" || { cat "$OUT/log"; exit 1; }
mkdir -p ../web/show
cp "$OUT/show.wasm" ../web/show/
for f in flow metal; do cp "show/src/$f.slime" "../web/show/$f.slime.txt"; done
python3 - "$OUT" <<'PY'
import json, re, sys
out = sys.argv[1]
kit = {}
for e in json.load(open(f"{out}/show.manifest.json"))["glsl_es"]["entry_points"]:
    kit[re.sub(r".*_[0-9]+_", "", e["source_name"])] = {
        "text": open(f"{out}/{e['file']}").read(),
        "blocks": [b["name"] for b in e["uniform_blocks"]],
        "textures": [t["name"] for t in sorted(e["textures"], key=lambda t: t["binding"])],
    }
json.dump(kit, open("../web/show/shaders.json", "w"))
PY
ls -l ../web/show
