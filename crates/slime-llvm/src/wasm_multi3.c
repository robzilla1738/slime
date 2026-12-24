// LLVM lowers checked i64 products to a full-width multiply on wasm32.
// Supply compiler-rt's __multi3 ABI without requiring a WASI sysroot.
// All arithmetic below is unsigned. Only the low 128 bits are returned.
#include <stdint.h>

typedef unsigned __int128 u128;

// Keep the cross products separate from the high-half idiom. LLVM can
// otherwise fold the latter into a wide multiply and recurse into __multi3.
__attribute__((noinline))
static uint64_t cross_product(uint32_t x, uint32_t y) {
    return (uint64_t)x * y;
}

__attribute__((visibility("hidden")))
u128 __multi3(u128 a, u128 b) {
    const uint64_t x = (uint64_t)a, y = (uint64_t)b;
    const uint64_t x0 = (uint32_t)x, y0 = (uint32_t)y;
    const uint64_t x1 = x >> 32, y1 = y >> 32;

    // Carry from bits 32..63 of the four 32-by-32 partial products.
    const uint64_t xy = cross_product(x0, y1), yx = cross_product(x1, y0);
    const uint64_t mid = ((x0 * y0) >> 32) + (uint32_t)xy + (uint32_t)yx;
    uint64_t high = x1 * y1 + (xy >> 32) + (yx >> 32) + (mid >> 32);

    // The upper halves of a and b contribute only to the high word.
    high += (uint64_t)(a >> 64) * y + (uint64_t)(b >> 64) * x;
    return ((u128)high << 64) | (x * y);
}
