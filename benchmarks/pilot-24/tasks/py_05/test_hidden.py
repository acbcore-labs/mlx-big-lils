from intervals import merge_intervals
assert merge_intervals([]) == []
assert merge_intervals([(5, 8), (1, 2), (2, 5)]) == [(1, 8)]
assert merge_intervals([(1, 10), (2, 3)]) == [(1, 10)]
print('HIDDEN PASS')
