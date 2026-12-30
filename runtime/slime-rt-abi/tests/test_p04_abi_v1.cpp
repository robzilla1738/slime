/*
 * Independent C++17 fixture testing slime_abi_v1.h ABI parity, zero-copy
 * std::string_view round-trip (empty, embedded NUL, Unicode), and C++ exception
 * containment across extern "C".
 */
#include "../slime_abi_v1.h"

#include <cassert>
#include <cstdio>
#include <cstring>
#include <stdexcept>
#include <string_view>

static SlimeStr to_slime(std::string_view sv) noexcept {
    return SlimeStr{ sv.data(), sv.size() };
}

static std::string_view from_slime(SlimeStr s) noexcept {
    return s.ptr ? std::string_view(s.ptr, s.len) : std::string_view{};
}

extern "C" int32_t cpp_throwing_entry(int32_t should_throw, SlimeAbiError *out_err) noexcept {
    try {
        if (should_throw) throw std::runtime_error("cpp boundary boom");
        if (out_err) *out_err = slime_abi_error_ok();
        return SLIME_ABI_OK;
    } catch (...) {
        if (out_err) {
            *out_err = slime_abi_error_make(
                SLIME_ABI_ERR_PANIC, SLIME_TRAP_PANIC, 0, 0, "caught C++ exception", 20);
        }
        return SLIME_ABI_ERR_PANIC;
    }
}

int main() {
    SlimeAbiHeader hdr = slime_abi_header_init(0xdeadbeefcafebabeULL, 0);
    SlimeAbiError err = slime_abi_error_ok();
    assert(slime_abi_header_check(&hdr, &hdr, &err) == SLIME_ABI_OK);

    std::string_view empty{};
    SlimeStr s_empty = to_slime(empty);
    assert(slime_str_validate(s_empty, &err) == SLIME_ABI_OK);
    assert(from_slime(s_empty).empty());

    constexpr char raw_nul[7] = { 'x', '\0', 'y', '\0', '\0', 'z', '!' };
    std::string_view with_nul(raw_nul, sizeof(raw_nul));
    SlimeStr s_nul = to_slime(with_nul);
    assert(slime_str_validate(s_nul, &err) == SLIME_ABI_OK);
    assert(from_slime(s_nul) == with_nul);
    assert(from_slime(s_nul).data() == raw_nul); /* Zero copy */

    std::string_view uni = u8"héllo 🌍 世界";
    SlimeStr s_uni = to_slime(uni);
    assert(slime_str_validate(s_uni, &err) == SLIME_ABI_OK);
    assert(from_slime(s_uni) == uni);
    assert(from_slime(s_uni).data() == uni.data());

    assert(cpp_throwing_entry(0, &err) == SLIME_ABI_OK);
    assert(cpp_throwing_entry(1, &err) == SLIME_ABI_ERR_PANIC);
    assert(err.code == SLIME_ABI_ERR_PANIC && err.trap_code == SLIME_TRAP_PANIC);

    std::printf("PASS: P04 ABI v1 C++17 suite\n");
    return 0;
}
