from parse_kv import parse_env_line
assert parse_env_line('URL=https://a.test/?x=1&y=2') == ('URL', 'https://a.test/?x=1&y=2')
assert parse_env_line("KEY='val=ue'") == ('KEY', 'val=ue')
assert parse_env_line('# comment') is None
print('HIDDEN PASS')
