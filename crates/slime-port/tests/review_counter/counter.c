#include <stdint.h>
struct Counter { uint32_t count; uint32_t step; };
static struct Counter left = { 10u, 2u };
static struct Counter right = { 8u };
static uint32_t tick(struct Counter *p) {
    p->count += p->step;
    return p->count;
}
uint32_t advance(void) {
    right.step = 3u;
    uint32_t a = tick(&left);
    uint32_t b = tick(&right);
    return a * 100u + b;
}
int main(void) {
    if (right.step != 0u) return 3;
    uint32_t first = advance();
    uint32_t second = advance();
    if (first != 1211u) return 1;
    if (second != 1414u) return 2;
    return 0;
}
