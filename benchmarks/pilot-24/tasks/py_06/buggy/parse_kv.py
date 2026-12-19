def parse_env_line(line: str):
    s = line.strip()
    if not s or s.startswith('#'):
        return None
    parts = s.split('=')
    if len(parts) != 2:
        return None
    return (parts[0].strip(), parts[1].strip())
