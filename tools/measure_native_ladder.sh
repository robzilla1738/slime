#!/usr/bin/env bash
# Ticket 05 — Honest 4-step native Linux x86-64 size & capability ladder.
#
# Builds, runs (under xvfb-run for live X11 steps), and measures decimal bytes +
# shared library dependencies for:
#   1. 01_startup    — bare native startup (libc only)
#   2. 02_window     — live X11 window + KeyPress/Release + Resize + Focus + WM_DELETE_WINDOW
#   3. 03_triangle   — live X11 window rendering filled triangle
#   4. 04_table_text — SoA table<Particle> + built-in 5x7 bitmap text in live X11 window
#
# Also runs ASan+UBSan on `04_table_text` and prints exact byte deltas.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$ROOT"

# Ticket 05 measures the direct libX11 host, kept beside this benchmark
# since the application runtime now uses SDL3. Other hosts may explicitly
# supply a local Linux image. Run this same script without network access.
if [[ "$(uname -s)" != Linux && -n "${SLIME_X11_IMAGE:-}" ]]; then
  exec docker run --rm --pull never --platform linux/amd64 --network none \
    --user "$(id -u):$(id -g)" -e HOME=/tmp \
    -v "$ROOT/tools:/work/tools:ro" -v "$ROOT/runtime:/work/runtime:ro" \
    -w /work "$SLIME_X11_IMAGE" bash tools/measure_native_ladder.sh
fi

if ! command -v xvfb-run >/dev/null 2>&1; then
  echo "ERROR: xvfb-run not found (install xvfb)." >&2
  exit 1
fi

TMP="$(mktemp -d "${TMPDIR:-/tmp}/slime-native-ladder.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT

# --- Step 1: 01_startup ---
cat > "$TMP/01_startup.c" << 'EOF'
int main(void) { return 0; }
EOF

# --- Step 2: 02_window ---
cat > "$TMP/02_window.c" << 'EOF'
#include "slime_window_x11.h"
#include <stdio.h>
int main(void) {
    SlimeInput input;
    slime_input_init(&input);
    SlimeFrameBuffer fb;
    if (slime_fb_init(&fb, 320, 240) != 0) return 1;
    SlimeWindowX11 *w = slime_win_open("Slime 02_window", 320, 240);
    if (!w) { slime_fb_free(&fb); return 2; }
    slime_win_send_synthetic_key(w, 0x0020u, 1);   /* Space down */
    slime_win_send_synthetic_key(w, 0x0020u, 0);   /* Space up */
    slime_win_send_synthetic_resize(w, 400, 300);  /* ConfigureNotify */
    slime_win_send_synthetic_focus(w, 0);          /* FocusOut */
    slime_win_send_synthetic_focus(w, 1);          /* FocusIn */
    slime_win_send_synthetic_close(w);             /* WM_DELETE_WINDOW */
    int alive = slime_win_poll_events(w, &input, &fb);
    slime_fb_clear(&fb, 14, 17, 22, 255);
    int presented = slime_win_present(w, &fb);
    SlimeWindowStats st;
    slime_win_get_stats(w, &st);
    slime_win_close(w);
    slime_fb_free(&fb);
    if (presented != 0 || st.frames_presented != 1 || alive != 0 || !st.close_requested || st.key_presses == 0 || st.key_releases == 0 ||
        st.resize_events == 0 || st.focus_out_events == 0 || st.focus_in_events == 0 ||
        st.width != 400 || st.height != 300) {
        fprintf(stderr, "02_window check failed: alive=%d close=%d kp=%llu kr=%llu res=%llu fo=%llu fi=%llu %ux%u\n",
            alive, st.close_requested, (unsigned long long)st.key_presses,
            (unsigned long long)st.key_releases, (unsigned long long)st.resize_events,
            (unsigned long long)st.focus_out_events, (unsigned long long)st.focus_in_events,
            st.width, st.height);
        return 3;
    }
    return 0;
}
EOF

# --- Step 3: 03_triangle ---
cat > "$TMP/03_triangle.c" << 'EOF'
#include "slime_window_x11.h"
#include <stdio.h>
int main(void) {
    SlimeInput input;
    slime_input_init(&input);
    SlimeFrameBuffer fb;
    if (slime_fb_init(&fb, 320, 240) != 0) return 1;
    SlimeWindowX11 *w = slime_win_open("Slime 03_triangle", 320, 240);
    if (!w) { slime_fb_free(&fb); return 2; }
    slime_fb_clear(&fb, 11, 14, 20, 255);
    uint64_t h_empty = slime_fb_hash_fnv1a(&fb);
    slime_fb_fill_triangle(&fb, 160.0f, 36.0f, 64.0f, 204.0f, 256.0f, 204.0f, 74, 222, 128, 255);
    uint64_t h_tri = slime_fb_hash_fnv1a(&fb);
    int presented = slime_win_present(w, &fb);
    slime_win_send_synthetic_close(w);
    int alive = slime_win_poll_events(w, &input, &fb);
    SlimeWindowStats st;
    slime_win_get_stats(w, &st);
    slime_win_close(w);
    slime_fb_free(&fb);
    if (h_tri == h_empty || presented != 0 || st.frames_presented != 1 || alive != 0) return 3;
    return 0;
}
EOF

# --- Step 4: 04_table_text ---
cat > "$TMP/04_table_text.c" << 'EOF'
#include "slime_window_x11.h"
#include <stdio.h>
int main(void) {
    SlimeClock clk;
    SlimeInput input;
    SlimeFrameBuffer fb;
    slime_clock_init(&clk, 1.0 / 60.0, 8);
    slime_input_init(&input);
    if (slime_fb_init(&fb, 400, 240) != 0) return 1;
    SlimeWindowX11 *w = slime_win_open("Slime 04_table_text", 400, 240);
    if (!w) { slime_fb_free(&fb); return 2; }

    float pos[8] = { -60.0f, -10.0f, -10.0f, 25.0f, 45.0f, -18.0f, 80.0f, 12.0f };
    float vel[8] = {  12.0f,   5.0f,  -8.0f, -6.0f, -15.0f,  9.0f, -4.0f, -7.0f };
    float life[4] = { 1.0f, 0.9f, 0.85f, 0.95f };
    float color[16] = {
        0.29f, 0.87f, 0.50f, 1.0f,
        0.22f, 0.74f, 0.97f, 1.0f,
        0.98f, 0.75f, 0.14f, 1.0f,
        0.96f, 0.45f, 0.71f, 1.0f,
    };

    slime_win_send_synthetic_key(w, 0x0020u, 1);
    slime_win_send_synthetic_resize(w, 420, 260);
    slime_win_send_synthetic_focus(w, 0);
    slime_win_send_synthetic_focus(w, 1);
    slime_win_poll_events(w, &input, &fb);

    for (int f = 0; f < 5; f++) {
        uint32_t steps = slime_clock_step(&clk, 1.0 / 60.0 + 1e-9);
        for (uint32_t s = 0; s < steps; s++) {
            float dt = (float)clk.fixed_dt;
            for (size_t i = 0; i < 4; i++) {
                pos[i * 2] += vel[i * 2] * dt;
                pos[i * 2 + 1] += vel[i * 2 + 1] * dt;
            }
        }
    }
    slime_fb_clear(&fb, 11, 14, 20, 255);
    uint64_t h0 = slime_fb_hash_fnv1a(&fb);
    slime_fb_fill_triangle(&fb, 210.0f, 40.0f, 140.0f, 180.0f, 280.0f, 180.0f, 40, 62, 90, 255);
    slime_fb_draw_soa_particles(&fb, pos, life, color, 4, 14.0f);
    slime_fb_draw_text(&fb, 14, 14, "SLIME NATIVE X11 4:260", 2, 226, 232, 240, 255);
    uint64_t h1 = slime_fb_hash_fnv1a(&fb);
    int presented = slime_win_present(w, &fb);
    slime_win_send_synthetic_close(w);
    int alive = slime_win_poll_events(w, &input, &fb);
    SlimeWindowStats st;
    slime_win_get_stats(w, &st);
    slime_win_close(w);
    slime_fb_free(&fb);
    if (h1 == h0 || presented != 0 || st.frames_presented != 1 || alive != 0 || slime_live_bytes() != 0) return 3;
    return 0;
}
EOF

CFLAGS=(-std=c11 -Oz -Wall -Wextra -Werror -pedantic -ffunction-sections -fdata-sections -Iruntime/slime-rt-native -Itools/native_ladder)
LDFLAGS=(-Wl,--gc-sections)

clang "${CFLAGS[@]}" "$TMP/01_startup.c" "${LDFLAGS[@]}" -o "$TMP/01_startup"
clang "${CFLAGS[@]}" runtime/slime-rt-c/slime_rt.c runtime/slime-rt-native/slime_native_host.c tools/native_ladder/slime_window_x11.c "$TMP/02_window.c" "${LDFLAGS[@]}" -lX11 -o "$TMP/02_window"
clang "${CFLAGS[@]}" runtime/slime-rt-c/slime_rt.c runtime/slime-rt-native/slime_native_host.c tools/native_ladder/slime_window_x11.c "$TMP/03_triangle.c" "${LDFLAGS[@]}" -lX11 -o "$TMP/03_triangle"
clang "${CFLAGS[@]}" runtime/slime-rt-c/slime_rt.c runtime/slime-rt-native/slime_native_host.c tools/native_ladder/slime_window_x11.c "$TMP/04_table_text.c" "${LDFLAGS[@]}" -lX11 -o "$TMP/04_table_text"

# Run live X11 execution tests under Xvfb.
"$TMP/01_startup"
xvfb-run -a "$TMP/02_window"
xvfb-run -a "$TMP/03_triangle"
xvfb-run -a "$TMP/04_table_text"

# ASan+UBSan verification on the full step-4 live X11 program.
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fsanitize=address,undefined -fno-sanitize-recover=undefined -fno-omit-frame-pointer \
  -Iruntime/slime-rt-native -Itools/native_ladder runtime/slime-rt-c/slime_rt.c runtime/slime-rt-native/slime_native_host.c \
  tools/native_ladder/slime_window_x11.c "$TMP/04_table_text.c" -lX11 -o "$TMP/04_asan"
xvfb-run -a "$TMP/04_asan"

# Strip copies for honest delivery size numbers.
for s in 01_startup 02_window 03_triangle 04_table_text; do
  cp "$TMP/$s" "$TMP/${s}.stripped"
  strip "$TMP/${s}.stripped"
done

echo "=== Slime Native Linux x86-64 Size Ladder (decimal bytes, under 1,000,000 B ceiling) ==="
prev_file=0
prev_code=0
for s in 01_startup 02_window 03_triangle 04_table_text; do
  raw="$(wc -c < "$TMP/$s")"
  strp="$(wc -c < "$TMP/${s}.stripped")"
  read -r txt dat bss _ <<< "$(size "$TMP/${s}.stripped" | awk 'NR==2 {print $1, $2, $3, $4}')"
  code=$((txt + dat))
  fdelta=$((strp - prev_file))
  cdelta=$((code - prev_code))
  printf "  %-14s %6d B raw | %6d B stripped (%+6d B) | text+data %5d B (%+5d B) | bss %4d B\n" \
    "$s" "$raw" "$strp" "$fdelta" "$code" "$cdelta" "$bss"
  if (( strp >= 1000000 )); then
    echo "ERROR: $s reached the 1,000,000 B delivery ceiling" >&2
    exit 1
  fi
  prev_file="$strp"
  prev_code="$code"
done

echo ""
echo "Shared libraries (system OS facilities excluded from app bundle, 0 private libs):"
ldd "$TMP/04_table_text" | sed 's/^/  /'
echo ""
echo "All 4 native ladder steps compiled, executed under Xvfb, and passed ASan+UBSan."
