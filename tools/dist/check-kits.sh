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
sdk=$(tail -1 target/offline-kit.log)
python3 -B bench/v06/w8/check-kit.py "$sdk"
SLIME_DIST_OUT=dist/toolchain bash tools/dist/package_toolchain.sh --verify-compute

checksum=(sha256sum)
if ! command -v sha256sum >/dev/null; then checksum=(shasum -a 256); fi
for kit in "$sdk" dist/toolchain/slime-*.tar.gz; do
  folder=$(dirname "$kit")
  name=$(basename "$kit")
  (cd "$folder" && "${checksum[@]}" -c "$name.sha256")
  # Symbol companions stay gzip for both distribution formats.
  (cd "$folder/symbols" && "${checksum[@]}" -c "${name%.tar.*}.tar.gz.sha256")
  bash tools/dist/check-examples.sh "$kit"
done
