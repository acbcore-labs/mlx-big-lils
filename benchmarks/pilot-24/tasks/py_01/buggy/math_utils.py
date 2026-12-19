def sum_to_n(n: int) -> int:
    if n <= 0:
        return 0
    total = 0
    for i in range(1, n):
        total += i
    return total
