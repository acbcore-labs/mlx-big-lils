from validator import validate_record
from pipeline import filter_valid
ok1, _ = validate_record({'id': 9, 'score': 0})
ok2, r2 = validate_record({'id': 9, 'score': -5})
assert ok1 and (not ok2) and len(r2) > 0
assert filter_valid([{'id': 1, 'score': 0}, {'score': 1}]) == [{'id': 1, 'score': 0}]
print('HIDDEN PASS')
