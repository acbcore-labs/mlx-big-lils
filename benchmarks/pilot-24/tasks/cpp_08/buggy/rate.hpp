#pragma once
class TokenBucket {
    int tokens_;
public:
    explicit TokenBucket(int init) : tokens_(init) {}
    bool try_take() {
        if (tokens_ < 1) return false;
        --tokens_;
        return true;
    }
    int remaining() const { return tokens_; }
};
