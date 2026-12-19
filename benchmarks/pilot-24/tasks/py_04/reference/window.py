def moving_average(values: list[float], k: int) -> list[float]:
    if k <= 0:
        raise ValueError('k must be positive')
    if len(values) < k:
        return []
    window_sum = sum(values[:k])
    out = [window_sum / k]
    for i in range(k, len(values)):
        window_sum += values[i] - values[i - k]
        out.append(window_sum / k)
    return out
