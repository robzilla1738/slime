#!/usr/bin/env bash
# Focused Linux host lifetime checks. Use a Rust toolchain with -Zsanitizer.
# Run separately from the uninstrumented callback and swap deadlines.
set -euo pipefail
cd "$(dirname "$0")/.."

host=$(rustc -vV | awk '/^host: / {print $2}')
if [[ "$host" != *-linux-* || ! -r /proc/self/maps ]]; then
    echo "Executable mapping checks require Linux with readable /proc/self/maps." >&2
    exit 1
fi

rustc -V
export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-Zsanitizer=address -Cdebuginfo=1"
case ":${ASAN_OPTIONS:-}:" in
    *:allocator_may_return_null=*) export ASAN_OPTIONS="${ASAN_OPTIONS:+$ASAN_OPTIONS:}detect_leaks=1:halt_on_error=1" ;;
    *) export ASAN_OPTIONS="${ASAN_OPTIONS:+$ASAN_OPTIONS:}detect_leaks=1:halt_on_error=1:allocator_may_return_null=1" ;;
esac
export RUST_TEST_THREADS=1
# An explicit target keeps build scripts and procedural macros on the host.
check_jit_test() {
    local output
    output=$(cargo test --locked --target "$host" -p slime-cranelift "$@" -- --exact --nocapture) || {
        printf '%s\n' "$output"
        return 1
    }
    printf '%s\n' "$output"
    if ! grep -Eq '^test result: ok\. [1-9][0-9]* passed;' <<<"$output"; then
        echo "No passing test for $*" >&2
        return 1
    fi
}

check_jit_test --lib
check_jit_test --test retired_code executable_pages_follow_the_last_epoch_pin
check_jit_test --test differential sec7_epoch_pinning_concurrent_hot_swap_and_failed_swap
check_jit_test --test differential cached_float_slices_commit_only_on_success
check_jit_test --test dsp_and_live_audit callback_frame_matches_general_marshalling_across_resizes_and_swaps
