#pragma once
#include <array>
#include <optional>
template <typename T, std::size_t N>
class RingBuf {
    std::array<T, N> buf_{};
    std::size_t head_ = 0, tail_ = 0, count_ = 0;
public:
    bool push(T val) {
        if (count_ == N) return false;
        buf_[tail_] = val;
        tail_ = (tail_ + 1) % N;
        ++count_;
        return true;
    }
    std::optional<T> pop() {
        if (count_ == 0) return std::nullopt;
        T v = buf_[head_];
        head_ = (head_ + 1) % N;
        --count_;
        return v;
    }
    std::size_t size() const { return count_; }
};
