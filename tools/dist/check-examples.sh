#!/usr/bin/env bash
# Exercise one extracted SDK or development kit without Rust or cached projects.
set -euo pipefail
archive=${1:?expected .tar.xz or .tar.gz file}
case "$archive" in
  *.tar.xz) extract=xJf ;;
  *.tar.gz) extract=xzf ;;
  *) echo "Expected a .tar.xz or .tar.gz archive" >&2; exit 2 ;;
esac
repo=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/slime-examples.XXXXXX")
trap 'rm -rf "$work"' EXIT
name=$(basename "${archive%.tar.*}")
root="$work/$name"
tar "$extract" "$archive" -C "$work"
slime="$root/bin/slime"
python3 -B "$repo/tools/dist/test_kit_runtime.py" "$root/share/slime/runtime"
git -C "$repo" archive HEAD examples | tar xf - -C "$work"
if [[ -f "$root/revision" ]]; then
  diff -r "$work/examples" "$root/share/slime/examples"
fi
cd "$work"
mkdir guard home
printf '#!/bin/sh\necho "installed compiler invoked Cargo" >&2\nexit 99\n' > guard/cargo
chmod +x guard/cargo
export HOME="$work/home" PATH="$work/guard:$PATH" SLIME="$slime"
unset SLIME_CACHE_DIR XDG_CACHE_HOME XDG_CONFIG_HOME XDG_DATA_HOME

# A compiler separated from its resources must not silently load its
# build checkout, even when verification runs on that same host.
mkdir -p damaged/bin
cp "$slime" damaged/bin/slime
"$slime" new valid --template dispatch
if damaged/bin/slime new missing --template dispatch >missing.log 2>&1; then
  echo "compiler used templates outside the extracted kit" >&2
  exit 1
fi
grep -F "missing Dispatch resource" missing.log
test ! -e missing
if damaged/bin/slime build valid/apps/dispatch/server --offline --release --out missing-build >missing-http.log 2>&1; then
  echo "compiler used HTTP support outside the extracted kit" >&2
  exit 1
fi
grep -F "installed Slime HTTP library is missing" missing-http.log

for example in examples/*.slime examples/*/slime.toml; do
  project=${example%/slime.toml}
  echo "Offline example $project"
  "$slime" check "$project" --offline
  "$slime" test "$project" --offline
  target=(--lib --target web)
  case "$project" in
    examples/04_landing_flight.slime)
      # This development-only Replay fixture must stay out of release artifacts.
      if "$slime" build "$project" --offline --release --lib --target web >replay.log 2>&1; then
        echo "Replay unexpectedly compiled for release" >&2
        exit 1
      fi
      grep -F 'error[E0590]' replay.log
      continue ;;
    examples/07_cpu_gpu.slime) target+=(--emit-compute) ;;
    examples/dsp_cartridge) target=(--lib --target web-worklet) ;;
    examples/v007_single_file_server.slime) target=(--target native) ;;
  esac
  "$slime" build "$project" --offline --release "${target[@]}" --out "build/${project##*/}"
done
python3 -B "$repo/tools/dist/test_replay_peers.py" "$slime"
bash "$repo/tools/dist/verify-dispatch.sh" "$slime"
bash "$repo/tools/dist/check-upgrade.sh"
bash "$repo/tools/dist/check-second-project.sh"
echo "Offline examples, Dispatch and rollback passed for $name"
