#!/usr/bin/env sh
# Stage F: Package a native macOS Slime desktop binary into a valid `.app` bundle.
# Apple Developer ID signing is deferred to the developer's certificate; by default
# this applies an ad-hoc signature (`codesign --sign -`) when codesign is available.
set -eu

BIN=""
NAME=""
BUNDLE_ID=""
OUT=""
VERSION="0.0.9"
ICON=""
SIGN="-"
VERIFY=0
DYLIBS=""

while [ "$#" -gt 0 ]; do
    case "$1" in
        --bin)     BIN="$2"; shift 2 ;;
        --name)    NAME="$2"; shift 2 ;;
        --id)      BUNDLE_ID="$2"; shift 2 ;;
        --out)     OUT="$2"; shift 2 ;;
        --version) VERSION="$2"; shift 2 ;;
        --icon)    ICON="$2"; shift 2 ;;
        --dylib)   DYLIBS="${DYLIBS}${DYLIBS:+
}$2"; shift 2 ;;
        --sign)    SIGN="$2"; shift 2 ;;
        --verify)  VERIFY=1; shift ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

if [ -z "$BIN" ] || [ -z "$NAME" ] || [ -z "$BUNDLE_ID" ] || [ -z "$OUT" ]; then
    echo "usage: $0 --bin <path> --name <AppName> --id <bundle.id> --out <out.app> [--version <ver>] [--icon <icon.icns>] [--dylib <path>...] [--sign <id|->] [--verify]" >&2
    exit 2
fi
if [ ! -f "$BIN" ]; then
    echo "binary not found: $BIN" >&2
    exit 1
fi

MACOS_DIR="$OUT/Contents/MacOS"
RES_DIR="$OUT/Contents/Resources"
FW_DIR="$OUT/Contents/Frameworks"

rm -rf "$OUT"
mkdir -p "$MACOS_DIR" "$RES_DIR"
cp "$BIN" "$MACOS_DIR/$NAME"
chmod 755 "$MACOS_DIR/$NAME"

xml_escape() {
    printf '%s' "$1" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g'
}

ESC_NAME=$(xml_escape "$NAME")
ESC_ID=$(xml_escape "$BUNDLE_ID")
ESC_VERSION=$(xml_escape "$VERSION")

ICON_ENTRY=""
if [ -n "$ICON" ]; then
    if [ ! -f "$ICON" ]; then
        echo "icon not found: $ICON" >&2
        exit 1
    fi
    ICON_BASE=$(basename "$ICON")
    ESC_ICON=$(xml_escape "$ICON_BASE")
    cp "$ICON" "$RES_DIR/$ICON_BASE"
    ICON_ENTRY="    <key>CFBundleIconFile</key>
    <string>${ESC_ICON}</string>"
fi

if [ -n "$DYLIBS" ]; then
    mkdir -p "$FW_DIR"
    printf '%s\n' "$DYLIBS" | while IFS= read -r lib; do
        [ -n "$lib" ] || continue
        if [ ! -f "$lib" ]; then
            echo "dylib not found: $lib" >&2
            exit 1
        fi
        base=$(basename "$lib")
        cp "$lib" "$FW_DIR/$base"
        chmod 755 "$FW_DIR/$base"
        if command -v install_name_tool >/dev/null 2>&1; then
            install_name_tool -id "@rpath/$base" "$FW_DIR/$base"
        fi
    done
    if command -v install_name_tool >/dev/null 2>&1; then
        install_name_tool -add_rpath "@executable_path/../Frameworks" "$MACOS_DIR/$NAME" 2>/dev/null || true
    fi
fi

cat > "$OUT/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>${ESC_NAME}</string>
    <key>CFBundleIdentifier</key>
    <string>${ESC_ID}</string>
    <key>CFBundleName</key>
    <string>${ESC_NAME}</string>
    <key>CFBundleDisplayName</key>
    <string>${ESC_NAME}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${ESC_VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${ESC_VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
${ICON_ENTRY}
</dict>
</plist>
EOF

if [ "$VERIFY" -eq 1 ] && command -v plutil >/dev/null 2>&1; then
    plutil -lint "$OUT/Contents/Info.plist" >/dev/null
fi

if [ -n "$SIGN" ] && [ "$SIGN" != "none" ] && command -v codesign >/dev/null 2>&1; then
    codesign --force --deep --sign "$SIGN" "$OUT"
    if [ "$VERIFY" -eq 1 ]; then
        codesign --verify --deep --strict "$OUT"
    fi
fi
