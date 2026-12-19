#pragma once
#include "rate.hpp"
class Limiter {
    TokenBucket bucket_;
public:
    explicit Limiter(int cap) : bucket_(cap) {}
    bool allow_batch(int n) {
        return bucket_.try_take(n);
    }
    int remaining() const { return bucket_.remaining(); }
};
