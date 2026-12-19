#include "bsearch.hpp"
#include <cassert>
int main() {
    std::vector<int> v{1, 3, 5, 7};
    assert(binary_search_idx(v, 7) == 3);
    assert(binary_search_idx(v, 1) == 0);
    return 0;
}
