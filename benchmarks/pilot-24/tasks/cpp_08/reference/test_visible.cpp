#include "limiter.hpp"
#include <cassert>
int main() {
    Limiter lim(3);
    assert(!lim.allow_batch(5));
    assert(lim.remaining() == 3);
    assert(lim.allow_batch(2));
    assert(lim.remaining() == 1);
    return 0;
}
