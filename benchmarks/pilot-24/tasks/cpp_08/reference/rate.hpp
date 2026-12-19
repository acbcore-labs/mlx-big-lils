#pragma once
class TokenBucket {
    int tokens_;
public:
    explicit TokenBucket(int init) : tokens_(init) {}
    bool try_take(int n = 1) {
        if (n < 0 || tokens_ < n) return false;
        tokens_ -= n;
        return true;
    }
    int remaining() const { return tokens_; }
};
