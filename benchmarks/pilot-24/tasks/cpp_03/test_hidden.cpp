#include "clamp.hpp"
#include <cassert>
int main() {
    assert(clamp_val(0, 0, 10) == 0);
    assert(clamp_val(10, 0, 10) == 10);
    assert(clamp_val(-100, -50, -10) == -50);
    return 0;
}
