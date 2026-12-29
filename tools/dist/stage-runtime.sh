#!/usr/bin/env bash
# Installed CLI commands find these sources relative to share/slime.
set -euo pipefail
data="${1:?expected share/slime directory}"
shopt -s nullglob
for dir in runtime/slime-rt-{c,native,io,tasks,record,checkpoint,store,app,tls}; do
  mkdir -p "$data/$dir"
  # Keep library sources, headers and the one installed smoke test below.
  sources=()
  for source in "$dir"/*.{h,c,hpp,m}; do
    [[ "$source" == */test_*.c ]] || sources+=("$source")
  done
  cp "${sources[@]}" "$data/$dir/"
done

# slime-smoke compiles this C driver against the installed streams API.
cp runtime/slime-rt-native/test_streams.c "$data/runtime/slime-rt-native/"

# The installed native app builder also compiles the SDL window adapter.
desktop=runtime/slime-rt-desktop
mkdir -p "$data/$desktop/fonts"
cp "$desktop"/slime_*.{c,h,m} "$data/$desktop/"
cp "$desktop"/fonts/{DejaVuSans.ttf,LICENSE.DejaVu} "$data/$desktop/fonts/"

clap=runtime/slime-rt-clap
mkdir -p "$data/$clap" "$data/skills/slime" "$data/contracts"
cp "$clap"/{slime_clap_shim.c,slime_clap_hotswap.h,LICENSE.clap} "$data/$clap/"
cp -R "$clap/include" "$data/$clap/"
cp skills/slime/SKILL.md "$data/skills/slime/"
cp contracts/v007_ops.toml "$data/contracts/"

# The installed example and slime new use the same explicit file list.
while IFS= read -r file; do
  mkdir -p "$data/$(dirname "$file")"
  cp "$file" "$data/$file"
done < apps/dispatch/example.files

# Native HTTP and WebSocket programs link this host archive offline.
ffi=crates/slime-net/ffi
cargo build --offline --locked --release --manifest-path "$ffi/Cargo.toml" --target-dir "$ffi/target"
mkdir -p "$data/lib"
archive=libslime_net_ffi.a
if [[ "$(uname -s)" == Darwin ]]; then
  # Darwin strip rewrites ar member dates and owner IDs on each invocation.
  # Keep identical runtime payloads byte-comparable across compiler profiles.
  ZERO_AR_DATE=1 /usr/bin/strip -S -x -o "$data/lib/$archive" "$ffi/target/release/$archive"
else
  strip --strip-debug --discard-locals -o "$data/lib/$archive" "$ffi/target/release/$archive"
fi
