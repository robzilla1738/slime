#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
int main(void) {
    int32_t eq = strcmp("abc", "abd") < 0 ? 1 : 0;
    int32_t eq3 = strncmp("abcX", "abcY", 3) == 0 ? 1 : 0;
    int32_t mc = memcmp("abcd", "abce", 3) == 0 ? 1 : 0;
    int32_t n = atoi("  -42");
    printf("%d,%d,%d,%d,%zu\n", eq, eq3, mc, n, strlen("hello"));
    return 0;
}
