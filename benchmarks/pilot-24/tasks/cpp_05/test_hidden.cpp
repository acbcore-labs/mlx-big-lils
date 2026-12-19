#include "sat_add.hpp"
#include <cassert>
int main() {
    assert(saturating_add_u32(UINT32_MAX, UINT32_MAX) == UINT32_MAX);
    assert(saturating_add_u32(0, UINT32_MAX) == UINT32_MAX);
    assert(saturating_add_u32(0, 0) == 0);
    return 0;
}
