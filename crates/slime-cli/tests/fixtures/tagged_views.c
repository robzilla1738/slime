#include "tagged_views.h"
#include <assert.h>
#include <string.h>

int main(int argc, char **argv) {
    State states[4];
    memset(states, 0, sizeof(states));
    states[0].tag = State_Busy;
    states[0].payload.Busy = 1;
    SlimeSlice_State shared = {states, 2};
    SlimeMutSlice_State writable = {states, 2};
    SlimeOption_Bool opts[] = {{1,1}, {0,255}, {1,0}};
    SlimeSlice_Option_Bool read_opt = {opts, 2};
    SlimeMutSlice_Option_Bool write_opt = {opts, 2};

    if (argc > 1) {
        const char *arg = argv[1];
        if (!strcmp(arg,"tag")) states[0].tag = 2;
        if (!strcmp(arg,"bool")) states[0].payload.Busy = 2;
        if (!strcmp(arg,"opt_flag")) opts[0].is_some = 2;
        if (!strcmp(arg,"opt_val")) opts[0].value = 2;
        if (!strcmp(arg,"align")) shared.ptr = (const State *)((const char *)states + 1);
        if (!strcmp(arg,"length")) shared.len = SIZE_MAX;
        if (!strcmp(arg,"null")) shared.ptr = NULL;
        if (!strcmp(arg,"bounds")) shared.len = 0;
        (void)first(shared);
        (void)option_at(read_opt);
        return 99;
    }

    assert(first(shared) == 1);
    put(writable);
    assert(states[1].tag == State_Busy && states[1].payload.Busy == 1);
    assert(states[2].tag == State_Idle && states[3].tag == State_Idle);
    assert(tail(shared) == 1 && local() == 1);
    assert(reborrow(writable) == 0);
    assert(states[0].payload.Busy == 0 && states[1].payload.Busy == 0);
    assert(states[2].tag == State_Idle && states[3].tag == State_Idle);

    assert(option_at(read_opt) == 1);
    read_opt.ptr = &opts[1];
    assert(option_at(read_opt) == 0);
    set_opt(write_opt);
    assert(opts[0].is_some == 0 && opts[1].is_some == 1 && opts[1].value == 1);
    assert(opts[2].is_some == 1 && opts[2].value == 0);

    SlimeResult_U32_U64 results_buf[3];
    memset(results_buf, 0, sizeof(results_buf));
    results_buf[2].payload.err = UINT64_MAX;
    SlimeMutSlice_Result_U32_U64 output = {results_buf, 2};
    SlimeSlice_Result_U32_U64 input = {results_buf, 2};
    assert(result_at(input) == 0);
    results(output);
    assert(result_at(input) == 8);
    assert(results_buf[1].is_ok == 1 && results_buf[1].payload.ok == 8);
    assert(results_buf[2].is_ok == 0 && results_buf[2].payload.err == UINT64_MAX);

    Row records[] = {{7,states[0]}, {9,states[1]}, {11,states[2]}};
    SlimeSlice_Row read_rows = {records, 2};
    SlimeMutSlice_Row write_rows = {records, 2};
    assert(rows(read_rows) == 7);
    touch(write_rows);
    assert(records[1].id == 19 && records[1].state.payload.Busy == 1);
    assert(records[2].id == 11 && records[2].state.tag == State_Idle);

    SlimeArray_3_U8 bytes[] = {{{255,1,2}}, {{3,4,5}}, {{6,7,8}}};
    SlimeSlice_Array_3_U8 read_bytes = {bytes, 2};
    SlimeMutSlice_Array_3_U8 write_bytes = {bytes, 2};
    assert(narrow(read_bytes) == 255);
    mutate_bytes(write_bytes);
    assert(bytes[1].data[2] == 9 && bytes[2].data[0] == 6);
    assert(subread(read_bytes) == 4);
    subbytes(write_bytes);
    assert(bytes[1].data[1] == 234 && bytes[2].data[0] == 6);
    fixed(write_bytes);
    assert(bytes[1].data[2] == 123 && bytes[2].data[0] == 6);

    SlimeArray_2_State values[3];
    memset(values, 0, sizeof(values));
    SlimeMutSlice_Array_2_State groups = {values,2};
    substate(groups);
    assert(values[1].data[1].tag == State_Busy && values[1].data[1].payload.Busy == 1);
    assert(values[2].data[0].tag == State_Idle);

    Packet packets[2];
    memset(packets, 0, sizeof(packets));
    SlimeMutSlice_Packet pack = {packets,2};
    nested(pack);
    assert(packets[1].flags[1] == 234 && packets[1].flags[2] == 0);
    fields(write_rows);
    assert(records[0].id == 42 && records[0].state.payload.Busy == 1);

    SlimeArray_3_U32 words[] = {{{0,0,0}}, {{1,2,UINT32_MAX}}};
    SlimeSlice_Array_3_U32 read_words = {words, 2};
    assert(last_word(read_words) == UINT32_MAX);
    SlimeTuple_U16_U32 pair = {65535, 987};
    SlimeSlice_Tuple_U16_U32 tuples = {&pair, 1};
    assert(pairs(tuples) == 987 && pair_head(tuples) == 65535);

    static State many[1000001];
    SlimeMutSlice_State bulk = {many, 1000000};
    flip_all(bulk);
    assert(many[0].payload.Busy == 1 && many[999999].payload.Busy == 1);
    assert(many[1000000].tag == State_Idle);
    return 0;
}
