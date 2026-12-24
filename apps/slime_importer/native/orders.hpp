#pragma once
#include "slime_importer.h"
#include "slime_workers.hpp"
#include <array>
#include <cstring>
#include <optional>
#include <sqlite3.h>
#include <string>

namespace importer {

constexpr std::size_t max_line = 4096;
constexpr std::size_t max_rows = 1024;
constexpr std::size_t max_bytes = 65536;

struct Row {
    std::uint64_t offset;
    std::uint32_t size;
    ParsedLineOut parsed;
};

struct Batch {
    std::uint64_t first;
    std::size_t count, used;
    Row rows[max_rows];
    std::uint8_t bytes[max_bytes];

    explicit Batch(std::uint64_t number) : first(number), count(0), used(0) {}
    void append(const char *line, std::size_t length, std::uint64_t offset) {
        if (length > max_line || length > max_bytes - used || count >= max_rows)
            throw std::length_error("batch capacity exceeded");
        auto &row = rows[count++];
        row.offset = offset;
        row.size = static_cast<std::uint32_t>(length);
        std::memcpy(bytes + used, line, length);
        used += length;
    }
};

inline void parse(Batch &batch, const std::atomic<bool> &stopped) {
    std::size_t cursor = 0;
    for (std::size_t i = 0; i < batch.count && !stopped; ++i) {
        auto &row = batch.rows[i];
        SlimeSlice_U8 line{batch.bytes + cursor, row.size};
        cursor += row.size;
        auto &p = row.parsed;
        if (slime_importer_parse_line(line, batch.first + i, row.offset, &p)) continue;
        // ASCII syntax errors and malformed UTF-8 have different remediation.
        Utf8StreamState utf{};
        if (slime_importer_utf8_feed_chunk(&utf, line) || slime_importer_utf8_finish(&utf)) {
            p.err_field = 0;
            p.err_kind = 6;
            p.err_start = row.offset + utf.err_offset;
            p.err_end = p.err_start + 1;
        }
    }
}

inline void check(int code) {
    if (code != SQLITE_OK) throw std::runtime_error(sqlite3_errstr(code));
}

class Statement {
    sqlite3_stmt *stmt_ = nullptr;

  public:
    Statement(sqlite3 *db, const char *sql) { check(sqlite3_prepare_v2(db, sql, -1, &stmt_, nullptr)); }
    Statement(const Statement &) = delete;
    ~Statement() { sqlite3_finalize(stmt_); }
    void bind(int index, std::int64_t value) { check(sqlite3_bind_int64(stmt_, index, value)); }
    void key(const std::string &value) {
        check(sqlite3_bind_text(stmt_, 1, value.c_str(), -1, SQLITE_TRANSIENT));
    }
    bool step() {
        auto rc = sqlite3_step(stmt_);
        if (rc == SQLITE_ROW) return true;
        if (rc != SQLITE_DONE) check(rc);
        return false;
    }
    std::int64_t get(int index) const { return sqlite3_column_int64(stmt_, index); }
    void reset() { check(sqlite3_reset(stmt_)); }
};

// Only the ordered stage owns this connection. An empty filename requests a
// private SQLite temporary file, with a fixed page cache and spilling enabled.
class Database {
    std::unique_ptr<sqlite3, decltype(&sqlite3_close)> db_{nullptr, sqlite3_close};
    void execute(const char *sql) { check(sqlite3_exec(db_.get(), sql, nullptr, nullptr, nullptr)); }
    std::optional<Statement> lookup_, insert_, prior_, save_;
    std::string key_;
    bool replay_ = false;
    std::int64_t expected_ = 0;

    // Map the full u64 domain bijectively to SQLite's signed INTEGER.
    static std::int64_t id_key(std::uint64_t id) {
        std::int64_t key;
        std::memcpy(&key, &id, sizeof key);
        return key;
    }

  public:
    Database(const char *filename, std::string request) : key_(std::move(request)) {
        sqlite3 *db = nullptr;
        auto rc = sqlite3_open(filename, &db);
        db_.reset(db);
        check(rc);
        execute("PRAGMA cache_size=-4096; PRAGMA mmap_size=0; PRAGMA cache_spill=ON;"
                "PRAGMA synchronous=FULL; BEGIN IMMEDIATE;"
                "CREATE TABLE IF NOT EXISTS orders(id INTEGER PRIMARY KEY, cents INTEGER NOT NULL "
                "CHECK(cents>=0));");
        lookup_.emplace(db, "SELECT cents FROM orders WHERE id=?");
        insert_.emplace(db, "INSERT INTO orders VALUES(?,?)");
        if (key_.empty()) return;
        execute("CREATE TABLE IF NOT EXISTS imports(key TEXT PRIMARY KEY, rows INTEGER NOT NULL);"
                "CREATE TABLE IF NOT EXISTS receipts(key TEXT, seq INTEGER, id INTEGER, cents INTEGER,"
                "code INTEGER, delta INTEGER, PRIMARY KEY(key,seq)) WITHOUT ROWID;");
        Statement count(db, "SELECT rows FROM imports WHERE key=?");
        count.key(key_);
        replay_ = count.step();
        if (replay_) expected_ = count.get(0);
        prior_.emplace(db, "SELECT id,cents,code,delta FROM receipts WHERE key=? AND seq=?");
        save_.emplace(db, "INSERT INTO receipts VALUES(?,?,?,?,?,?)");
        prior_->key(key_);
        save_->key(key_);
    }

    std::optional<std::int64_t> lookup(std::uint64_t id) {
        lookup_->bind(1, id_key(id));
        std::optional<std::int64_t> old;
        if (lookup_->step()) old = lookup_->get(0);
        lookup_->reset();
        return old;
    }

    // On a lost acknowledgement, check each original logical row and return
    // its stored decision. Never rerun the policy against the post-import DB.
    std::uint32_t apply(StreamSummary &summary, const ParsedLineOut &row) {
        auto seq = static_cast<std::int64_t>(summary.records_total);
        if (replay_) {
            prior_->bind(2, seq);
            if (!prior_->step() || prior_->get(0) != id_key(row.id) || prior_->get(1) != row.cents)
                throw std::invalid_argument("request key reused with different order");
            auto code = static_cast<std::uint32_t>(prior_->get(2));
            summary.last_cents_delta = prior_->get(3);
            prior_->reset();
            ++summary.records_total;
            return code;
        }
        auto old = lookup(row.id);
        auto code =
            slime_importer_apply_row(&summary, row.id, row.cents, old.has_value(), old.value_or(0));
        if (code == 1) {
            insert_->bind(1, id_key(row.id));
            insert_->bind(2, row.cents);
            insert_->step();
            insert_->reset();
        }
        if (save_) {
            save_->bind(2, seq);
            save_->bind(3, id_key(row.id));
            save_->bind(4, row.cents);
            save_->bind(5, code);
            save_->bind(6, summary.last_cents_delta);
            save_->step();
            save_->reset();
        }
        return code;
    }

    bool replay() const { return replay_; }

    void commit(std::uint64_t rows, bool dry = false) {
        if (replay_) {
            if (rows != static_cast<std::uint64_t>(expected_))
                throw std::invalid_argument("request key reused with different length");
        } else if (!key_.empty()) {
            Statement count(db_.get(), "INSERT INTO imports VALUES(?,?)");
            count.key(key_);
            count.bind(2, static_cast<std::int64_t>(rows));
            count.step();
        }
        execute(dry ? "ROLLBACK" : "COMMIT");
    }
};
} // namespace importer

namespace slime {
template <> struct owned_message<importer::Batch> : std::true_type {};
} // namespace slime
