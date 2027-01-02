#include <stdint.h>
#include <stdio.h>
#include <string.h>
enum State { ST_IDLE = 0, ST_NUM = 1, ST_WORD = 2 };
static int32_t scan_tokens(const char *s) {
    int32_t st = ST_IDLE;
    int32_t tokens = 0;
    size_t n = strlen(s);
    for (size_t i = 0; i < n; i++) {
        uint8_t ch = s[i];
        int32_t next = ST_IDLE;
        if (ch >= '0' && ch <= '9') next = ST_NUM;
        else if ((ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z')) next = ST_WORD;
        switch (next) {
            case ST_NUM:
            case ST_WORD:
                if (st != next) tokens++;
                break;
            default:
                break;
        }
        st = next;
    }
    return tokens;
}
int main(void) { printf("%d\n", scan_tokens("foo 123 bar45 baz")); return 0; }
