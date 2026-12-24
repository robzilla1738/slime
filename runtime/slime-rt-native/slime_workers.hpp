// Bounded native jobs. Only the coordinator calls submit/take/finish.
// A slot owns its message from admission through ordered delivery.
#pragma once

#include <algorithm>
#include <atomic>
#include <condition_variable>
#include <cstdint>
#include <exception>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <thread>
#include <type_traits>
#include <vector>

namespace slime {

// Opt in only plain, fixed-size records whose entire contents are owned.
// A Slime slice, pointer, foreign handle or mutable reference is not a message.
template <class T> struct owned_message : std::false_type {};

template <class T> class Workers {
    static_assert(owned_message<T>::value && std::is_trivially_copyable_v<T>);

  public:
    using Message = std::unique_ptr<T>;
    // Native code is pinned until all threads join. No capturing closures.
    using Function = void (*)(T &, const std::atomic<bool> &);
    struct Stats {
        std::uint64_t jobs = 0;
        std::size_t peak_pending = 0, peak_active = 0;
        std::vector<std::uint64_t> per_thread;
    };

    Workers(std::size_t threads, std::size_t window, Function function)
        : slots_(window), function_(function) {
        if (!window || !function || threads > window)
            throw std::invalid_argument("invalid worker configuration");
        stats_.per_thread.resize(threads);
        threads_.reserve(threads);
        try {
            for (std::size_t i = 0; i < threads; ++i)
                threads_.emplace_back([this, i] { run(i); });
        } catch (...) {
            finish();
            throw;
        }
    }
    Workers(const Workers &) = delete;
    Workers &operator=(const Workers &) = delete;
    ~Workers() { finish(); }

    // A full window requires a take before another admission. Never block
    // the coordinator on queue space that only the coordinator can free.
    bool full() const { return pending() == slots_.size(); }
    std::size_t pending() const { return submitted_ - delivered_; }

    void submit(Message message) {
        std::unique_lock lock(mutex_);
        if (!message || stopped_ || full()) throw std::logic_error("invalid worker admission");
        auto &slot = slots_[submitted_++ % slots_.size()];
        slot.message = std::move(message);
        stats_.jobs++;
        stats_.peak_pending = std::max(stats_.peak_pending, pending());
        if (threads_.empty()) {
            lock.unlock();
            execute(slot);
        } else {
            available_.notify_one();
        }
    }

    Message take() {
        std::unique_lock lock(mutex_);
        if (!pending() || stopped_) throw std::logic_error("no pending result");
        auto &slot = slots_[delivered_ % slots_.size()];
        completed_.wait(lock, [&] { return slot.ready; });
        if (slot.failure) std::rethrow_exception(slot.failure);
        slot.ready = false;
        ++delivered_;
        return std::move(slot.message);
    }

    // Drop queued work, cancel in-flight jobs cooperatively, then join.
    // Taking all results before finish instead provides a full drain.
    void finish() {
        {
            std::lock_guard lock(mutex_);
            if (stopped_.exchange(true)) return;
        }
        available_.notify_all();
        for (auto &thread : threads_)
            thread.join();
        for (auto &slot : slots_)
            slot.message.reset();
        delivered_ = submitted_;
    }

    // Thread IDs are unique during this pool's lifetime. Stats are stable
    // after finish. Snapshot IDs before joining (join resets std::thread::id).
    std::thread::id id(std::size_t i) const { return threads_.at(i).get_id(); }
    Stats stats() const {
        std::lock_guard lock(mutex_);
        return stats_;
    }

  private:
    struct Slot {
        Message message;
        std::exception_ptr failure;
        bool ready = false;
    };
    void execute(Slot &slot) {
        try {
            function_(*slot.message, stopped_);
        } catch (...) {
            slot.failure = std::current_exception();
        }
        std::lock_guard lock(mutex_);
        if (!threads_.empty()) --active_;
        slot.ready = true;
        completed_.notify_one();
    }
    void run(std::size_t index) {
        for (;;) {
            std::unique_lock lock(mutex_);
            available_.wait(lock, [&] { return stopped_ || next_ < submitted_; });
            if (stopped_) return;
            auto &slot = slots_[next_++ % slots_.size()];
            ++stats_.per_thread[index];
            stats_.peak_active = std::max(stats_.peak_active, ++active_);
            lock.unlock();
            execute(slot);
        }
    }

    std::vector<Slot> slots_;
    const Function function_;
    std::vector<std::thread> threads_;
    mutable std::mutex mutex_;
    std::condition_variable available_, completed_;
    std::atomic<bool> stopped_{false};
    std::uint64_t submitted_ = 0, next_ = 0, delivered_ = 0;
    std::size_t active_ = 0;
    Stats stats_;
};
} // namespace slime
