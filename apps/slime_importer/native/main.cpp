#include "orders.hpp"
#include <cerrno>
#include <charconv>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <fcntl.h>
#include <filesystem>
#include <iostream>
#include <poll.h>
#include <pthread.h>
#include <sstream>
#include <string_view>
#include <sys/stat.h>
#include <unistd.h>
#include <utility>

namespace {
using namespace importer;
using Pool = slime::Workers<Batch>;

volatile std::sig_atomic_t interrupted = 0;
void interrupt(int signal) { interrupted = signal; }
struct Cancelled {};
struct Invalid {};
void checkpoint() {
    if (interrupted) throw Cancelled{};
}

void io_error() {
    checkpoint();
    throw std::runtime_error(std::strerror(errno));
}

struct Options {
    std::size_t threads = 0, chunk = max_rows;
    bool dry = false, fixture = false, stats = false, exact = true;
    std::string file, output, ledger, key;
};

std::size_t number(std::string_view value, std::size_t min, std::size_t max) {
    std::size_t n = 0;
    auto end = value.data() + value.size();
    auto result = std::from_chars(value.data(), end, n);
    if (result.ec != std::errc{} || result.ptr != end || n < min || n > max)
        throw std::invalid_argument("invalid number or outside allowed range");
    return n;
}

Options options(int argc, char **argv) {
    Options opt;
    bool positional = false;
    for (int i = 1; i < argc; ++i) {
        std::string arg(argv[i]);
        auto value = [&]() -> std::string {
            if (++i == argc || !*argv[i]) throw std::invalid_argument("missing option value");
            return argv[i];
        };
        if (positional || arg == "-" || arg[0] != '-') {
            if (!opt.file.empty() || arg.empty()) throw std::invalid_argument("expected one input");
            opt.file = arg;
        } else if (arg == "--")
            positional = true;
        else if (arg == "--help" || arg == "-h") {
            std::cout << R"(Usage: slime-import [options] [file|-]
Read id,cents records (LF or CRLF, at most 4096 bytes before LF).
Write id,cents,decision,legacy_delta CSV. Summary and errors use stderr.
  --dry-run             Validate and summarize without publishing or committing
  -o PATH               Atomically publish a complete output file
  --dedup=sqlite        Exact disk-backed duplicate detection (default)
  --dedup=none          Treat each row independently
  --ledger DB --key ID  Persist orders and replay identical imports exactly once
  --workers N           0 sequential (default), 1..16 native workers
  --chunk N             1..1024 records per job (default 1024, max 64 KiB)
  --stats               Report thread IDs and peak queued bytes on stderr
  --fixture             Verify the four-record Section 6 fixture
Exit codes: 0 success, 2 usage/key conflict, 3 invalid input/overflow, 4 I/O
or worker failure, 130 interrupt, 143 termination. Stdout may contain a prefix.
)";
            std::exit(0);
        } else if (arg == "--dry-run")
            opt.dry = true;
        else if (arg == "--stats")
            opt.stats = true;
        else if (arg == "--fixture")
            opt.fixture = true;
        else if (arg == "--dedup=none")
            opt.exact = false;
        else if (arg == "--dedup=sqlite")
            opt.exact = true;
        else if (arg == "--workers")
            opt.threads = number(value(), 0, 16);
        else if (arg == "--chunk")
            opt.chunk = number(value(), 1, max_rows);
        else if (arg == "--ledger")
            opt.ledger = value();
        else if (arg == "--key")
            opt.key = value();
        else if (arg == "-o")
            opt.output = value();
        else
            throw std::invalid_argument("unknown option");
    }
    if (opt.ledger.empty() != opt.key.empty() || (!opt.exact && !opt.key.empty()) ||
        (opt.dry && !opt.output.empty()) || (opt.fixture && argc != 2) || opt.ledger == ":memory:" ||
        opt.key.size() > 256)
        throw std::invalid_argument("incompatible options");
    return opt;
}

// Never publish a partial result. The temporary file shares the destination's
// filesystem so rename is atomic. Only paths created by this object are unlinked.
class Output {
    std::string temp_, path_, buffer_;
    int fd_ = STDOUT_FILENO;

  public:
    explicit Output(const std::string &path) : path_(path) {
        if (path.empty()) return;
        temp_ = path + ".tmp.XXXXXX";
        fd_ = mkstemp(temp_.data());
        if (fd_ < 0) io_error();
    }
    Output(const Output &) = delete;
    ~Output() {
        if (fd_ >= 0 && fd_ != STDOUT_FILENO) close(fd_);
        if (!temp_.empty()) unlink(temp_.c_str());
    }
    void row(const ParsedLineOut &p, unsigned code, std::int64_t delta) {
        const char *names[] = {"", "Insert", "Unchanged", "RejectNegative", "ReviewConflict"};
        if (!code || code > 4) throw std::runtime_error("unknown policy decision");
        buffer_ += std::to_string(p.id) + "," + std::to_string(p.cents) + "," + names[code] + "," +
                   std::to_string(delta) + "\n";
        if (buffer_.size() >= 32768) flush();
    }
    void flush() {
        std::size_t sent = 0;
        while (sent < buffer_.size()) {
            checkpoint();
            auto n = write(fd_, buffer_.data() + sent, buffer_.size() - sent);
            if (n < 0 && errno == EINTR) continue;
            if (n <= 0) io_error();
            sent += static_cast<std::size_t>(n);
        }
        buffer_.clear();
    }
    void seal() {
        flush();
        if (temp_.empty()) return;
        if (fsync(fd_) || close(std::exchange(fd_, -1))) io_error();
    }
    void publish() {
        if (temp_.empty()) return;
        if (rename(temp_.c_str(), path_.c_str())) io_error();
        temp_.clear();
    }
};

std::string json_escape(std::string_view text) {
    std::string out;
    out.reserve(text.size());
    for (unsigned char ch : text) {
        if (ch == '"' || ch == '\\') {
            out.push_back('\\');
            out.push_back(static_cast<char>(ch));
        } else if (ch == '\n')
            out += "\\n";
        else if (ch == '\r')
            out += "\\r";
        else if (ch == '\t')
            out += "\\t";
        else if (ch < 0x20) {
            constexpr char hex[] = "0123456789abcdef";
            out += "\\u00";
            out.push_back(hex[ch >> 4]);
            out.push_back(hex[ch & 0x0f]);
        } else
            out.push_back(static_cast<char>(ch));
    }
    return out;
}

[[noreturn]] void invalid(std::uint64_t number, std::uint64_t first, std::uint64_t end,
                          const char *field, const char *error) {
    std::cerr << "{\"error\":\"" << error << "\",\"line\":" << number << ",\"byte_start\":" << first
              << ",\"byte_end\":" << end << ",\"field\":\"" << field << "\"}\n";
    throw Invalid{};
}

void report(const StreamSummary &s, bool replay = false) {
    std::cerr << "{\"records\":" << s.records_total << ",\"inserted\":" << s.inserted
              << ",\"unchanged\":" << s.unchanged << ",\"rejected_negative\":" << s.rejected_negative
              << ",\"review_conflicts\":" << s.review_conflicts
              << ",\"policy_changes\":" << s.policy_changes << ",\"total_cents\":" << s.total_cents
              << ",\"legacy_cents_delta\":" << s.legacy_cents_delta
              << ",\"replay\":" << (replay ? "true" : "false") << "}\n";
}

class Import {
    const Options &opt_;
    Output output_;
    std::optional<Database> db_;
    StreamSummary summary_{};
    Pool pool_;
    std::unique_ptr<Batch> batch_;
    std::uint64_t line_ = 1;

    void drain_one() {
        auto batch = pool_.take();
        for (std::size_t i = 0; i < batch->count; ++i) {
            checkpoint();
            const auto &row = batch->rows[i];
            const auto &p = row.parsed;
            if (!p.ok) {
                constexpr const char *fields[] = {"record", "id", "cents"};
                constexpr const char *errors[] = {
                    "",         "empty",       "missing_comma", "extra_field", "invalid_digit",
                    "overflow", "invalid_utf8"};
                if (p.err_field >= std::size(fields) || p.err_kind >= std::size(errors))
                    throw std::runtime_error("invalid parser result");
                invalid(batch->first + i, p.err_start, p.err_end, fields[p.err_field],
                        errors[p.err_kind]);
            }
            auto decision =
                db_ ? db_->apply(summary_, p) : slime_importer_apply_row(&summary_, p.id, p.cents, 0, 0);
            if (summary_.total_overflowed || summary_.delta_overflowed)
                invalid(batch->first + i, row.offset, row.offset + row.size, "cents",
                        summary_.total_overflowed ? "total_overflow" : "delta_overflow");
            if (!opt_.dry) output_.row(p, decision, summary_.last_cents_delta);
        }
    }
    void submit() {
        if (!batch_) return;
        if (pool_.full()) drain_one();
        checkpoint();
        pool_.submit(std::move(batch_));
    }

  public:
    explicit Import(const Options &opt)
        : opt_(opt), output_(opt.output), pool_(opt.threads, opt.threads ? 2 * opt.threads : 1, parse) {
        if (!opt.exact) return;
        if (opt.dry && !opt.ledger.empty() && !std::filesystem::exists(opt.ledger)) {
            // A dry run against a new ledger must not create even an empty file.
            db_.emplace("", opt.key);
        } else {
            db_.emplace(opt.ledger.c_str(), opt.key);
        }
    }
    void drain() {
        submit();
        while (pool_.pending())
            drain_one();
        output_.flush();
    }
    void add(const std::string &line, std::uint64_t offset) {
        if (batch_ && batch_->used + line.size() > max_bytes) submit();
        if (!batch_) batch_ = std::make_unique<Batch>(line_);
        batch_->append(line.data(), line.size(), offset);
        ++line_;
        if (batch_->count >= opt_.chunk) submit();
    }
    void read_input(int fd) {
        char bytes[max_bytes];
        std::string line;
        std::uint64_t offset = 0;
        for (;;) {
            checkpoint();
            // Drain complete records before blocking on an idle producer.
            pollfd source{fd, POLLIN, 0};
            if ((batch_ || pool_.pending()) && poll(&source, 1, 0) == 0) drain();
            // Bound interrupt latency even if a signal arrived between polls.
            auto ready = poll(&source, 1, 100);
            if (!ready || (ready < 0 && errno == EINTR)) continue;
            if (ready < 0) io_error();
            checkpoint();
            auto n = read(fd, bytes, sizeof bytes);
            if (n < 0 && errno == EINTR) continue;
            if (n < 0) io_error();
            if (!n) break;
            const char *pos = bytes;
            const char *end = bytes + n;
            while (pos < end) {
                auto lf = static_cast<const char *>(std::memchr(pos, '\n', end - pos));
                auto len = (lf ? lf : end) - pos;
                if (line.size() + len > max_line) {
                    drain();
                    invalid(line_, offset + max_line, offset + max_line + 1, "record", "too_long");
                }
                line.append(pos, len);
                if (!lf) break;
                add(line, offset);
                offset += line.size() + 1;
                line.clear();
                pos = lf + 1;
            }
        }
        if (!line.empty()) add(line, offset);
        drain();
    }
    void finish() {
        std::ostringstream ids;
        for (std::size_t i = 0; i < opt_.threads; ++i)
            ids << (i ? ",\"" : "\"") << pool_.id(i) << '"';
        pool_.finish();
        output_.seal();
        checkpoint();
        if (db_) db_->commit(summary_.records_total, opt_.dry);
        // Once committed always try to publish, even on a late interrupt.
        output_.publish();
        report(summary_, db_ && db_->replay());
        if (opt_.stats) {
            auto stats = pool_.stats();
            std::cerr << "{\"jobs\":" << stats.jobs << ",\"peak_active\":" << stats.peak_active
                      << ",\"peak_pending\":" << stats.peak_pending
                      << ",\"peak_queue_bytes\":" << stats.peak_pending * sizeof(Batch)
                      << ",\"threads\":[" << ids.str() << "],\"jobs_by_thread\":[";
            for (std::size_t i = 0; i < opt_.threads; ++i)
                std::cerr << (i ? "," : "") << stats.per_thread[i];
            std::cerr << "]}\n";
        }
    }
};
} // namespace

int main(int argc, char **argv) {
    try {
        auto opt = options(argc, argv);
        if (opt.fixture) {
            StreamSummary fixture{};
            if (!slime_importer_run_fixture(&fixture)) throw std::runtime_error("fixture failed");
            report(fixture);
            return 0;
        }
        std::signal(SIGPIPE, SIG_IGN);
        struct sigaction action{};
        action.sa_handler = interrupt;
        sigemptyset(&action.sa_mask);
        if (sigaction(SIGINT, &action, nullptr) || sigaction(SIGTERM, &action, nullptr)) io_error();
        int fd = opt.file.empty() || opt.file == "-" ? STDIN_FILENO : open(opt.file.c_str(), O_RDONLY);
        if (fd < 0) io_error();
        struct stat input{}, dest{}, ledger{};
        if (fstat(fd, &input)) io_error();
        auto same = [](const struct stat &a, const struct stat &b) {
            return a.st_dev == b.st_dev && a.st_ino == b.st_ino;
        };
        bool out_exists = !opt.output.empty() && !stat(opt.output.c_str(), &dest);
        bool db_exists = !opt.ledger.empty() && !stat(opt.ledger.c_str(), &ledger);
        if (!opt.ledger.empty()) {
            namespace fs = std::filesystem;
            const auto database = fs::weakly_canonical(fs::absolute(opt.ledger)).string();
            for (auto &path : {opt.file, opt.output}) {
                if (path.empty()) continue;
                auto name = fs::weakly_canonical(fs::absolute(path)).string();
                if (name == database || name == database + "-wal" || name == database + "-shm" ||
                    name == database + "-journal")
                    throw std::invalid_argument("input or output conflicts with ledger");
            }
        }
        if ((out_exists && (same(input, dest) || !S_ISREG(dest.st_mode))) ||
            (db_exists && (same(input, ledger) || (out_exists && same(dest, ledger)))))
            throw std::invalid_argument("use separate input, output file and database");
        // All workers inherit the mask; only the coordinator handles signals.
        sigset_t signals, saved;
        sigemptyset(&signals);
        sigaddset(&signals, SIGINT);
        sigaddset(&signals, SIGTERM);
        if (pthread_sigmask(SIG_BLOCK, &signals, &saved)) throw std::runtime_error("signal mask");
        Import importer(opt);
        if (pthread_sigmask(SIG_SETMASK, &saved, nullptr)) throw std::runtime_error("signal mask");
        importer.read_input(fd);
        if (fd != STDIN_FILENO && close(fd)) io_error();
        importer.finish();
        return 0;
    } catch (const Invalid &) {
        return 3;
    } catch (const Cancelled &) {
        std::cerr << "{\"error\":\"cancelled\"}\n";
        return 128 + interrupted;
    } catch (const std::invalid_argument &e) {
        std::cerr << "{\"error\":\"usage\",\"message\":\"" << json_escape(e.what()) << "\"}\n";
        return 2;
    } catch (const std::filesystem::filesystem_error &e) {
        std::cerr << "{\"error\":\"file_path\",\"code\":" << e.code().value() << "}\n";
        return 4;
    } catch (const std::exception &e) {
        std::cerr << "{\"error\":\"import_failed\",\"message\":\"" << json_escape(e.what())
                  << "\"}\n";
        return 4;
    }
}
