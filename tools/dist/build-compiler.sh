#!/usr/bin/env bash
# Both packagers must stage the executable from this invocation of Cargo.
set -euo pipefail
profile=${1:?expected compiler profile}
platform=${2:?expected host platform}
# Keep local checkout and registry paths out of compiler line tables.
if [[ -z ${CARGO_ENCODED_RUSTFLAGS+x} && -n ${RUSTFLAGS:-} ]]; then
  read -r -a flags <<< "${RUSTFLAGS:-}"
  CARGO_ENCODED_RUSTFLAGS=$(IFS=$'\x1f'; printf '%s' "${flags[*]}")
fi
for mapping in "$HOME=/home/build" "${CARGO_HOME:-$HOME/.cargo}=/cargo" "$(pwd -P)=/src/slime"; do
  CARGO_ENCODED_RUSTFLAGS+="${CARGO_ENCODED_RUSTFLAGS:+$'\x1f'}--remap-path-prefix=$mapping"
done
export CARGO_ENCODED_RUSTFLAGS
# The compiler also links native sources from the Cargo registry.
export CFLAGS="${CFLAGS:-} -fdebug-prefix-map=${CARGO_HOME:-$HOME/.cargo}=/cargo"
# Cargo tracks option_env! in both the CLI and LLVM driver. A missing
# resource must never make a distributed binary consult this checkout.
export SLIME_PACKAGED=1
export CARGO_PROFILE_RELEASE_DEBUG=line-tables-only
if [[ "$platform" == macos-* ]]; then
  export CARGO_PROFILE_RELEASE_SPLIT_DEBUGINFO=packed
fi
args=(--locked --release -p slime-cli --bin slime --message-format=json-render-diagnostics)
build=(cargo build "${args[@]}")
case "$profile" in
  standard)
    if [[ "$platform" == linux-x86_64 ]]; then
      # Group similar functions within DEFLATE's 32 KiB window. Restrict
      # section ordering to the final link of the installer executable.
      build=(cargo rustc "${args[@]}" --
        '-Clink-arg=-Wl,--bp-compression-sort-section=.text.*')
    fi
    ;;
  compact)
    export CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
    build+=(--offline --config tools/dist/linux-kit.toml)
    case "$platform" in
      macos-arm64) build+=(--config tools/dist/macos-kit.toml) ;;
      linux-x86_64)
        # Let LLD fold identical sections only when their addresses are insignificant.
        CARGO_ENCODED_RUSTFLAGS+=$'\x1f-Clink-arg=-Wl,--icf=safe'
        build+=(--config tools/dist/linux-x86-kit.toml)
        ;;
      *) echo "No compact compiler profile for $platform" >&2; exit 2 ;;
    esac
    ;;
  *) echo "Unknown compiler profile $profile" >&2; exit 2 ;;
esac
"${build[@]}" | python3 -B tools/dist/compiler_path.py
