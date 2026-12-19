from pricing import apply_discount

def checkout_total(items: list[int], pct: int) -> int:
    return apply_discount(sum(items), pct, max_discount_cents=500)
