def validate_record(rec: dict) -> tuple[bool, str]:
    if 'id' not in rec:
        return (False, 'missing id')
    if rec.get('score', 0) < 0:
        return (False, 'negative score')
    return (True, 'ok')
