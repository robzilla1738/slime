/* C01 PR-2b proof test covering all 12 previously contract-only slime-rt-native exports:
 * slime_audio_{init_borrowed,clear}, slime_fb_{blend_pixel,fill_triangle,draw_text},
 * slime_input_{set_pointer,was_released}, and
 * slime_stream_{open_fd_read,open_stdin,open_stdout,open_stderr,read_chunk}. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_native_host.h"
#include "../slime_streams.h"

#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static void test_native_host_exports(void) {
    /* Input: pointer delta + key release edge transition + bounds guard. */
    SlimeInput in;
    slime_input_init(&in);
    slime_input_set_pointer(NULL, 1.0f, 2.0f, 1, 1u);
    slime_input_set_pointer(&in, 10.0f, 20.0f, 1, 3u);
    assert(fabsf(in.pointer_x - 10.0f) < 1e-6f && fabsf(in.pointer_y - 20.0f) < 1e-6f);
    assert(in.pointer_down == 1u && in.pointer_buttons == 3u);
    slime_input_end_frame(&in);
    slime_input_set_pointer(&in, 15.0f, 18.0f, 0, 0u);
    assert(fabsf(in.pointer_dx - 5.0f) < 1e-6f && fabsf(in.pointer_dy + 2.0f) < 1e-6f);
    assert(in.pointer_down == 0u);

    assert(!slime_input_was_released(NULL, 5u));
    assert(!slime_input_was_released(&in, 64u));
    slime_input_set_key(&in, 5u, 1);
    assert(!slime_input_was_released(&in, 5u));
    slime_input_set_key(&in, 5u, 0);
    assert(slime_input_was_released(&in, 5u));
    slime_input_end_frame(&in);
    assert(!slime_input_was_released(&in, 5u));

    /* Audio: borrowed buffer + clear + NULL safety. */
    float pcm[8];
    for (int i = 0; i < 8; i++) pcm[i] = 0.5f;
    SlimeAudio aud;
    slime_audio_init_borrowed(&aud, pcm, 48000u, 2u, 4u);
    assert(aud.owns_buffer == 0 && aud.cap_frames == 4u && aud.frame_count == 0u);
    float frame[2] = { 0.25f, -0.75f };
    assert(slime_audio_push_frame(&aud, frame) == 0);
    assert(aud.frame_count == 1u && fabsf(pcm[1] + 0.75f) < 1e-6f);
    slime_audio_clear(NULL);
    slime_audio_clear(&aud);
    assert(aud.frame_count == 0u);
    slime_audio_free(&aud);

    /* FrameBuffer: blend_pixel, fill_triangle, draw_text + OOB/NULL guards. */
    SlimeFrameBuffer fb;
    assert(slime_fb_init(&fb, 32u, 24u) == 0);
    slime_fb_clear(&fb, 0u, 0u, 0u, 255u);
    slime_fb_blend_pixel(NULL, 0, 0, 255u, 0u, 0u, 255u);
    slime_fb_blend_pixel(&fb, -1, 0, 255u, 0u, 0u, 255u);
    slime_fb_blend_pixel(&fb, 32, 0, 255u, 0u, 0u, 255u);
    slime_fb_blend_pixel(&fb, 2, 3, 200u, 100u, 50u, 255u);
    const uint8_t *px = fb.pixels + (3u * 32u + 2u) * 4u;
    assert(px[0] == 200u && px[1] == 100u && px[2] == 50u && px[3] == 255u);

    uint64_t h0 = slime_fb_hash_fnv1a(&fb);
    slime_fb_fill_triangle(NULL, 0, 0, 10, 0, 0, 10, 255, 255, 255, 255);
    slime_fb_fill_triangle(&fb, 4.0f, 4.0f, 20.0f, 4.0f, 4.0f, 20.0f, 10u, 200u, 30u, 255u);
    assert(slime_fb_hash_fnv1a(&fb) != h0);
    const uint8_t *tp = fb.pixels + (6u * 32u + 6u) * 4u;
    assert(tp[0] == 10u && tp[1] == 200u && tp[2] == 30u);

    uint64_t h1 = slime_fb_hash_fnv1a(&fb);
    slime_fb_draw_text(NULL, 0, 0, "hi", 1u, 255, 255, 255, 255);
    slime_fb_draw_text(&fb, 2, 2, NULL, 1u, 255, 255, 255, 255);
    slime_fb_draw_text(&fb, 2, 2, "HI", 1u, 255u, 255u, 255u, 255u);
    assert(slime_fb_hash_fnv1a(&fb) != h1);
    slime_fb_free(&fb);
}

static void test_stream_exports(void) {
    /* Non-owning wrappers over stdio descriptors (closing must NOT close fd 0/1/2). */
    SlimeStream sin, sout, serr;
    assert(slime_stream_open_stdin(NULL) == SLIME_STREAM_ERR_INVALID);
    assert(slime_stream_open_stdout(NULL) == SLIME_STREAM_ERR_INVALID);
    assert(slime_stream_open_stderr(NULL) == SLIME_STREAM_ERR_INVALID);
    assert(slime_stream_open_stdin(&sin) == SLIME_STREAM_OK && sin.fd == 0 && sin.owns_fd == 0);
    assert(slime_stream_open_stdout(&sout) == SLIME_STREAM_OK && sout.fd == 1 && sout.owns_fd == 0);
    assert(slime_stream_open_stderr(&serr) == SLIME_STREAM_OK && serr.fd == 2 && serr.owns_fd == 0);
    assert(slime_stream_close(&sin) == SLIME_STREAM_OK);
    assert(slime_stream_close(&sout) == SLIME_STREAM_OK);
    assert(slime_stream_close(&serr) == SLIME_STREAM_OK);

    /* Pipe-backed fd_read + read_chunk (nominal + EOF + invalid args). */
    int pfd[2];
    assert(pipe(pfd) == 0);
    assert(write(pfd[1], "slime!", 6) == 6);
    close(pfd[1]);

    SlimeStream rs;
    assert(slime_stream_open_fd_read(NULL, pfd[0], 1) == SLIME_STREAM_ERR_INVALID);
    assert(slime_stream_open_fd_read(&rs, -1, 1) == SLIME_STREAM_ERR_INVALID);
    assert(slime_stream_open_fd_read(&rs, pfd[0], 1) == SLIME_STREAM_OK);
    uint8_t buf[16];
    size_t got = 0;
    assert(slime_stream_read_chunk(NULL, buf, sizeof(buf), &got) == SLIME_STREAM_ERR_INVALID);
    assert(slime_stream_read_chunk(&rs, buf, sizeof(buf), &got) == SLIME_STREAM_OK);
    assert(got == 6u && memcmp(buf, "slime!", 6) == 0);
    assert(slime_stream_read_chunk(&rs, buf, sizeof(buf), &got) == SLIME_STREAM_EOF && got == 0u);
    assert(slime_stream_close(&rs) == SLIME_STREAM_OK);
}

int main(void) {
    test_native_host_exports();
    test_stream_exports();
    printf("ALL c01_cap_native_proof checks passed.\n");
    return 0;
}
