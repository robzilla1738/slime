#include <stdint.h>
#include <stdio.h>
int main(void) {
    printf("%05d|%+d|%08x|%04X|%.2f|%c|%s%%\n", 42, 7, 0xbeefu, 0x2au, 3.5, 'Z', "ok");
    puts("end");
    return 0;
}
