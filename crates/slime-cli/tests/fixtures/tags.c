#include "tags.h"
#include <assert.h>

int main(int argc, char **argv) {
    if (argc > 1) {
        Shape invalid = {.tag = 99};
        (void)advance(invalid);
        return 1;
    }
    (void)argv;
    Shape empty = {.tag = Shape_Empty};
    Shape pair = advance(empty);
    assert(pair.tag == Shape_Pair);
    assert(pair.payload.Pair._0 == 7 && pair.payload.Pair._1 == 12);
    pair.payload.Pair._1 = UINT64_C(0x100000003);
    Shape next = unpack((Boxed){.id = 42, .shape = pair});
    assert(next.tag == Shape_Pair && next.payload.Pair._0 == 8);
    assert(next.payload.Pair._1 == UINT64_C(0x100000004));
    Shape position = {.tag = Shape_Position, .payload.Position = {5, 8, 13}};
    Shape flipped = advance(position);
    assert(flipped.tag == Shape_Position);
    assert(flipped.payload.Position.x == 13 && flipped.payload.Position.y == 8 && flipped.payload.Position.z == 5);
    SlimeOption_U32 x = {.is_some = 0};
    SlimeResult_U32_U32 result = lift(x);
    assert(!result.is_ok && result.payload.err == 33);
    assert(!down(result).is_some);
    step(&x);
    assert(x.is_some && x.value == 2);
    step(&x);
    assert(x.is_some && x.value == 3);
    result = lift(x);
    assert(result.is_ok && result.payload.ok == 7);
    assert(down(result).is_some && down(result).value == 7);
    return 0;
}
