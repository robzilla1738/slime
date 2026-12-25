#pragma once
#include "lens.hpp"

namespace lens {
constexpr std::size_t capacity = 4096;
struct Columns {
    U64 timestamp[capacity], line[capacity], address[capacity];
    U32 level[capacity], component[capacity], length[capacity];
    U32 msg_off[capacity], msg_len[capacity], comp_off[capacity], comp_len[capacity];
    U32 size;

    void add(const ParseRecordResult &row, U64 position) {
        auto i = size++;
        timestamp[i] = row.ts_ms;
        line[i] = row.line_num;
        address[i] = position;
        level[i] = row.level;
        component[i] = row.component_id;
        length[i] = row.byte_len;
        msg_off[i] = row.msg_offset;
        msg_len[i] = row.msg_len;
        comp_off[i] = row.comp_offset;
        comp_len[i] = row.comp_len;
    }

    SelectionPage16 page(Filter f, U32 offset) const {
        return lens_select_page16({timestamp, size}, {level, size}, {component, size}, f.mask,
                                  f.component, f.from, f.to, offset);
    }
};

struct Chart {
    U64 origin = last_ms, last = 0, width = 1000;
    U32 count = 0;
    std::array<U64, 48> bins{};

    void prepare() {
        // An empty input has one empty time bin starting at zero on both platforms.
        if (origin > last) origin = 0;
        width = std::max<U64>(1000, (last - origin) / 48 + 1);
        count = (last - origin) / width + 1;
    }

    U64 add(const Columns &c, Filter filter) {
        U64 matched = 0;
        for (U32 base = 0; base < count; base += 16) {
            auto h = lens_histogram_block16({c.timestamp, c.size}, {c.level, c.size},
                                            {c.component, c.size}, filter.mask, filter.component,
                                            filter.from, filter.to, origin, width, count, base);
            U32 counts[16];
            static_assert(offsetof(HistogramBlock16, b15) == offsetof(HistogramBlock16, b0) + 60);
            std::memcpy(counts, &h.b0, sizeof counts);
            for (U32 i = 0; i < 16; ++i)
                bins[base + i] += counts[i];
            matched = h.total_matched;
        }
        return matched;
    }
};

struct ViewRow {
    U64 line, timestamp;
    U32 level;
    std::string component, message, raw;
};

inline void seek(FILE *file, U64 offset) {
    if (offset > INT64_MAX) throw std::overflow_error("file offset exceeds platform limit");
    if (fseeko(file, static_cast<off_t>(offset), SEEK_SET)) io_failure();
}
inline void fetch(FILE *file, void *dest, std::size_t bytes) {
    if (std::fread(dest, 1, bytes, file) != bytes) throw std::runtime_error("cannot read Lens snapshot");
}

// All storage proportional to the number of input records is disk backed.
// Numeric columns are scanned one block at a time; messages are only read
// for a visible page, a clipboard copy or an explicit export.
class Store {
    struct Range {
        U64 block, first, end;
    };
    File input_, payload_ = checked_file(std::tmpfile()), index_ = checked_file(std::tmpfile());
    File ranges_ = checked_file(std::tmpfile()), errors_ = checked_file(std::tmpfile());
    Reader reader_;
    Columns block_{};
    U64 bytes_ = 0, blocks_ = 0, range_count_ = 0;
    Filter selected_;

    void save_block() {
        put(index_.get(), reinterpret_cast<const char *>(&block_), sizeof block_);
        ++blocks_;
        block_.size = 0;
    }

    void append(const ParseRecordResult &record, const char *raw) {
        if (record.status) {
            put(errors_.get(), reinterpret_cast<const char *>(&record), sizeof record);
            ++invalid;
            return;
        }
        chart.origin = std::min(chart.origin, record.ts_ms);
        chart.last = std::max(chart.last, record.ts_ms);
        block_.add(record, bytes_);
        put(payload_.get(), raw, record.byte_len);
        bytes_ += record.byte_len;
        ++valid;
        if (block_.size == capacity) save_block();
    }

    Range range_at(U64 i) const {
        Range range{};
        seek(ranges_.get(), i * sizeof range);
        fetch(ranges_.get(), &range, sizeof range);
        return range;
    }

    U64 find(U64 offset) const {
        U64 low = 0, high = range_count_;
        while (low < high) {
            auto mid = low + (high - low) / 2;
            if (range_at(mid).end <= offset)
                low = mid + 1;
            else
                high = mid;
        }
        return low;
    }

    void load_block(U64 index) {
        seek(index_.get(), index * sizeof block_);
        fetch(index_.get(), &block_, sizeof block_);
    }

    std::string raw(U32 i) const {
        std::string line(block_.length[i], '\0');
        seek(payload_.get(), block_.address[i]);
        fetch(payload_.get(), line.data(), line.size());
        return line;
    }

  public:
    Chart chart;
    U64 valid = 0, invalid = 0, matched = 0;
    explicit Store(const char *path) : input_(checked_file(std::fopen(path, "rb"))) {}

    bool step() {
        bool more = reader_.step(fileno(input_.get()),
                                 [this](const auto &r, const char *data) { append(r, data); });
        if (!more) {
            if (block_.size) save_block();
            for (auto stream : {index_.get(), payload_.get(), errors_.get()})
                flush(stream);
            input_.reset();
            chart.prepare();
        }
        return more;
    }

    ParseRecordResult diagnostic(U64 offset) const {
        ParseRecordResult error{};
        seek(errors_.get(), offset * sizeof error);
        fetch(errors_.get(), &error, sizeof error);
        return error;
    }

    void query(Filter filter, std::optional<U32> spike) {
        chart.bins.fill(0);
        selected_ = spike ? filter.spike(chart.origin, chart.width, *spike) : filter;
        matched = range_count_ = 0;
        seek(ranges_.get(), 0);
        for (U64 i = 0; i < blocks_; ++i) {
            load_block(i);
            U64 count = chart.add(block_, filter);
            if (spike) count = block_.page(selected_, 0).total_matched;
            if (!count) continue;
            Range range{i, matched, matched + count};
            put(ranges_.get(), reinterpret_cast<const char *>(&range), sizeof range);
            matched += count;
            ++range_count_;
        }
        flush(ranges_.get());
        if (spike && matched != chart.bins.at(*spike))
            throw std::runtime_error("spike selection mismatch");
    }

    template <class Consumer> void visible(U64 offset, U32 limit, Consumer consume) {
        for (auto ri = find(offset); ri < range_count_ && limit; ++ri) {
            auto range = range_at(ri);
            load_block(range.block);
            while (offset < range.end && limit) {
                auto page = block_.page(selected_, offset - range.first);
                if (!page.page_count || page.page_count > 16) throw std::runtime_error("invalid page");
                U32 indices[16];
                static_assert(offsetof(SelectionPage16, i15) == offsetof(SelectionPage16, i0) + 60);
                std::memcpy(indices, &page.i0, sizeof indices);
                for (U32 j = 0; j < page.page_count && limit; ++j) {
                    auto i = indices[j];
                    if (i >= block_.size) throw std::runtime_error("invalid row index");
                    auto text = raw(i);
                    consume(ViewRow{block_.line[i], block_.timestamp[i], block_.level[i],
                                    text.substr(block_.comp_off[i], block_.comp_len[i]),
                                    text.substr(block_.msg_off[i], block_.msg_len[i]), std::move(text)});
                    ++offset;
                    --limit;
                }
            }
        }
    }

    void export_to(FILE *dest) {
        U64 count = 0;
        for (U64 j = 0; j < range_count_; ++j) {
            load_block(range_at(j).block);
            for (U32 i = 0; i < block_.size; ++i) {
                if (!selected_.matches(block_.timestamp[i], block_.level[i], block_.component[i]))
                    continue;
                auto text = raw(i);
                put(dest, text.data(), text.size());
                put(dest, "\n", 1);
                ++count;
            }
        }
        if (count != matched) throw std::runtime_error("export selection mismatch");
        flush(dest);
    }
};
} // namespace lens
