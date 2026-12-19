def apply_discount(cents: int, pct: int) -> int:
    disc = (cents * pct) // 100
    return cents - disc
