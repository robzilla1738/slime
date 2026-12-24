#include <stdio.h>
#include "main.h"
int main(void) {
    uint32_t b[4] = {0};
    SlimeMutSlice_U32 s = {b, 4};
    fill(s, 7);
    printf("want 7 7 7 7, got %u %u %u %u\n", b[0], b[1], b[2], b[3]);
    return b[0] != 7 || b[3] != 7;
}
