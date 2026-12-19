from pricing import apply_discount
from checkout import checkout_total
assert apply_discount(2000, 50) == 1000
assert apply_discount(2000, 50, max_discount_cents=300) == 1700
assert checkout_total([10000], 50) == 9500
print('HIDDEN PASS')
