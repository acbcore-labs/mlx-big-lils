#include "limiter.hpp"
#include <cassert>
int main() {
    Limiter lim(4);
    assert(!lim.allow_batch(5));
    assert(lim.remaining() == 4);
    assert(lim.allow_batch(4));
    assert(lim.remaining() == 0);
    return 0;
}
