from window import moving_average
assert moving_average([2, 4, 6], 2) == [3.0, 5.0]
assert moving_average([1], 3) == []
print('PASS')
