from window import moving_average
assert moving_average([], 2) == []
assert moving_average([10, 20], 2) == [15.0]
try:
    moving_average([1, 2], 0)
    assert False, 'expected ValueError'
except ValueError:
    pass
print('HIDDEN PASS')
