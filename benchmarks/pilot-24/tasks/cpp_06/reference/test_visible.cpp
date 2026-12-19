#include "trim.hpp"
#include <cassert>
int main() {
    assert(trim_ascii("  hi  ") == "hi");
    assert(trim_ascii("   ") == "");
    assert(trim_ascii("") == "");
    return 0;
}
