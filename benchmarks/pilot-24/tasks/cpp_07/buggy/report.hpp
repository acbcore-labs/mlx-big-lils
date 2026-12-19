#pragma once
#include "stats.hpp"
#include <string>
inline std::string format_mean(const std::vector<double>& xs) {
    return std::to_string(static_cast<int>(mean_checked(xs)));
}
