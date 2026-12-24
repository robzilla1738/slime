#include <stdio.h>
#include "main.h"
int main(void) {
    /* aligned and 4 times longer than needed, so today's over-read stays inside it */
    _Alignas(4) uint8_t b[16] = {1, 2, 3, 4};
    SlimeSlice_U8 s = {b, 4};
    uint32_t got = sum(s);
    printf("want 10, got %u\n", got);
    return got != 10;
}
