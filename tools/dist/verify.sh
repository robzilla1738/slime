#!/usr/bin/env bash
# Run after verifying the archive digest, from any working directory.
set -euo pipefail
prefix=$(cd "$(dirname "$0")/.." && pwd)
if command -v sha256sum >/dev/null 2>&1; then
    (cd "$prefix" && sha256sum --check --quiet files.sha256)
elif command -v shasum >/dev/null 2>&1; then
    (cd "$prefix" && shasum -a 256 --check --quiet files.sha256)
else
    echo "Missing sha256sum / shasum" >&2
    exit 1
fi

resolve_tool() {
    local candidate
    for candidate in "$@"; do
        if command -v "$candidate" >/dev/null 2>&1; then
            command -v "$candidate"
            return 0
        fi
    done
    return 1
}

has_item() {
    local needle="$1"
    shift
    local existing
    for existing in "$@"; do
        [[ "$existing" == "$needle" ]] && return 0
    done
    return 1
}

for command in ar node tar; do
    command -v "$command" >/dev/null 2>&1 || { echo "Missing $command" >&2; exit 1; }
done

clang_candidates=(clang clang-18 clang-19 clang-20 clang-21 clang-22 clang-23)
if ! clang_bin=$(resolve_tool "${clang_candidates[@]}"); then
    echo "Missing clang (checked: ${clang_candidates[*]})" >&2
    exit 1
fi
if [[ "$(basename "$clang_bin")" != "clang" ]]; then
    echo "Found $clang_bin, but Slime invokes unversioned clang on PATH. Install clang or symlink $clang_bin as clang." >&2
    exit 1
fi

cxx_candidates=(clang++ clang++-18 clang++-19 clang++-20 clang++-21 clang++-22 clang++-23)
if ! cxx_bin=$(resolve_tool "${cxx_candidates[@]}"); then
    echo "Missing clang++ (checked: ${cxx_candidates[*]})" >&2
    exit 1
fi
if [[ "$(basename "$cxx_bin")" != "clang++" ]]; then
    echo "Found $cxx_bin, but the Lens SDK invokes unversioned clang++ on PATH. Install clang++ or symlink $cxx_bin as clang++." >&2
    exit 1
fi

clang_major=$("$clang_bin" --version 2>/dev/null | grep -oE '[0-9]+' | head -n 1 || true)
wasm_candidates=(wasm-ld)
if [[ -n "$clang_major" ]] && ! has_item "wasm-ld-$clang_major" "${wasm_candidates[@]}"; then
    wasm_candidates+=("wasm-ld-$clang_major")
fi
for ver in 18 19 20 21 22 23; do
    has_item "wasm-ld-$ver" "${wasm_candidates[@]}" || wasm_candidates+=("wasm-ld-$ver")
done
if ! wasm_ld_bin=$(resolve_tool "${wasm_candidates[@]}"); then
    echo "Missing wasm-ld (checked: ${wasm_candidates[*]})" >&2
    exit 1
fi

# When only a versioned wasm-ld-N exists (e.g. Ubuntu lld-18), verify clang can
# actually link a freestanding wasm32 module without manual symlinks.
if [[ "$(basename "$wasm_ld_bin")" != "wasm-ld" ]]; then
    probe=$(mktemp -d)
    trap 'rm -rf "$probe"' EXIT
    printf 'void _start(void) {}\n' >"$probe/p.c"
    if ! "$clang_bin" --target=wasm32-unknown-unknown -nostdlib -Wl,--no-entry "$probe/p.c" -o "$probe/p.wasm" >/dev/null 2>&1 || [[ ! -s "$probe/p.wasm" ]]; then
        echo "Found $wasm_ld_bin, but clang cannot link wasm32 without unversioned wasm-ld on PATH. Install lld or symlink $wasm_ld_bin as wasm-ld." >&2
        exit 1
    fi
fi

lld_candidates=(ld.lld)
if [[ -n "$clang_major" ]] && ! has_item "ld.lld-$clang_major" "${lld_candidates[@]}"; then
    lld_candidates+=("ld.lld-$clang_major")
fi
for ver in 18 19 20 21 22 23; do
    has_item "ld.lld-$ver" "${lld_candidates[@]}" || lld_candidates+=("ld.lld-$ver")
done
ld_lld_bin=$(resolve_tool "${lld_candidates[@]}" || true)

node -e 'if (Number(process.versions.node.split(".")[0]) < 18) throw Error("Node 18 or newer required")'
"$prefix/bin/slime" --version
if [[ -x "$prefix/bin/slime-lens" ]]; then
    "$prefix/bin/slime-lens" verify
fi
"$clang_bin" --version | head -1
"$wasm_ld_bin" --version
if [[ -n "$ld_lld_bin" ]]; then
    "$ld_lld_bin" --version
fi
node --version
printf 'Verified %s (wasm linker: %s)\n' "$prefix" "$wasm_ld_bin"
