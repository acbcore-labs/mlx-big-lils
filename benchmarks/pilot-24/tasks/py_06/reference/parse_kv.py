def parse_env_line(line: str):
    s = line.strip()
    if not s or s.startswith('#') or '=' not in s:
        return None
    k, v = s.split('=', 1)
    k = k.strip()
    v = v.strip()
    if len(v) >= 2 and v[0] == v[-1] and v[0] in ('"', "'"):
        v = v[1:-1]
    return (k, v)
