from checkout import checkout_total
assert checkout_total([5000], 20) == 4500
assert checkout_total([1000], 20) == 800
print('PASS')
