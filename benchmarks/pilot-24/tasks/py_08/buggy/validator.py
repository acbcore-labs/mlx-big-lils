def validate_record(rec: dict) -> bool:
    if 'id' not in rec:
        return False
    if rec.get('score', 0) < 0:
        return False
    return True
