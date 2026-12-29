#!/usr/bin/env bash
# Keep the symbol companion out of the compiler download.
set -euo pipefail
compiler=${1:?expected Cargo executable}
root=${2:?expected kit root}
out=${3:?expected staging directory}
epoch=${4:?expected source epoch}
name=${root##*/}
symbols="$out/symbols/$name"
mkdir -p "$symbols/bin"
installed="$root/bin/slime"
install -m755 "$compiler" "$installed"

if [[ $(uname -s) == Darwin ]]; then
  debug="$symbols/bin/slime.dSYM"
  # Cargo may expose a relative dSYM symlink. Copy the actual symbol files,
  # leaving local build paths in dsymutil's relocation metadata behind.
  mkdir -p "$debug/Contents/Resources"
  cp "$compiler.dSYM/Contents/Info.plist" "$debug/Contents/"
  cp -R "$compiler.dSYM/Contents/Resources/DWARF" "$debug/Contents/Resources/"
  /usr/bin/strip -x "$installed"
  /usr/bin/codesign --force --sign - "$installed"
  uuid=$(dwarfdump --uuid "$installed" | awk '/^UUID:/ {print $2}')
  [[ -n "$uuid" && "$uuid" == "$(dwarfdump --uuid "$debug" | awk '/^UUID:/ {print $2}')" ]] ||
    { echo "Compiler and dSYM UUIDs differ" >&2; exit 1; }
else
  debug="$symbols/bin/slime.debug"
  objcopy --only-keep-debug "$compiler" "$debug"
  readelf -SW "$debug" | grep -F ' .debug_line ' >/dev/null
  strip "$installed"
  objcopy --add-gnu-debuglink="$debug" "$installed"
fi

python3 -B "$(dirname "$0")/pack_archive.py" symbols "$symbols" "$epoch" "$symbols.tar.gz"
