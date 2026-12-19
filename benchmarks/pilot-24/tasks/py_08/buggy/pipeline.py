from validator import validate_record

def filter_valid(records: list[dict]) -> list[dict]:
    return [r for r in records if validate_record(r)]
