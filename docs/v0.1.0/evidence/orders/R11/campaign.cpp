// Native differential campaign. Each shard compares every byte before parsing
// the Slime spelling back to the original bits. NaNs have one canonical spelling.
#include <bit>
#include <charconv>
#include <cmath>
#include <cstdint>
#include <cstdlib>
#include <iostream>
#include <string>
#include <string_view>

#include "campaign.h"

template<class Float>
std::string reference(Float value) {
    if (std::isnan(value)) return "NaN";
    if (std::isinf(value)) return value < 0 ? "-Inf" : "Inf";
    char raw[32];
    auto result = std::to_chars(raw, raw + sizeof raw, std::abs(value), std::chars_format::scientific);
    if (result.ec != std::errc{}) std::abort();
    std::string_view text(raw, result.ptr);
    auto e = text.find('e');
    auto mantissa = text.substr(0, e);
    int exponent;
    auto parsed = std::from_chars(raw + e + 1 + (raw[e + 1] == '+'), result.ptr, exponent);
    if (parsed.ec != std::errc{} || parsed.ptr != result.ptr) std::abort();

    std::string out = std::signbit(value) ? "-" : "";
    if (exponent < -6 || exponent > 20) {
        out += mantissa;
        out += 'e';
        out += std::to_string(exponent);
        return out;
    }
    std::string digits(1, mantissa[0]);
    if (mantissa.size() > 1) digits += mantissa.substr(2);
    if (exponent < 0) {
        out += "0.";
        out.append(-1 - exponent, '0');
        out += digits;
    } else {
        size_t point = exponent + 1;
        if (point < digits.size()) digits.insert(point, 1, '.');
        else digits.append(point - digits.size(), '0');
        out += digits;
    }
    return out;
}

template<class Float, class Bits, class Display>
void check(Bits bits, Display display) {
    SlimeArray_32_U8 buffer{};
    auto len = display(&buffer, bits);
    if (len > sizeof buffer) std::abort();
    auto raw = reinterpret_cast<const char *>(buffer.data);
    std::string_view text(raw, len);
    auto value = std::bit_cast<Float>(bits);
    auto expected = reference(value);
    Float round_trip{};
    auto parsed = std::from_chars(raw, raw + len, round_trip);
    if (text == expected && parsed.ec == std::errc{} && parsed.ptr == raw + len &&
        (std::isnan(value) ? std::isnan(round_trip) : std::bit_cast<Bits>(round_trip) == bits)) return;
    std::cerr << "width=" << sizeof(Float) * 8 << " bits=" << std::hex << bits
              << " expected=" << expected << " got=" << text
              << " parsed=" << std::bit_cast<Bits>(round_trip) << '\n';
    std::exit(1);
}

static uint64_t splitmix64(uint64_t index) {
    uint64_t z = 0x0123456789abcdefULL + (index + 1) * 0x9e3779b97f4a7c15ULL;
    z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ULL;
    z = (z ^ (z >> 27)) * 0x94d049bb133111ebULL;
    return z ^ (z >> 31);
}

int main(int argc, char **argv) {
    if (argc != 3) return 2;
    const auto shard = std::stoull(argv[1]);
    const auto total = std::stoull(argv[2]);
    if (shard >= total || total > 1000000000) return 2;
    uint64_t n32 = 0, n64 = 0, edges = 0;
    // Every exponent boundary, including the transition to subnormals and
    // infinity, plus nearest neighbors, both signs, quiet and signaling NaNs.
    for (uint64_t e = shard; e < 2048; e += total) {
        for (uint64_t sign : {0ULL, 1ULL << 63}) {
            for (uint64_t frac : {0ULL, 1ULL, (1ULL << 51), (1ULL << 52) - 1}) {
                check<double>(sign | (e << 52) | frac, display64);
                ++edges;
            }
        }
    }
    std::cout << "shard=" << shard << "/" << total << " edges=" << edges << std::endl;
    for (uint64_t i = shard; i < (1ULL << 32); i += total) {
        check<float>(static_cast<uint32_t>(i), display32);
        if (++n32 % 10000000 == 0) std::cout << "f32=" << n32 << std::endl;
    }
    for (uint64_t i = shard; i < 1000000000; i += total) {
        check<double>(splitmix64(i), display64);
        if (++n64 % 10000000 == 0) std::cout << "f64=" << n64 << std::endl;
    }
    std::cout << "PASS shard=" << shard << "/" << total << " f32=" << n32
              << " f64=" << n64 << " edges=" << edges << std::endl;
}
