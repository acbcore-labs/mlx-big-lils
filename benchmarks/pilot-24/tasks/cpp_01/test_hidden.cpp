#include "tree.hpp"
#include <cassert>
int main() {
    Node a{1, nullptr, nullptr};
    Node b{2, nullptr, &a};
    assert(!is_leaf(nullptr));
    assert(is_leaf(&a));
    assert(!is_leaf(&b));
    return 0;
}
