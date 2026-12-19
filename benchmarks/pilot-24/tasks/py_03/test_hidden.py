from cache import LRUCache
c = LRUCache(2)
c.put('x', 10)
c.put('y', 20)
assert c.get('x') == 10
c.put('z', 30)
assert c.get('x') == 10
assert c.get('y') is None
assert c.get('missing') is None
print('HIDDEN PASS')
