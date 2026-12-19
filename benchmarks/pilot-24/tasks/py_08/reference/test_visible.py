from validator import validate_record
from pipeline import filter_valid
ok, reason = validate_record({'score': 1})
assert not ok and isinstance(reason, str) and len(reason) > 0
assert len(filter_valid([{'id': 1, 'score': 5}, {'id': 2, 'score': -1}])) == 1
print('PASS')
