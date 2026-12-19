#include "ring.hpp"
#include <cassert>
int main() {
    RingBuf<int, 2> r;
    assert(!r.pop().has_value());
    assert(r.push(1) && r.push(2) && !r.push(3));
    assert(r.pop() == 1 && r.push(3) && r.size() == 2);
    assert(r.pop() == 2 && r.pop() == 3 && !r.pop().has_value());
    return 0;
}
