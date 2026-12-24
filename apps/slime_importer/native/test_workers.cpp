#include "orders.hpp"
#include <cassert>
#include <chrono>
#include <iostream>
#include <set>

using namespace importer;
using Pool = slime::Workers<Batch>;
using namespace std::chrono_literals;

namespace {
struct Cancelled {};
std::atomic<unsigned> active{0};
std::atomic<unsigned> arrived{0};

void overlap(Batch &batch, const std::atomic<bool> &stop) {
    ++active;
    ++arrived;
    const auto deadline = std::chrono::steady_clock::now() + 15s;
    while (arrived < 4 && !stop && std::chrono::steady_clock::now() < deadline)
        std::this_thread::yield();
    assert(arrived >= 4);
    if (batch.first == 1) {
        // Force the head to finish last. All other work may run but no
        // unbounded admission or out-of-order delivery is allowed.
        while (arrived < 8 && !stop)
            std::this_thread::yield();
    }
    parse(batch, stop);
    --active;
}

void until_stopped(Batch &, const std::atomic<bool> &stop) {
    ++active;
    while (!stop)
        std::this_thread::yield();
    --active;
}

void lifecycle() {
    Pool workers(4, 8, overlap);
    std::set<std::thread::id> ids;
    for (int i = 0; i < 4; ++i)
        ids.insert(workers.id(i));
    assert(ids.size() == 4 && !ids.count(std::this_thread::get_id()));
    for (int i = 1; i <= 8; ++i)
        workers.submit(std::make_unique<Batch>(i));
    assert(workers.full());
    try {
        workers.submit(std::make_unique<Batch>(9));
        assert(false);
    } catch (const std::logic_error &) {
    }
    for (unsigned i = 1; i <= 8; ++i)
        assert(workers.take()->first == i);
    workers.finish();
    assert(!active && workers.stats().peak_active == 4 && workers.stats().peak_pending == 8);
    {
        Pool abandoned(1, 2, until_stopped);
        abandoned.submit(std::make_unique<Batch>(1));
        abandoned.submit(std::make_unique<Batch>(2));
        while (!active)
            std::this_thread::yield();
        // Early consumer exit joins the running worker and drops queued work.
    }
    assert(!active);
    try {
        Pool failed(1, 2,
                    [](Batch &, const std::atomic<bool> &) { throw std::runtime_error("worker"); });
        failed.submit(std::make_unique<Batch>(1));
        failed.take();
        assert(false);
    } catch (const std::runtime_error &err) {
        assert(std::string(err.what()) == "worker");
    }
}

enum class Point { none, before_admit, mid_parse, after_commit_lost_reply };
const std::string lines[] = {"70,500", "71,1275", "72,900", "73,-50"};
const unsigned decisions[] = {1, 4, 2, 3};
const int deltas[] = {0, -25, 0, 0};

void cancel_in_parse(Batch &batch, const std::atomic<bool> &stopped) {
    if (batch.first == 1) {
        batch.count = 1;
        parse(batch, stopped);
        assert(batch.rows[0].parsed.id == 70);
        throw Cancelled{};
    }
    parse(batch, stopped);
}

void run(const std::string &file, std::size_t threads, std::size_t chunk, Point point, bool retry) {
    Database db(file.c_str(), "section6");
    assert(db.replay() == retry);
    StreamSummary summary{};
    Pool workers(threads, 2 * threads, point == Point::mid_parse ? cancel_in_parse : parse);
    auto deliver = [&] {
        auto batch = workers.take();
        assert(summary.records_total + 1 == batch->first);
        for (std::size_t i = 0; i < batch->count; i++) {
            auto seq = summary.records_total;
            auto &row = batch->rows[i].parsed;
            assert(row.ok && row.id == 70 + seq);
            assert(db.apply(summary, row) == decisions[seq]);
            assert(summary.last_cents_delta == deltas[seq]);
        }
    };
    try {
        if (point == Point::before_admit) throw Cancelled{};
        for (std::size_t start = 0; start < 4; start += chunk) {
            auto batch = std::make_unique<Batch>(start + 1);
            for (auto i = start; i < std::min(start + chunk, std::size_t(4)); ++i)
                batch->append(lines[i].data(), lines[i].size(), 0);
            if (workers.full()) deliver();
            workers.submit(std::move(batch));
        }
        while (workers.pending())
            deliver();
        assert(summary.records_total == 4);
        assert(summary.inserted == (retry ? 0 : 1));
        assert(summary.total_cents == (retry ? 0 : 500));
        assert(summary.legacy_cents_delta == (retry ? 0 : -25));
        db.commit(summary.records_total);
        if (point == Point::after_commit_lost_reply) throw Cancelled{};
        assert(point == Point::none);
    } catch (const Cancelled &) {
        assert(point != Point::none);
        if (point != Point::after_commit_lost_reply) assert(!summary.records_total);
    }
    workers.finish();
    auto stats = workers.stats();
    auto jobs = (4 + chunk - 1) / chunk;
    if (point == Point::before_admit) jobs = 0;
    if (point == Point::mid_parse) jobs = std::min(jobs, 2 * threads);
    assert(stats.jobs == jobs);
    assert(stats.peak_active <= threads && stats.peak_pending <= 2 * threads);
    if (stats.jobs) assert(stats.peak_active);
}

void matrix(const std::string &root) {
    int i = 0;
    for (auto chunk : {1, 2, 4, 8})
        for (auto threads : {1, 4})
            for (auto point :
                 {Point::none, Point::before_admit, Point::mid_parse, Point::after_commit_lost_reply}) {
                auto file = root + "/" + std::to_string(++i) + ".sqlite";
                {
                    Database seed(file.c_str(), "");
                    StreamSummary s{};
                    ParsedLineOut a{}, b{};
                    a.id = 71;
                    a.cents = 1250;
                    b.id = 72;
                    b.cents = 900;
                    assert(seed.apply(s, a) == 1 && seed.apply(s, b) == 1);
                    seed.commit(2);
                }
                run(file, threads, chunk, point, false);
                if (point == Point::after_commit_lost_reply)
                    run(file, threads, chunk, Point::none, true);
                Database check(file.c_str(), "section6");
                bool committed = point == Point::none || point == Point::after_commit_lost_reply;
                assert(check.replay() == committed);
                assert(check.lookup(70) ==
                       (committed ? std::optional<std::int64_t>(500) : std::nullopt));
                assert(check.lookup(71) == 1250 && check.lookup(72) == 900 && !check.lookup(73));
            }
    assert(i == 32);
}
} // namespace

int main(int argc, char **argv) {
    assert(argc == 2);
    lifecycle();
    matrix(argv[1]);
    std::cout << "Native worker lifecycle, four-way overlap and all 32 import scenarios passed\n";
}
