def apply_discount(cents: int, pct: int, max_discount_cents: int | None = None) -> int:
    disc = (cents * pct) // 100
    if max_discount_cents is not None:
        disc = min(disc, max_discount_cents)
    return cents - disc
