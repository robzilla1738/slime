#pragma once

#include "lens_core.h"
#include <algorithm>
#include <array>
#include <cerrno>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <limits>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <unistd.h>

namespace lens {
using U32 = std::uint32_t;
using U64 = std::uint64_t;
constexpr U64 last_ms = INT64_MAX;
constexpr std::size_t line_limit = 65536;
constexpr const char *levels[] = {"DEBUG", "INFO", "WARN", "ERROR"};
constexpr const char *fields[] = {"record", "ts_ms", "level", "component", "msg", "extra"};
constexpr const char *statuses[] = {"ok",
                                    "empty_line",
                                    "record_too_long",
                                    "invalid_utf8",
                                    "not_object",
                                    "malformed_json",
                                    "nesting_too_deep",
                                    "duplicate_key",
                                    "missing_field",
                                    "invalid_ts",
                                    "invalid_level",
                                    "invalid_component",
                                    "invalid_msg",
                                    "trailing_data",
                                    "buffer_too_short"};

struct PipeClosed : std::runtime_error {
    PipeClosed() : std::runtime_error("broken pipe") {}
};
[[noreturn]] inline void io_failure() {
    int err = errno;
    if (err == EPIPE) throw PipeClosed();
    throw std::runtime_error(std::strerror(err));
}

struct Close {
    void operator()(FILE *fp) const { std::fclose(fp); }
};
using File = std::unique_ptr<FILE, Close>;
inline File checked_file(FILE *fp) {
    if (!fp) io_failure();
    return File(fp);
}

inline void put(FILE *dest, const char *bytes, std::size_t length) {
    if (std::fwrite(bytes, 1, length, dest) != length) io_failure();
}

inline void flush(FILE *dest) {
    if (std::fflush(dest)) io_failure();
}

inline void verify_abi() {
    const U32 one = 1;
    if (*reinterpret_cast<const unsigned char *>(&one) != 1 || lens_contract_version() != 1 ||
        lens_max_record_bytes() != line_limit)
        throw std::runtime_error("Lens requires lens-contract-v1 on a little-endian host");
}

// Each callback borrows just one bounded logical record. Excess bytes are
// drained without retaining them. Only Slime validates content and strips CR.
class Reader {
    std::array<U32, line_limit / 4 + 1> words_{};
    U64 start_ = 0, length_ = 0, number_ = 0;
    char *payload() { return reinterpret_cast<char *>(words_.data()); }

    template <class Consumer> void emit(Consumer &consume) {
        const U32 n = std::min<U64>(length_, line_limit + 2);
        const std::size_t count = (n + 3) / 4;
        std::memset(payload() + n, 0, count * 4 - n);
        auto record = lens_parse_record_packed({words_.data(), count}, n, ++number_, start_);
        if (record.status >= std::size(statuses) || record.error_field >= std::size(fields))
            throw std::runtime_error("invalid Lens parser ABI result");
        consume(record, payload());
        start_ += length_ + 1;
        length_ = 0;
    }

  public:
    U64 bytes_read() const { return start_ + length_; }
    template <class Consumer> bool step(int fd, Consumer &&consume) {
        char chunk[65536];
        ssize_t size;
        do {
            size = read(fd, chunk, sizeof chunk);
        } while (size < 0 && errno == EINTR);
        if (size < 0) io_failure();
        if (size == 0) {
            if (length_) emit(consume);
            return false;
        }
        if (bytes_read() >= UINT64_MAX - static_cast<U64>(size))
            throw std::overflow_error("input position exceeds u64");
        const char *cursor = chunk;
        const char *end = chunk + size;
        while (cursor < end) {
            auto lf = static_cast<const char *>(std::memchr(cursor, '\n', end - cursor));
            const auto bytes = static_cast<std::size_t>((lf ? lf : end) - cursor);
            if (length_ < line_limit + 2)
                std::memcpy(payload() + length_, cursor, std::min<U64>(bytes, line_limit + 2 - length_));
            length_ += bytes;
            if (!lf) break;
            emit(consume);
            cursor = lf + 1;
        }
        return true;
    }
};

inline U32 component_id(const std::string &name) {
    if (name.empty()) return 0;
    if (name.size() > line_limit) throw std::invalid_argument("component too long");
    std::array<U32, line_limit / 4> words{};
    std::memcpy(words.data(), name.data(), name.size());
    auto hash = lens_component_id_packed({words.data(), (name.size() + 3) / 4}, name.size());
    if (!hash) throw std::invalid_argument("invalid UTF-8 component");
    return hash;
}

struct Filter {
    U32 mask = 15, component = 0;
    U64 from = 0, to = last_ms;

    bool matches(U64 ts, U32 level, U32 id) const {
        return lens_matches_filter(ts, level, id, mask, component, from, to);
    }
    Filter spike(U64 origin, U64 width, U32 index) const {
        Filter result = *this;
        result.from = std::max(from, lens_bin_window_start(origin, width, index));
        result.to = std::min(to, lens_bin_window_end(origin, width, index));
        // Saturation maps empty bins beyond the timestamp domain to INT64_MAX.
        if (index > (last_ms - origin) / width) result.mask = 0;
        return result;
    }
};
} // namespace lens
