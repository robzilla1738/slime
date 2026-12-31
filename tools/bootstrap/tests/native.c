/* Exercise all four public entry points through the generated native header. */
#include "bootstrap.h"
#include <assert.h>
#include <string.h>

#define VIEW(T, a) ((Slime##T){a, sizeof(a) / sizeof(a[0])})
#define TEXT(s) ((SlimeSlice_U8){(const uint8_t *)(s), sizeof(s) - 1})

int main(void) {
    uint8_t buffer[256], stack[256];
    uint32_t words[2048], info[5];
    const char source[] = "fn g(x:i32) -> i32 {\n\tx+1\n}";
    const char expected[] = "fn g(x: i32) -> i32 {\n    x+1\n}\n";
    size_t size = format_bytes(TEXT(source), 1, VIEW(MutSlice_U8, buffer),
                               VIEW(MutSlice_U8, stack), VIEW(MutSlice_U32, words));
    assert(size == sizeof(expected));
    assert(memcmp(buffer, expected, size - 1) == 0);
    assert(words[0] == 3); /* spacing */
    assert(format_bytes(TEXT(source), 1, (SlimeMutSlice_U8){buffer, 1},
                        VIEW(MutSlice_U8, stack), VIEW(MutSlice_U32, words)) == 0);

    const char package[] = "[package]\nname=\"project\"\nedition=\"0.5\"\ntargets=[\"web\"]";
    assert(package_profile(TEXT(package), VIEW(MutSlice_U32, words),
                           VIEW(MutSlice_U8, buffer), VIEW(MutSlice_U32, info)) == 0);
    assert(info[0] && !info[1] && info[2] == 5 && info[3] == 2 && !info[4]);
    assert(read_manifest(TEXT("a=0\na=1"), VIEW(MutSlice_U32, words),
                         VIEW(MutSlice_U8, buffer)) == 3 && words[1] == 2);

    uint32_t offsets[] = {0, 1, 3, 4, 4}, edges[] = {1, 2, 3, 1}, work[4];
    assert(analyze_cfg(VIEW(Slice_U32, offsets), VIEW(Slice_U32, edges), 0,
                       VIEW(MutSlice_U32, words), VIEW(MutSlice_U32, work)) == 0);
    assert(words[5] == (64 | 32 | 16 | 8 | 2)); /* single-latch header and exit */
    assert(words[6] == (8 | 4 | 1)); /* latch, body and predecessor */
    edges[3] = 4;
    assert(analyze_cfg(VIEW(Slice_U32, offsets), VIEW(Slice_U32, edges), 0,
                       VIEW(MutSlice_U32, words), VIEW(MutSlice_U32, work)) == 3);
    return 0;
}
