#include <stdint.h>
#include <stdio.h>
struct Vec2 { int32_t x; int32_t y; };
struct Box {
    struct { int32_t min_x; int32_t min_y; } origin;
    struct Vec2 size;
};
static void shift_box(struct Box *b, int32_t dx, int32_t dy) {
    b->origin.min_x += dx;
    b->origin.min_y += dy;
}
static int32_t box_area(const struct Box *b) {
    return b->size.x * b->size.y;
}
int main(void) {
    struct Box b = (struct Box){ .origin = { 1, 2 }, .size = { 5, 7 } };
    shift_box(&b, 3, 4);
    printf("%d,%d,%d\n", b.origin.min_x, b.origin.min_y, box_area(&b));
    return 0;
}
