#include "sat_add.hpp"
#include <cassert>
int main() {
    assert(saturating_add_u32(UINT32_MAX, 10) == UINT32_MAX);
    assert(saturating_add_u32(5, 7) == 12);
    return 0;
}
