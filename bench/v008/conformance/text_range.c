// The observation offset is eight times the input code point. Keep all
// result bits, including any unexpected high bits, in network byte order.
#include "text_3.h"
#include <stdint.h>
#include <stdio.h>

int main(void) {
    for (int32_t x = 0; x <= 0x110000; ++x) {
        uint64_t value = (uint64_t)scalar(x);
        for (int shift = 56; shift >= 0; shift -= 8)
            if (putchar((int)((value >> shift) & 255)) == EOF) return 1;
    }
    return fflush(stdout) != 0;
}
