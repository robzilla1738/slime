#!/usr/bin/env bash
# Produce a relocatable, self-contained (< 10 MB) offline Slime SDK tarball
# for the current host (Linux x86-64 or macOS ARM64) from a pinned git commit.
set -euo pipefail
cd "$(dirname "$0")/../.."

host="$(uname -sm)"
case "$host" in
  "Linux x86_64")
    platform="linux-x86_64"
    rust_target="x86_64-unknown-linux-gnu"
    platform_label="Linux"
    ;;
  "Darwin arm64")
    platform="macos-arm64"
    rust_target="aarch64-apple-darwin"
    platform_label="macOS"
    ;;
  *)
    echo "Unsupported host platform: $host (expected Linux x86_64 or Darwin arm64)" >&2
    exit 2
    ;;
esac

rev="$(git rev-parse HEAD)"
git diff --quiet HEAD -- || { echo "Build from a clean revision" >&2; exit 2; }
epoch="$(git show -s --format=%ct HEAD)"
work="$(mktemp -d "${TMPDIR:-/tmp}/slime-kit.XXXXXX")"
trap 'rm -rf "$work"' EXIT
git archive HEAD | tar xf - -C "$work"
out="$PWD/dist"
mkdir -p "$out"

# An explicit cargo target directory may hold cached third-party crates.
# Touch archived crate sources so a fresh revision always rebuilds cleanly.
target="${CARGO_TARGET_DIR:-$work/target}"
[[ "$target" = /* ]] || target="$PWD/$target"
cd "$work"
find crates -type f -exec touch {} +
cargo build --target-dir "$target" --release --locked --offline -p slime-cli
compiler="$target/release/slime"
version="$("$compiler" --version | awk '{print $2}')"
name="slime-$version-${rev:0:12}-$platform"
root="$work/$name"
data="$root/share/slime"
mkdir -p "$root/bin" "$data/tools" "$data/runtime"/{slime-rt-native,slime-rt-web,slime-rt-c}
install -m755 "$compiler" "$root/bin/slime"
if [[ "$platform" == "macos-arm64" ]]; then
  /usr/bin/strip -x "$root/bin/slime"
  /usr/bin/codesign --force --sign - "$root/bin/slime"
else
  strip "$root/bin/slime"
fi
install -m755 tools/dist/verify.sh "$root/bin/slime-verify"
install -m755 tools/dist/smoke.sh "$root/bin/slime-smoke"
install -m755 tools/dist/check-upgrade.sh "$root/bin/slime-check-upgrade"

cargo metadata --locked --offline --format-version 1 --filter-platform "$rust_target" |
  node tools/dist/notices.mjs "$root/NOTICES.txt" "$platform_label"

cp LICENSE docs/v0.3-{upgrade,offline-packages,mesh,wasm-memory,web-rendering}.md docs/v0.3-install.md docs/v0.3-debugging.md docs/errors.md "$root/"
cp -R tools/debug tools/text "$data/tools/"
install -m755 tools/test_std.sh "$data/tools/test_std.sh"
if [[ "$platform" == "linux-x86_64" ]]; then
  ldd "$root/bin/slime" | sed -E 's/ \(0x[0-9a-f]+\)//g' > "$root/dependencies.txt"
else
  otool -L "$root/bin/slime" > "$root/dependencies.txt"
fi
cp tools/bundle_web.mjs "$data/tools/"
cp runtime/slime-rt-web/slime_*.mjs "$data/runtime/slime-rt-web/"
cp runtime/slime-rt-c/slime_rt.{c,h} "$data/runtime/slime-rt-c/"
cp runtime/slime-rt-native/slime_*.{h,c,hpp} runtime/slime-rt-native/test_streams.c "$data/runtime/slime-rt-native/"
cp -R std examples "$data/"
mkdir -p "$data/packages" "$data/bench/v03"/{contracts,fixtures,oracles}
cp -R packages/{priority_queue,owned_index,stream_parser} "$data/packages/"
# Make share/slime/packages/stream_parser standalone when copied without sibling share/slime/std.
cp -R std "$data/packages/stream_parser/std"
python3 - "$data/packages/stream_parser" <<'PY'
import pathlib, sys
pkg = pathlib.Path(sys.argv[1])
for name, old, new in [
    ("slime.toml", "../../std", "std"),
    ("check.mjs", "../../std", "./std"),
]:
    p = pkg / name
    text = p.read_text()
    assert old in text, f"expected {old!r} in {p}"
    p.write_text(text.replace(old, new, 1))
PY
rm -f "$data/packages/stream_parser/slime.lock"
"$compiler" build "$data/packages/stream_parser" --offline --lib --target web --out "$work/stream-parser-lock" >/dev/null
cp bench/v03/contracts/w6_graph_pq.json "$data/bench/v03/contracts/"
cp bench/v03/fixtures/w6_{dev_graphs.json,development.mjs} "$data/bench/v03/fixtures/"
cp bench/v03/oracles/oracles.mjs "$data/bench/v03/oracles/"
printf '%s\n' "$rev" > "$root/revision"

if [[ "$platform" == "linux-x86_64" ]]; then
  node tools/dist/package-lens.mjs "$root" "$epoch"
else
  echo "Note: skipping W8 Lens SDK member embedding on $platform (bench/v03/w8/archive.mjs pins linux-x64)."
fi

python3 - "$root" "$epoch" "$out/$name.tar.gz" <<'PY'
import gzip, hashlib, os, pathlib, sys, tarfile

root = pathlib.Path(sys.argv[1])
epoch = int(sys.argv[2])
archive_path = pathlib.Path(sys.argv[3])
prefix = root.name

files = sorted(
    p for p in root.rglob("*")
    if p.is_file() and p.name != "files.sha256"
)
manifest = root / "files.sha256"
with manifest.open("w", newline="\n") as fh:
    for p in files:
        digest = hashlib.sha256(p.read_bytes()).hexdigest()
        rel = "./" + p.relative_to(root).as_posix()
        fh.write(f"{digest}  {rel}\n")

all_entries = sorted(p for p in root.rglob("*"))
with archive_path.open("wb") as raw:
    with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0, compresslevel=9) as gz:
        with tarfile.open(fileobj=gz, mode="w", format=tarfile.GNU_FORMAT) as tf:
            def add_path(p, arcname):
                st = p.lstat()
                info = tarfile.TarInfo(arcname)
                info.uid = 0
                info.gid = 0
                info.uname = ""
                info.gname = ""
                info.mtime = epoch
                if p.is_dir():
                    info.type = tarfile.DIRTYPE
                    info.mode = 0o755
                    tf.addfile(info)
                elif p.is_symlink():
                    info.type = tarfile.SYMTYPE
                    info.linkname = os.readlink(p)
                    info.mode = 0o777
                    tf.addfile(info)
                else:
                    info.type = tarfile.REGTYPE
                    info.mode = 0o755 if (st.st_mode & 0o111) else 0o644
                    info.size = st.st_size
                    with p.open("rb") as fh:
                        tf.addfile(info, fh)
            add_path(root, prefix)
            for p in all_entries:
                add_path(p, f"{prefix}/{p.relative_to(root).as_posix()}")

digest = hashlib.sha256(archive_path.read_bytes()).hexdigest()
(archive_path.parent / f"{archive_path.name}.sha256").write_text(f"{digest}  {archive_path.name}\n")
size = archive_path.stat().st_size
print(f"Built {archive_path} ({size} bytes, sha256={digest})")
if size >= 10_000_000:
    raise SystemExit(f"ERROR: offline kit exceeds 10 MB decimal budget: {size} bytes")
PY

check="$(mktemp -d "${TMPDIR:-/tmp}/slime-kit-check.XXXXXX")"
trap 'rm -rf "$work" "$check"' EXIT
tar xzf "$out/$name.tar.gz" -C "$check"
"$check/$name/bin/slime-smoke"
echo "$out/$name.tar.gz"
