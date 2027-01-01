#include "../slime_desktop_v1.h"
#include <assert.h>
#include <string.h>

static void check_name(slime_desktop_v1_t *ctx, uint64_t file, const char *expected) {
    size_t len;
    const char *name;
    assert(slime_desktop_file_display_name(ctx, file, &name, &len) == SLIME_IO_OK);
    assert(len == strlen(expected) && memcmp(name, expected, len) == 0);
}

int main(void) {
    slime_desktop_v1_t *ctx;
    uint64_t win, file;
    assert(slime_desktop_create_headless(0, &ctx) == SLIME_IO_OK);
    assert(slime_desktop_open(ctx, "default", 64, 64, 0, &win) == SLIME_IO_OK);
    assert(slime_desktop_open_file_dialog(ctx, win, "file", "*", &file, NULL, 0, NULL)
           == SLIME_IO_ERR_CANCELLED);
    assert(slime_desktop_close(ctx, win) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);

    assert(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_VIRTUAL_PICKER, &ctx) == SLIME_IO_OK);
    assert(slime_desktop_open(ctx, "virtual", 64, 64, 0, &win) == SLIME_IO_OK);
    uint8_t byte = 42;
    size_t n = 0;
    assert(slime_desktop_replay_queue_open_file(ctx, "queued", &byte, 1) == SLIME_IO_OK);
    assert(slime_desktop_open_file_dialog(ctx, win, "ignored", "*", &file, NULL, 0, NULL) == SLIME_IO_OK);
    check_name(ctx, file, "queued");
    assert(slime_desktop_file_read(ctx, file, 0, &byte, 1, &n) == SLIME_IO_OK && n == 1 && byte == 42);
    assert(slime_desktop_file_close(ctx, file) == SLIME_IO_OK);

    /* An existing local path must still yield only an empty virtual file. */
    assert(slime_desktop_open_file_dialog(ctx, win, "std/str.slime", "*", &file, NULL, 0, NULL) == SLIME_IO_OK);
    check_name(ctx, file, "str.slime");
    assert(slime_desktop_file_read(ctx, file, 0, &byte, 1, &n) == SLIME_IO_OK && n == 0);
    assert(slime_desktop_file_close(ctx, file) == SLIME_IO_OK);
    assert(slime_desktop_save_file_dialog(ctx, win, "folder\\report.txt", "*", &file, NULL, 0, NULL) == SLIME_IO_OK);
    check_name(ctx, file, "report.txt");
    assert(slime_desktop_file_write(ctx, file, &byte, 1, &n) == SLIME_IO_OK && n == 1);
    assert(slime_desktop_file_close(ctx, file) == SLIME_IO_OK);
    assert(slime_desktop_close(ctx, win) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);
}
