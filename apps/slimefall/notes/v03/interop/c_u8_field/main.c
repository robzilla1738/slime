#include <stdio.h>
#include "main.h"
int main(void) {
    Px p[4] = {{1, 2, 3}, {1, 2, 3}, {0}, {0}};
    SlimeSlice_Px s = {p, 2};
    uint32_t got = total(s);
    printf("want 642, got %u\n", got);
    return got != 642;
}
