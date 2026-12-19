#include "report.hpp"
#include <cassert>
int main() {
    assert(format_mean({}) == "N/A");
    assert(mean_checked({4.0, 6.0}).value() == 5.0);
    assert(format_mean({3.0, 9.0}) == "6");
    return 0;
}
