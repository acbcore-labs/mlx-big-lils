from validator import validate_record

def filter_valid(records: list[dict]) -> list[dict]:
    out = []
    for r in records:
        ok, _ = validate_record(r)
        if ok:
            out.append(r)
    return out
