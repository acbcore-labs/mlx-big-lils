#include "tree.hpp"
#include <cassert>
int main() {
    Node leaf{1, nullptr, nullptr};
    Node parent{2, &leaf, nullptr};
    assert(is_leaf(&leaf));
    assert(!is_leaf(&parent));
    return 0;
}
