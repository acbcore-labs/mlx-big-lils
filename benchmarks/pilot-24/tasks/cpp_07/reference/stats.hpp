#pragma once
#include <optional>
#include <vector>
inline std::optional<double> mean_checked(const std::vector<double>& xs) {
    if (xs.empty()) return std::nullopt;
    double s = 0.0;
    for (double x : xs) s += x;
    return s / static_cast<double>(xs.size());
}
