#pragma once
#include "rate.hpp"
class Limiter {
    TokenBucket bucket_;
public:
    explicit Limiter(int cap) : bucket_(cap) {}
    bool allow_batch(int n) {
        for (int i = 0; i < n; ++i) {
            if (!bucket_.try_take()) return false;
        }
        return true;
    }
    int remaining() const { return bucket_.remaining(); }
};
