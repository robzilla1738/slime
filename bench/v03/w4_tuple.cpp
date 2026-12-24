// Independent C++17 consumer of the generated ABI.
#include "w4_order_policy.h"
#include <fstream>
#include <iostream>
#include <iterator>
#include <vector>

static std::vector<uint8_t> read_bytes(const char *path) {
    std::ifstream in(path, std::ios::binary);
    in.exceptions(std::ios::badbit | std::ios::failbit);
    return {std::istreambuf_iterator<char>(in), {}};
}

int main(int argc, char **argv) {
    if (argc != 3) return 2;
    auto csv = read_bytes(argv[1]);
    const auto snapshot = read_bytes(argv[2]);
    if (snapshot.size() % 8) return 2;
    std::vector<int64_t> prior;
    for (size_t i = 0; i < snapshot.size(); i += 8) {
        uint64_t value = 0;
        for (unsigned j = 0; j < 8; ++j) value |= uint64_t(snapshot[i + j]) << (8 * j);
        prior.push_back(static_cast<int64_t>(value));
    }
    auto r = w4_parse_and_decide({csv.data(), csv.size()}, {prior.data(), prior.size()});
    std::cout << r.inserted << ' ' << r.unchanged << ' ' << r.rejected << ' ' << r.conflicts
              << ' ' << r.parse_errors << ' ' << r.overflow_flags << ' ' << r.total_cents
              << ' ' << r.legacy_delta_cents << ' ' << r.record_num << ' ' << r.byte_start
              << ' ' << r.byte_end << ' ' << r.field << ' ' << r.kind << '\n';
}
