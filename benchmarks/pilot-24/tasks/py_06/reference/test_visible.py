from parse_kv import parse_env_line
assert parse_env_line('TOKEN="abc==123"') == ('TOKEN', 'abc==123')
print('PASS')
