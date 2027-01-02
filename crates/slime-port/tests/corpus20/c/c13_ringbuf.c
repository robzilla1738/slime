#include <stdint.h>
#include <stdio.h>
struct Ring {
    int32_t buf[4];
    size_t head;
    size_t count;
};
static void ring_push(struct Ring *r, int32_t v) {
    size_t idx = (r->head + r->count) % 4;
    r->buf[idx] = v;
    if (r->count < 4) r->count++;
    else r->head = (r->head + 1) % 4;
}
static int32_t ring_pop(struct Ring *r) {
    if (r->count == 0) return -1;
    int32_t v = r->buf[r->head];
    r->head = (r->head + 1) % 4;
    r->count--;
    return v;
}
int main(void) {
    struct Ring r = { { 0 }, 0, 0 };
    ring_push(&r, 10);
    ring_push(&r, 20);
    ring_push(&r, 30);
    ring_push(&r, 40);
    ring_push(&r, 50);
    printf("%d,%d,%zu\n", ring_pop(&r), ring_pop(&r), r.count);
    return 0;
}
