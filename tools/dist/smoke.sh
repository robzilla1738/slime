#!/usr/bin/env bash
# Test the installed tree outside the source checkout. Keep artifacts for inspection.
set -euo pipefail
prefix=$(cd "$(dirname "$0")/.." && pwd)
"$prefix/bin/slime-verify"
"$prefix/bin/slime-lens" smoke
slime="$prefix/bin/slime"
work=$(mktemp -d)
echo "Testing in $work"
cd "$work"
for kind in app game lib; do
    "$slime" new "demo_$kind" --template "$kind"
    "$slime" check "demo_$kind"
done
"$slime" test demo_app/main.slime
"$slime" test demo_game/main.slime
"$slime" test demo_lib/lib.slime
"$slime" build demo_app/main.slime --target native --release --out native
"$slime" build demo_lib/lib.slime --lib --target c --release --out library
"$slime" build demo_game/main.slime --target web --bundle-html --release --out browser
test "$(native/main)" = 42
cat >client.c <<'C'
#include "lib.h"
int main(void) {
    VecPair a = {3.0f, 4.0f};
    VecPair b = {2.0f, -1.0f};
    return slime_dot2(a, b) == 2.0f && slime_energy_x2(3, 4) == 48 ? 0 : 1;
}
C
clang -std=c11 -Wall -Werror -Ilibrary client.c library/liblib.a -lm -o client
./client
test -s browser/main.html
# Exercise a path dependency and a locked offline rebuild.
cat >>demo_app/slime.toml <<'TOML'

[dependencies]
demo_lib = { path = "../demo_lib" }
TOML
sed -i '/^@!budget/a use demo_lib.{VecPair, dot2}' demo_app/main.slime
cat >>demo_app/main.slime <<'SLIME'
test "offline dependency" {
    let v = VecPair { x: 3.0, y: 4.0 }
    assert dot2(v, v) == 25.0
}
SLIME
"$slime" build demo_app --offline --release --out linked
test "$(linked/demo_app)" = 42
"$slime" test demo_app --offline --locked
"$slime" check demo_app --offline --locked
printf 'fn broken() -> u32 { false }\n' > broken.slime
if "$slime" check broken.slime >diagnostic.log 2>&1; then
    echo "accepted a deliberate type mismatch" >&2
    exit 1
fi
grep -F 'broken.slime:1:' diagnostic.log
# A read-only installation must never receive test outputs or lockfile edits.
mkdir target
cp -R "$prefix/share/slime"/{packages,std,bench} .
SLIME_BIN="$slime" node packages/priority_queue/tests/graphs.mjs
SLIME="$slime" node packages/owned_index/check.mjs
SLIME="$slime" node packages/stream_parser/check.mjs
"$prefix/bin/slime-verify"
SLIME="$slime" "$prefix/bin/slime-check-upgrade"
echo "Installed toolchain smoke test passed"
