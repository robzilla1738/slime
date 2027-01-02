#include <ctype.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
static int32_t classify(const char *s) {
    int32_t alnum = 0;
    int32_t ws = 0;
    int32_t xd = 0;
    size_t n = strlen(s);
    for (size_t i = 0; i < n; i++) {
        int32_t c = (int32_t)s[i];
        if (isalnum(c)) alnum++;
        if (isspace(c)) ws++;
        if (isxdigit(c)) xd++;
    }
    return alnum * 100 + ws * 10 + xd + (toupper((int32_t)'a') == 'A' ? 1 : 0);
}
int main(void) { printf("%d\n", classify("Ab 09 fZ!")); return 0; }
