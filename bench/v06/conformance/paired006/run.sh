#!/usr/bin/env bash
# Run from the root of a fresh checkout or a staged source snapshot.
set -euo pipefail
out="${1:?supply an empty output directory}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
export CARGO_NET_OFFLINE=true
cargo build --locked --release -p slime-cli
bin="$PWD/target/release/slime"
python3 tools/dist/check-version.py "$bin"
"$bin" build apps/slime_editor/highlight.slime --release --lib --target web --out target/slime_editor
node --test --test-reporter=tap apps/slime_editor/{save,diagnostics}.test.mjs > "$out/editor.tap"
node bench/v06/conformance/watch-replacements.mjs "$bin" > "$out/replacements.json"
node bench/v06/conformance/edition-warnings.mjs "$bin" > "$out/editions.json"
for i in 1 2; do
  node bench/v06/editor-buffer.mjs "$bin" 1000 20 --combined > "$out/combined-$i.jsonl"
  tail -1 "$out/combined-$i.jsonl"
done
node bench/v06/editor-save.mjs "$bin" 1000 20 > "$out/watch.jsonl"
tail -1 "$out/watch.jsonl"
node bench/v06/watch-repairs.mjs "$bin" 1000 3 > "$out/repairs.jsonl"
tail -1 "$out/repairs.jsonl"
bash tools/dist/package_toolchain.sh --verify-preview > "$out/preview.log"
node bench/v06/conformance/verify-preview.mjs "$out/preview.log" > "$out/verified.json"
