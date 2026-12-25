#include "lens.hpp"
#include <charconv>
#include <csignal>
#include <iostream>
#include <string_view>
#include <vector>

namespace {
using namespace lens;

U64 number(std::string_view text, U64 low, U64 high) {
    U64 value = 0;
    auto end = text.data() + text.size();
    auto result = std::from_chars(text.data(), end, value);
    if (result.ec != std::errc{} || result.ptr != end || value < low || value > high)
        throw std::invalid_argument("invalid number or value out of range");
    return value;
}

U32 level_mask(std::string_view list) {
    U32 mask = 0;
    while (true) {
        auto sep = list.find(',');
        auto name = list.substr(0, sep);
        auto it = std::find(std::begin(levels), std::end(levels), name);
        if (it == std::end(levels)) throw std::invalid_argument("unknown severity");
        mask |= 1u << (it - std::begin(levels));
        if (sep == list.npos) return mask;
        list.remove_prefix(sep + 1);
    }
}

struct Query {
    Filter filter;
    std::optional<U64> origin;
    U64 width = 1000;
    U32 bins = 16;
    std::optional<U32> spike;
    bool summary = false;
    std::string file;
};

Query arguments(int argc, char **argv) {
    Query query;
    bool positional = false;
    for (int i = 1; i < argc; ++i) {
        std::string arg = argv[i];
        auto value = [&]() -> std::string {
            if (++i >= argc || !*argv[i]) throw std::invalid_argument("missing option value");
            return argv[i];
        };
        if (positional || arg == "-" || arg[0] != '-') {
            if (!query.file.empty() || arg.empty()) throw std::invalid_argument("expected one input");
            query.file = arg;
        } else if (arg == "--")
            positional = true;
        else if (arg == "--summary")
            query.summary = true;
        else if (arg == "--level")
            query.filter.mask = level_mask(value());
        else if (arg == "--component")
            query.filter.component = component_id(value());
        else if (arg == "--from")
            query.filter.from = number(value(), 0, last_ms);
        else if (arg == "--to")
            query.filter.to = number(value(), 0, last_ms);
        else if (arg == "--hist-start")
            query.origin = number(value(), 0, last_ms);
        else if (arg == "--bucket-ms")
            query.width = number(value(), 1, last_ms);
        else if (arg == "--bins")
            query.bins = number(value(), 1, 4096);
        else if (arg == "--spike")
            query.spike = number(value(), 0, 4095);
        else if (arg == "-h" || arg == "--help") {
            std::cout << R"(Usage: lens [options] [path|-]
Stream matching JSONL to stdout. Diagnostics and summary are JSON Lines on stderr.
  --level DEBUG,INFO,WARN,ERROR   Comma-separated severities (default all)
  --component NAME                Decoded UTF-8 component name
  --from MS --to MS               Inclusive time range (default all)
  --hist-start MS                 Histogram origin (default first valid timestamp)
  --bucket-ms MS --bins N         Bucket width and count (defaults 1000 and 16)
  --spike INDEX                   Select a zero-based histogram bucket
  --summary                       Print only the JSON summary to stdout
Exit 0 on success or closed consumer, 2 on usage errors, 3 after skipping
invalid records, 4 on other I/O or runtime errors.
)";
            std::exit(0);
        } else
            throw std::invalid_argument("unknown option");
    }
    if (query.spike && *query.spike >= query.bins)
        throw std::invalid_argument("spike outside histogram");
    if (query.filter.from > query.filter.to) throw std::invalid_argument("invalid time range");
    return query;
}

struct Scan {
    Query query;
    Filter selected;
    std::vector<U64> histogram;
    U64 valid = 0, invalid = 0, matched = 0, out_of_range = 0, bytes = 0;
    U64 digest = lens_digest_init();
    U64 counts[4] = {};

    explicit Scan(Query q) : query(std::move(q)), selected(query.filter), histogram(query.bins) {}

    void operator()(const ParseRecordResult &r, const char *data) {
        if (r.status) {
            ++invalid;
            std::cerr << "{\"line_num\":" << r.line_num << ",\"byte_offset\":" << r.byte_offset
                      << ",\"error_byte_offset\":" << r.error_byte_offset
                      << ",\"error_field\":" << r.error_field << ",\"status\":" << r.status
                      << ",\"error\":\"" << statuses[r.status] << "\"}\n";
            return;
        }
        if (!valid) {
            if (!query.origin) query.origin = r.ts_ms;
            if (query.spike) selected = query.filter.spike(*query.origin, query.width, *query.spike);
        }
        ++valid;
        if (!selected.matches(r.ts_ms, r.level, r.component_id)) return;
        auto bin = lens_histogram_bin_index(r.ts_ms, *query.origin, query.width, query.bins);
        if (bin < 0)
            ++out_of_range;
        else
            ++histogram[bin];
        ++counts[r.level];
        digest = lens_digest_row(digest, r.line_num, r.ts_ms, r.level, r.component_id, r.byte_offset,
                                 r.byte_len);
        bytes += r.byte_len;
        ++matched;
        if (!query.summary) {
            put(stdout, data, r.byte_len);
            put(stdout, "\n", 1);
            if (matched == 1) flush(stdout);
        }
    }

    void report() const {
        auto &out = query.summary ? std::cout : std::cerr;
        out << "{\"valid\":" << valid << ",\"invalid\":" << invalid << ",\"matched_rows\":" << matched
            << ",\"matched_payload_bytes\":" << bytes << ",\"matched_export_bytes\":" << bytes + matched
            << ",\"selection_digest\":\"" << digest << "\",\"level_counts\":[" << counts[0] << ','
            << counts[1] << ',' << counts[2] << ',' << counts[3]
            << "],\"hist_start_ms\":" << query.origin.value_or(0)
            << ",\"bucket_width_ms\":" << query.width << ",\"out_of_range\":" << out_of_range
            << ",\"bins\":[";
        for (std::size_t i = 0; i < histogram.size(); ++i)
            out << (i ? "," : "") << histogram[i];
        out << "]}\n" << std::flush;
        if (!out) io_failure();
    }
};
} // namespace

int main(int argc, char **argv) {
    std::signal(SIGPIPE, SIG_IGN);
    try {
        verify_abi();
        Scan scan(arguments(argc, argv));
        auto &path = scan.query.file;
        auto input = checked_file(path.empty() || path == "-" ? stdin : std::fopen(path.c_str(), "rb"));
        Reader reader;
        while (reader.step(fileno(input.get()), scan)) {
        }
        flush(stdout);
        scan.report();
        return scan.invalid ? 3 : 0;
    } catch (const std::invalid_argument &error) {
        std::cerr << "lens: " << error.what() << ". Try --help.\n";
        return 2;
    } catch (const PipeClosed &) {
        return 0;
    } catch (const std::exception &error) {
        std::cerr << "lens: " << error.what() << '\n';
        return 4;
    }
}
