#include <stdint.h>
#include <stdio.h>
static uint32_t read_be32(const uint8_t *p) {
    return ((uint32_t)p[0] << 24u)
        | ((uint32_t)p[1] << 16u)
        | ((uint32_t)p[2] << 8u)
        | (uint32_t)p[3];
}
static uint32_t header_check(void) {
    static const uint32_t magic = 0x534c494du;
    uint8_t pkt[6] = { 0x53, 0x4c, 0x49, 0x4d, 0x01, 0x02 };
    uint32_t m = read_be32(pkt);
    uint32_t ver = ((uint32_t)pkt[4] << 8u) | (uint32_t)pkt[5];
    return (m == magic) ? (ver + (uint32_t)sizeof(pkt)) : 0u;
}
int main(void) { printf("%u,%d\n", header_check(), INT8_MAX); return 0; }
