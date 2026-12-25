#include "nested_views.h"
#include <assert.h>
#include <string.h>

int main(int argc, char **argv) {
    State states[2] = {{State_Busy, {1}}, {State_Idle, {0}}};
    State other[2] = {{State_Idle, {0}}, {State_Busy, {1}}};
    SlimeTuple_U32_Slice_State rows[2] = {
        {7, {states, 2}},
        {9, {other, 2}},
    };
    SlimeSlice_Tuple_U32_Slice_State input = {rows, 2};
    if (argc > 1) {
        if (!strcmp(argv[1], "bool")) states[0].payload.Busy = 2;
        if (!strcmp(argv[1], "tag")) states[0].tag = 2;
        if (!strcmp(argv[1], "bounds")) rows[0]._1.len = 0;
        (void)peek(input);
        return 99;
    }
    assert(peek(input) == 1);
    assert(tail(input) == 1);
    other[1].payload.Busy = 0;
    assert(tail(input) == 0);

    uint8_t bytes[] = {1,2,3,4,5,6,7,8};
    SlimeTuple_U32_Slice_U8 packed = {3,{bytes,8}};
    SlimeSlice_Tuple_U32_Slice_U8 byte_input = {&packed,1};
    assert(byte_at(byte_input) == 2);

    SlimeOption_Bool option = {1, 1};
    SlimeArray_2_Tuple_Slice_Option_Bool_U32 fixed;
    memset(&fixed, 0, sizeof(fixed));
    fixed.data[1]._0.ptr = &option;
    fixed.data[1]._0.len = 1;
    assert(nested_array(fixed) == 1);
    option.is_some = 0;
    option.value = 2;
    assert(nested_array(fixed) == 0);

    Mode mode = {Mode_On, {1}};
    Listing listing;
    listing.tag = Listing_Active;
    listing.payload.Active._0 = 5;
    listing.payload.Active._1.ptr = &mode;
    listing.payload.Active._1.len = 1;
    SlimeSlice_Listing listings = {&listing, 1};
    assert(nested_enum(listings) == 1);
    listing.tag = Listing_Empty;
    assert(nested_enum(listings) == 0);
    return 0;
}
