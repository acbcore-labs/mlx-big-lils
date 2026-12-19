from slug import slugify
assert slugify('---A   B---') == 'a-b'
assert slugify('   ') == ''
assert slugify('MLX_Swarm v0.3') == 'mlx-swarm-v0-3'
print('HIDDEN PASS')
