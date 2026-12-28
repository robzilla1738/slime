#!/usr/bin/env bash
# Local interop with a disposable test CA and the actual Slime TLS adapter.
set -euo pipefail
cd "$(dirname "$0")/../../.."
tls=runtime/slime-rt-tls
out=${1:-target/tls-interop}
mkdir -p "$(dirname "$out")"
if [[ $(uname -s) == Darwin ]] && command -v brew >/dev/null; then
  prefix=$(brew --prefix openssl@3)
  export PATH="$prefix/bin:$PATH"
  export PKG_CONFIG_PATH="$prefix/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
fi
read -ra flags <<<"$(pkg-config --cflags --libs openssl)"
"${CC:-clang}" -DSLIME_USE_OPENSSL -O2 -std=c11 "$tls/slime_tls.c" "$tls/tls_interop_server.c" \
  -I"$tls" -o "$out" -lpthread "${flags[@]}"
python3 -B "$tls/verify_tls_interop.py" "$out"
