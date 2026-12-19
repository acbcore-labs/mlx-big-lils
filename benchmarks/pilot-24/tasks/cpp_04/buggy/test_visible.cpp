#include "ring.hpp"
#include <cassert>
int main() {
    RingBuf<int, 2> r;
    assert(r.push(10));
    assert(r.push(20));
    assert(!r.push(30));
    assert(r.pop() == 10);
    return 0;
}
