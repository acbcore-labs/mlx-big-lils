#include "report.hpp"
#include <cassert>
int main() {
    assert(!mean_checked({}).has_value());
    assert(format_mean({}) == "N/A");
    assert(format_mean({10.0, 20.0}) == "15");
    return 0;
}
