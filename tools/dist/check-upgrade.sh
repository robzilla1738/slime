#!/usr/bin/env bash
# Exercise an installed compiler with a relocatable vendored client.
set -euo pipefail
sibling=$(cd "$(dirname "$0")" && pwd)/slime
if [[ -x "$sibling" ]]; then
    slime=$sibling
else
    slime=$(command -v "${SLIME:-slime}")
fi
[[ "$slime" = /* ]] || slime="$PWD/$slime"
work=$(mktemp -d)
echo "Offline upgrade fixture in $work"
cd "$work"
mkdir client
printf 'use arithmetic.score\npub fn main() -> i32 { score(20) }\n' >client/main.slime
pin() {
    cat >client/slime.toml <<TOML
[package]
name = "client"
version = "1.0.0"
[[bin]]
name = "client"
path = "main.slime"
[dependencies]
arithmetic = { vendor = "$1" }
TOML
}
package() {
    mkdir "$1"
    printf '[package]\nname = "arithmetic"\nversion = "%s"\n' "$1" >"$1/slime.toml"
    printf '%s\n' "$2" >"$1/lib.slime"
    "$slime" vendor "$1" --into client
}
run() {
    local project=$1 out=$2 expected=$3
    shift 3
    "$slime" build "$project" --offline --release --out "$out" "$@" >"$out.log"
    test "$("$out/client")" = "$expected"
}
pin 1.0.0
package 1.0.0 'pub fn score(x: i32) -> i32 { x + 1 }'
package 1.1.0 'pub fn score(x: i32) -> i32 { x + 2 }'
package 2.0.0 'pub fn score(x: bool) -> i32 { if x { 1 } else { 0 } }'
run client original 21
cp -R client rollback
"$slime" upgrade-diff 1.0.0 1.1.0 --consumer client --repin
code=0
"$slime" upgrade-diff 1.0.0 2.0.0 --consumer client --repin >breaking.log || code=$?
test "$code" = 3
pin 1.1.0
if "$slime" check client --locked --offline >stale.log 2>&1; then exit 1; fi
grep -F E0221 stale.log
run client upgraded 22
cp -R client relocated
run relocated fresh 22 --locked
run rollback restored 21 --locked
printf '\n// modified\n' >>relocated/.slime/vendor/arithmetic/1.1.0/lib.slime
if "$slime" check relocated --locked --offline >tampered.log 2>&1; then exit 1; fi
grep -Ei 'digest|checksum|hash|E0221' tampered.log
echo 'Offline install, upgrade, downgrade, relocation and tamper controls passed'
