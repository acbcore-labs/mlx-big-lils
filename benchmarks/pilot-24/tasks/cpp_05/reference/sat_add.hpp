#pragma once
#include <cstdint>
#include <limits>
inline uint32_t saturating_add_u32(uint32_t a, uint32_t b) {
    constexpr uint32_t MAX_V = std::numeric_limits<uint32_t>::max();
    return (b > MAX_V - a) ? MAX_V : (a + b);
}
