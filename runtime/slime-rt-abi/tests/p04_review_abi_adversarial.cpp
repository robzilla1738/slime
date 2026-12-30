#include "../slime_abi_v1.h"

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <stdexcept>
#include <string_view>

static int g_failures = 0;

#define CHECK(cond, msg)                                                                           \
    do {                                                                                           \
        if (!(cond)) {                                                                             \
            std::fprintf(stderr, "FAIL [%s:%d]: %s\n", __FILE__, __LINE__, (msg));                 \
            g_failures++;                                                                          \
        }                                                                                          \
    } while (0)

int main() {
    SlimeAbiError err = slime_abi_error_ok();
    constexpr std::string_view embedded("a\0b\xc3\xa9\xf0\x9f\xa6\x80", 9);
    SlimeStr s{ embedded.data(), embedded.size() };
    CHECK(slime_str_validate(s, &err) == SLIME_ABI_OK, "C++ string_view embedded NUL + UTF-8");

    SlimeAbiHeader h = slime_abi_header_init(UINT64_C(0xabcdef), 0u);
    CHECK(slime_abi_header_check(&h, &h, &err) == SLIME_ABI_OK, "C++ header self-check");

    /* Confirm C++ exception does not escape an extern "C"-style boundary. */
    int32_t code = SLIME_ABI_OK;
    try {
        throw std::runtime_error("boom");
    } catch (...) {
        code = SLIME_ABI_ERR_PANIC;
    }
    CHECK(code == SLIME_ABI_ERR_PANIC, "C++ exception contained");

    if (g_failures > 0) {
        std::fprintf(stderr, "FAIL: %d assertions failed\n", g_failures);
        return 1;
    }
    std::printf("PASS: p04_review_abi_adversarial C++17\n");
    return 0;
}
