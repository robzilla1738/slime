/* Run only with SLIME_DESKTOP_HEADLESS=1. Uses synthetic, in-memory clipboard text. */
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
int32_t slime_cap_desktop_open(const uint8_t *, uint64_t, uint32_t, uint32_t, uint64_t *);
int32_t slime_cap_desktop_close(uint64_t);
int32_t slime_cap_desktop_clipboard_set(uint64_t, const uint8_t *, uint64_t);
int32_t slime_cap_desktop_clipboard_get(uint64_t, uint8_t **, uint64_t *);
int main(void) {
    uint64_t win;
    assert(getenv("SLIME_DESKTOP_HEADLESS") && strcmp(getenv("SLIME_DESKTOP_HEADLESS"), "1") == 0);
    assert(slime_cap_desktop_open((const uint8_t *)"test", 4, 320, 200, &win) == 0);
    int failures = 0;
    for (size_t n = 4095; n <= 4097; n++) {
        uint8_t data[4097], *out = NULL;
        memset(data, 'a', n);
        memcpy(data + n - 3, "東", 3);
        uint64_t got = 0;
        assert(slime_cap_desktop_clipboard_set(win, data, n) == 0);
        int status = slime_cap_desktop_clipboard_get(win, &out, &got);
        int exact = status == 0 && n == got && memcmp(data, out, n) == 0;
        printf("sent=%zu received=%llu status=%d exact=%d\n", n, (unsigned long long)got, status, exact);
        failures += !exact;
        free(out);
    }
    assert(slime_cap_desktop_close(win) == 0);
    return failures != 0;
}
