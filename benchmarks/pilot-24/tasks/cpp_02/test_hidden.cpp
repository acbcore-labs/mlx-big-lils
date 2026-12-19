#include "bsearch.hpp"
#include <cassert>
int main() {
    assert(binary_search_idx({}, 5) == -1);
    assert(binary_search_idx({42}, 42) == 0);
    assert(binary_search_idx({42}, 7) == -1);
    return 0;
}
