#pragma once
#include "stats.hpp"
#include <string>
inline std::string format_mean(const std::vector<double>& xs) {
    auto m = mean_checked(xs);
    if (!m.has_value()) return "N/A";
    return std::to_string(static_cast<int>(*m));
}
