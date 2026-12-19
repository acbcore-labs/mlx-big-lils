#include "trim.hpp"
#include <cassert>
int main() {
    assert(trim_ascii("\t\t") == "");
    assert(trim_ascii("a") == "a");
    assert(trim_ascii(" a b ") == "a b");
    return 0;
}
