#include "clamp.hpp"
#include <cassert>
int main() {
    assert(clamp_val(-5, 0, 10) == 0);
    assert(clamp_val(25, 0, 10) == 10);
    assert(clamp_val(5, 0, 10) == 5);
    return 0;
}
