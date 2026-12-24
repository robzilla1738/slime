#!/usr/bin/env bash
# Produce a relocatable Linux SDK from a pinned git tree.
set -euo pipefail
cd "$(dirname "$0")/../.."
[[ $(uname -sm) == 'Linux x86_64' ]] || { echo 'Linux x86_64 required' >&2; exit 2; }
rev=$(git rev-parse HEAD)
git diff --quiet HEAD -- || { echo 'Build from a clean revision' >&2; exit 2; }
epoch=$(git show -s --format=%ct HEAD)
work=$(mktemp -d)
git archive HEAD | tar xf - -C "$work"
out="$PWD/dist"
mkdir -p "$out"
# An explicit cargo target directory may hold cached third-party crates.
# Use a fresh source tree and force a rebuild of all workspace crates. Git
# archive file timestamps alone cannot distinguish two pinned revisions.
target=${CARGO_TARGET_DIR:-$work/target}
[[ "$target" = /* ]] || target="$PWD/$target"
cd "$work"
find crates -type f -exec touch {} +
cargo build --target-dir "$target" --release --locked --offline -p slime-cli
compiler="$target/release/slime"
version=$("$compiler" --version | awk '{print $2}')
name="slime-$version-${rev:0:12}-linux-x86_64"
root="$work/$name"
data="$root/share/slime"
mkdir -p "$root/bin" "$data/tools" "$data/runtime"/{slime-rt-native,slime-rt-web,slime-rt-c}
install -m755 "$compiler" "$root/bin/"
install -m755 tools/dist/verify.sh "$root/bin/slime-verify"
install -m755 tools/dist/smoke.sh "$root/bin/slime-smoke"
install -m755 tools/dist/check-upgrade.sh "$root/bin/slime-check-upgrade"
cargo metadata --locked --offline --format-version 1 --filter-platform x86_64-unknown-linux-gnu |
    node tools/dist/notices.mjs "$root/NOTICES.txt"
cp LICENSE docs/v0.3-{upgrade,offline-packages,mesh,wasm-memory,web-rendering}.md docs/v0.3-install.md docs/v0.3-debugging.md docs/errors.md "$root/"
cp -R tools/debug "$data/tools/"
ldd "$root/bin/slime" | sed -E 's/ \(0x[0-9a-f]+\)//g' > "$root/dependencies.txt"
cp tools/bundle_web.mjs "$data/tools/"
cp runtime/slime-rt-web/slime_*.mjs "$data/runtime/slime-rt-web/"
cp runtime/slime-rt-c/slime_rt.{c,h} "$data/runtime/slime-rt-c/"
cp runtime/slime-rt-native/slime_*.{h,c,hpp} "$data/runtime/slime-rt-native/"
cp -R std examples "$data/"
mkdir -p "$data/packages" "$data/bench/v03"/{contracts,fixtures,oracles}
cp -R packages/{priority_queue,owned_index,stream_parser} "$data/packages/"
cp bench/v03/contracts/w6_graph_pq.json "$data/bench/v03/contracts/"
cp bench/v03/fixtures/w6_{dev_graphs.json,development.mjs} "$data/bench/v03/fixtures/"
cp bench/v03/oracles/oracles.mjs "$data/bench/v03/oracles/"
printf '%s\n' "$rev" > "$root/revision"
node tools/dist/package-lens.mjs "$root" "$epoch"
(cd "$root" && find . -type f ! -name files.sha256 -print0 | LC_ALL=C sort -z | xargs -0 sha256sum > files.sha256)
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$epoch" -cf - "$name" | gzip -n > "$out/$name.tar.gz"
(cd "$out" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
check=$(mktemp -d)
tar xzf "$out/$name.tar.gz" -C "$check"
"$check/$name/bin/slime-smoke"
echo "$out/$name.tar.gz"
