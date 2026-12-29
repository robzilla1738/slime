#!/usr/bin/env bash
# Run in a clean checkout with a populated Cargo cache on a primary host.
set -euo pipefail
export CARGO_NET_OFFLINE=true
python3 -B tools/dist/test_stage_compiler.py
python3 -B tools/dist/test_pack_archive.py
python3 -B tools/dist/test_compare_toolchains.py
for run in 1 2 3; do
  echo "Archived examples and specializations, run $run"
  cargo test --offline --locked -p slime-cli --test reproducible_locks --test specializations
done

bash tools/dist/package-kit.sh | tee target/offline-kit.log
python3 -B bench/v06/w8/check-kit.py "$(tail -1 target/offline-kit.log)"
SLIME_DIST_OUT=dist/toolchain bash tools/dist/package_toolchain.sh --verify-compute

checksum=(sha256sum)
if ! command -v sha256sum >/dev/null; then checksum=(shasum -a 256); fi
for kit in dist/slime-*.tar.gz dist/toolchain/slime-*.tar.gz; do
  for folder in "$(dirname "$kit")" "$(dirname "$kit")/symbols"; do
    (cd "$folder" && "${checksum[@]}" -c "$(basename "$kit").sha256")
  done
  bash tools/dist/check-examples.sh "$kit"
done
