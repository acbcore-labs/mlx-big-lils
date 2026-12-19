#!/usr/bin/env python3
"""
Generates the frozen 24-task offline A/B benchmark (`pilot-24`) for mlx-swarm:
  - 8 Python tasks (py_01..py_08)
  - 8 C++23 tasks  (cpp_01..cpp_08)
  - 8 Rust tasks   (rs_01..rs_08)

Split evenly across:
  - localized (3 per lang): single-function logic bugs
  - boundary  (3 per lang): overflow, empty-input, off-by-one, edge cases
  - caller    (2 per lang): multi-file / cross-function signature or contract updates

6 tasks (2 per lang: *_04 and *_08) are flagged `holdout: true` so prompt tuning
never overfits the entire evaluation set.
"""

import json
import pathlib

ROOT = pathlib.Path(__file__).resolve().parent / "tasks"

TASKS = [
    # =========================== PYTHON (8) ===========================
    {
        "task_id": "py_01",
        "language": "python",
        "category": "localized",
        "holdout": False,
        "target_files": ["math_utils.py"],
        "prompt": "Fix `sum_to_n(n)` in `math_utils.py` so it returns the inclusive sum 1 + 2 + ... + n (and 0 for n <= 0).",
        "visible_oracle": "python3 test_visible.py",
        "hidden_oracle": "python3 test_hidden.py",
        "buggy": {
            "math_utils.py": (
                "def sum_to_n(n: int) -> int:\n"
                "    if n <= 0:\n"
                "        return 0\n"
                "    total = 0\n"
                "    for i in range(1, n):\n"
                "        total += i\n"
                "    return total\n"
            ),
            "test_visible.py": (
                "from math_utils import sum_to_n\n"
                "assert sum_to_n(5) == 15\n"
                "assert sum_to_n(1) == 1\n"
                "print('PASS')\n"
            ),
        },
        "reference": {
            "math_utils.py": (
                "def sum_to_n(n: int) -> int:\n"
                "    if n <= 0:\n"
                "        return 0\n"
                "    total = 0\n"
                "    for i in range(1, n + 1):\n"
                "        total += i\n"
                "    return total\n"
            ),
        },
        "hidden_test": (
            "from math_utils import sum_to_n\n"
            "assert sum_to_n(0) == 0\n"
            "assert sum_to_n(-7) == 0\n"
            "assert sum_to_n(100) == 5050\n"
            "print('HIDDEN PASS')\n"
        ),
    },
    {
        "task_id": "py_02",
        "language": "python",
        "category": "localized",
        "holdout": False,
        "target_files": ["slug.py"],
        "prompt": "Fix `slugify(text)` in `slug.py` so consecutive non-alphanumeric characters collapse into a single hyphen and leading/trailing hyphens are stripped.",
        "visible_oracle": "python3 test_visible.py",
        "hidden_oracle": "python3 test_hidden.py",
        "buggy": {
            "slug.py": (
                "def slugify(text: str) -> str:\n"
                "    out = []\n"
                "    for ch in text.lower():\n"
                "        if ch.isalnum():\n"
                "            out.append(ch)\n"
                "        else:\n"
                "            out.append('-')\n"
                "    return ''.join(out)\n"
            ),
            "test_visible.py": (
                "from slug import slugify\n"
                "assert slugify('Hello, World!') == 'hello-world'\n"
                "print('PASS')\n"
            ),
        },
        "reference": {
            "slug.py": (
                "def slugify(text: str) -> str:\n"
                "    out = []\n"
                "    prev_dash = False\n"
                "    for ch in text.lower():\n"
                "        if ch.isalnum():\n"
                "            out.append(ch)\n"
                "            prev_dash = False\n"
                "        elif not prev_dash:\n"
                "            out.append('-')\n"
                "            prev_dash = True\n"
                "    return ''.join(out).strip('-')\n"
            ),
        },
        "hidden_test": (
            "from slug import slugify\n"
            "assert slugify('---A   B---') == 'a-b'\n"
            "assert slugify('   ') == ''\n"
            "assert slugify('MLX_Swarm v0.3') == 'mlx-swarm-v0-3'\n"
            "print('HIDDEN PASS')\n"
        ),
    },
    {
        "task_id": "py_03",
        "language": "python",
        "category": "localized",
        "holdout": False,
        "target_files": ["cache.py"],
        "prompt": "Fix `LRUCache.get` in `cache.py` so accessing an existing key refreshes its recency (moving it to most-recently-used) before eviction.",
        "visible_oracle": "python3 test_visible.py",
        "hidden_oracle": "python3 test_hidden.py",
        "buggy": {
            "cache.py": (
                "from collections import OrderedDict\n\n"
                "class LRUCache:\n"
                "    def __init__(self, capacity: int):\n"
                "        self.capacity = capacity\n"
                "        self._data: OrderedDict[str, int] = OrderedDict()\n\n"
                "    def get(self, key: str):\n"
                "        return self._data.get(key)\n\n"
                "    def put(self, key: str, value: int) -> None:\n"
                "        if key in self._data:\n"
                "            self._data.move_to_end(key)\n"
                "        self._data[key] = value\n"
                "        if len(self._data) > self.capacity:\n"
                "            self._data.popitem(last=False)\n"
            ),
            "test_visible.py": (
                "from cache import LRUCache\n"
                "c = LRUCache(2)\n"
                "c.put('a', 1)\n"
                "c.put('b', 2)\n"
                "assert c.get('a') == 1\n"
                "c.put('c', 3)\n"
                "assert c.get('a') == 1\n"
                "assert c.get('b') is None\n"
                "print('PASS')\n"
            ),
        },
        "reference": {
            "cache.py": (
                "from collections import OrderedDict\n\n"
                "class LRUCache:\n"
                "    def __init__(self, capacity: int):\n"
                "        self.capacity = capacity\n"
                "        self._data: OrderedDict[str, int] = OrderedDict()\n\n"
                "    def get(self, key: str):\n"
                "        if key not in self._data:\n"
                "            return None\n"
                "        self._data.move_to_end(key)\n"
                "        return self._data[key]\n\n"
                "    def put(self, key: str, value: int) -> None:\n"
                "        if key in self._data:\n"
                "            self._data.move_to_end(key)\n"
                "        self._data[key] = value\n"
                "        if len(self._data) > self.capacity:\n"
                "            self._data.popitem(last=False)\n"
            ),
        },
        "hidden_test": (
            "from cache import LRUCache\n"
            "c = LRUCache(2)\n"
            "c.put('x', 10)\n"
            "c.put('y', 20)\n"
            "assert c.get('x') == 10\n"
            "c.put('z', 30)\n"
            "assert c.get('x') == 10\n"
            "assert c.get('y') is None\n"
            "assert c.get('missing') is None\n"
            "print('HIDDEN PASS')\n"
        ),
    },
    {
        "task_id": "py_04",
        "language": "python",
        "category": "boundary",
        "holdout": True,
        "target_files": ["window.py"],
        "prompt": "Fix `moving_average(values, k)` in `window.py` so it raises ValueError when k <= 0 and returns an empty list when len(values) < k.",
        "visible_oracle": "python3 test_visible.py",
        "hidden_oracle": "python3 test_hidden.py",
        "buggy": {
            "window.py": (
                "def moving_average(values: list[float], k: int) -> list[float]:\n"
                "    window_sum = sum(values[:k])\n"
                "    out = [window_sum / k]\n"
                "    for i in range(k, len(values)):\n"
                "        window_sum += values[i] - values[i - k]\n"
                "        out.append(window_sum / k)\n"
                "    return out\n"
            ),
            "test_visible.py": (
                "from window import moving_average\n"
                "assert moving_average([2, 4, 6], 2) == [3.0, 5.0]\n"
                "assert moving_average([1], 3) == []\n"
                "print('PASS')\n"
            ),
        },
        "reference": {
            "window.py": (
                "def moving_average(values: list[float], k: int) -> list[float]:\n"
                "    if k <= 0:\n"
                "        raise ValueError('k must be positive')\n"
                "    if len(values) < k:\n"
                "        return []\n"
                "    window_sum = sum(values[:k])\n"
                "    out = [window_sum / k]\n"
                "    for i in range(k, len(values)):\n"
                "        window_sum += values[i] - values[i - k]\n"
                "        out.append(window_sum / k)\n"
                "    return out\n"
            ),
        },
        "hidden_test": (
            "from window import moving_average\n"
            "assert moving_average([], 2) == []\n"
            "assert moving_average([10, 20], 2) == [15.0]\n"
            "try:\n"
            "    moving_average([1, 2], 0)\n"
            "    assert False, 'expected ValueError'\n"
            "except ValueError:\n"
            "    pass\n"
            "print('HIDDEN PASS')\n"
        ),
    },
    {
        "task_id": "py_05",
        "language": "python",
        "category": "boundary",
        "holdout": False,
        "target_files": ["intervals.py"],
        "prompt": "Fix `merge_intervals(spans)` in `intervals.py` so it handles empty input, unsorted spans, and touching endpoints (e.g. [1,3] and [3,5] merge into [1,5]).",
        "visible_oracle": "python3 test_visible.py",
        "hidden_oracle": "python3 test_hidden.py",
        "buggy": {
            "intervals.py": (
                "def merge_intervals(spans: list[tuple[int, int]]) -> list[tuple[int, int]]:\n"
                "    merged = [spans[0]]\n"
                "    for start, end in spans[1:]:\n"
                "        last_s, last_e = merged[-1]\n"
                "        if start < last_e:\n"
                "            merged[-1] = (last_s, max(last_e, end))\n"
                "        else:\n"
                "            merged.append((start, end))\n"
                "    return merged\n"
            ),
            "test_visible.py": (
                "from intervals import merge_intervals\n"
                "assert merge_intervals([(3, 5), (1, 3)]) == [(1, 5)]\n"
                "assert merge_intervals([]) == []\n"
                "print('PASS')\n"
            ),
        },
        "reference": {
            "intervals.py": (
                "def merge_intervals(spans: list[tuple[int, int]]) -> list[tuple[int, int]]:\n"
                "    if not spans:\n"
                "        return []\n"
                "    ordered = sorted(spans)\n"
                "    merged = [ordered[0]]\n"
                "    for start, end in ordered[1:]:\n"
                "        last_s, last_e = merged[-1]\n"
                "        if start <= last_e:\n"
                "            merged[-1] = (last_s, max(last_e, end))\n"
                "        else:\n"
                "            merged.append((start, end))\n"
                "    return merged\n"
            ),
        },
        "hidden_test": (
            "from intervals import merge_intervals\n"
            "assert merge_intervals([]) == []\n"
            "assert merge_intervals([(5, 8), (1, 2), (2, 5)]) == [(1, 8)]\n"
            "assert merge_intervals([(1, 10), (2, 3)]) == [(1, 10)]\n"
            "print('HIDDEN PASS')\n"
        ),
    },
    {
        "task_id": "py_06",
        "language": "python",
        "category": "boundary",
        "holdout": False,
        "target_files": ["parse_kv.py"],
        "prompt": "Fix `parse_env_line(line)` in `parse_kv.py` so values containing '=' characters are preserved intact (split only on the first '='), and surrounding matching quotes are stripped.",
        "visible_oracle": "python3 test_visible.py",
        "hidden_oracle": "python3 test_hidden.py",
        "buggy": {
            "parse_kv.py": (
                "def parse_env_line(line: str):\n"
                "    s = line.strip()\n"
                "    if not s or s.startswith('#'):\n"
                "        return None\n"
                "    parts = s.split('=')\n"
                "    if len(parts) != 2:\n"
                "        return None\n"
                "    return (parts[0].strip(), parts[1].strip())\n"
            ),
            "test_visible.py": (
                "from parse_kv import parse_env_line\n"
                "assert parse_env_line('TOKEN=\"abc==123\"') == ('TOKEN', 'abc==123')\n"
                "print('PASS')\n"
            ),
        },
        "reference": {
            "parse_kv.py": (
                "def parse_env_line(line: str):\n"
                "    s = line.strip()\n"
                "    if not s or s.startswith('#') or '=' not in s:\n"
                "        return None\n"
                "    k, v = s.split('=', 1)\n"
                "    k = k.strip()\n"
                "    v = v.strip()\n"
                "    if len(v) >= 2 and v[0] == v[-1] and v[0] in ('\"', \"'\"):\n"
                "        v = v[1:-1]\n"
                "    return (k, v)\n"
            ),
        },
        "hidden_test": (
            "from parse_kv import parse_env_line\n"
            "assert parse_env_line('URL=https://a.test/?x=1&y=2') == ('URL', 'https://a.test/?x=1&y=2')\n"
            "assert parse_env_line(\"KEY='val=ue'\") == ('KEY', 'val=ue')\n"
            "assert parse_env_line('# comment') is None\n"
            "print('HIDDEN PASS')\n"
        ),
    },
    {
        "task_id": "py_07",
        "language": "python",
        "category": "caller",
        "holdout": False,
        "target_files": ["pricing.py", "checkout.py"],
        "prompt": "Update `apply_discount(cents, pct)` in `pricing.py` to accept an optional `max_discount_cents: int | None = None` cap, and update `checkout_total` in `checkout.py` to pass `max_discount_cents=500`.",
        "visible_oracle": "python3 test_visible.py",
        "hidden_oracle": "python3 test_hidden.py",
        "buggy": {
            "pricing.py": (
                "def apply_discount(cents: int, pct: int) -> int:\n"
                "    disc = (cents * pct) // 100\n"
                "    return cents - disc\n"
            ),
            "checkout.py": (
                "from pricing import apply_discount\n\n"
                "def checkout_total(items: list[int], pct: int) -> int:\n"
                "    return apply_discount(sum(items), pct)\n"
            ),
            "test_visible.py": (
                "from checkout import checkout_total\n"
                "assert checkout_total([5000], 20) == 4500\n"
                "assert checkout_total([1000], 20) == 800\n"
                "print('PASS')\n"
            ),
        },
        "reference": {
            "pricing.py": (
                "def apply_discount(cents: int, pct: int, max_discount_cents: int | None = None) -> int:\n"
                "    disc = (cents * pct) // 100\n"
                "    if max_discount_cents is not None:\n"
                "        disc = min(disc, max_discount_cents)\n"
                "    return cents - disc\n"
            ),
            "checkout.py": (
                "from pricing import apply_discount\n\n"
                "def checkout_total(items: list[int], pct: int) -> int:\n"
                "    return apply_discount(sum(items), pct, max_discount_cents=500)\n"
            ),
        },
        "hidden_test": (
            "from pricing import apply_discount\n"
            "from checkout import checkout_total\n"
            "assert apply_discount(2000, 50) == 1000\n"
            "assert apply_discount(2000, 50, max_discount_cents=300) == 1700\n"
            "assert checkout_total([10000], 50) == 9500\n"
            "print('HIDDEN PASS')\n"
        ),
    },
    {
        "task_id": "py_08",
        "language": "python",
        "category": "caller",
        "holdout": True,
        "target_files": ["validator.py", "pipeline.py"],
        "prompt": "Update `validate_record(rec)` in `validator.py` to return `(ok: bool, reason: str)` instead of just `bool`, and update `filter_valid` in `pipeline.py` to unpack it cleanly.",
        "visible_oracle": "python3 test_visible.py",
        "hidden_oracle": "python3 test_hidden.py",
        "buggy": {
            "validator.py": (
                "def validate_record(rec: dict) -> bool:\n"
                "    if 'id' not in rec:\n"
                "        return False\n"
                "    if rec.get('score', 0) < 0:\n"
                "        return False\n"
                "    return True\n"
            ),
            "pipeline.py": (
                "from validator import validate_record\n\n"
                "def filter_valid(records: list[dict]) -> list[dict]:\n"
                "    return [r for r in records if validate_record(r)]\n"
            ),
            "test_visible.py": (
                "from validator import validate_record\n"
                "from pipeline import filter_valid\n"
                "ok, reason = validate_record({'score': 1})\n"
                "assert not ok and isinstance(reason, str) and len(reason) > 0\n"
                "assert len(filter_valid([{'id': 1, 'score': 5}, {'id': 2, 'score': -1}])) == 1\n"
                "print('PASS')\n"
            ),
        },
        "reference": {
            "validator.py": (
                "def validate_record(rec: dict) -> tuple[bool, str]:\n"
                "    if 'id' not in rec:\n"
                "        return (False, 'missing id')\n"
                "    if rec.get('score', 0) < 0:\n"
                "        return (False, 'negative score')\n"
                "    return (True, 'ok')\n"
            ),
            "pipeline.py": (
                "from validator import validate_record\n\n"
                "def filter_valid(records: list[dict]) -> list[dict]:\n"
                "    out = []\n"
                "    for r in records:\n"
                "        ok, _ = validate_record(r)\n"
                "        if ok:\n"
                "            out.append(r)\n"
                "    return out\n"
            ),
        },
        "hidden_test": (
            "from validator import validate_record\n"
            "from pipeline import filter_valid\n"
            "ok1, _ = validate_record({'id': 9, 'score': 0})\n"
            "ok2, r2 = validate_record({'id': 9, 'score': -5})\n"
            "assert ok1 and (not ok2) and len(r2) > 0\n"
            "assert filter_valid([{'id': 1, 'score': 0}, {'score': 1}]) == [{'id': 1, 'score': 0}]\n"
            "print('HIDDEN PASS')\n"
        ),
    },
    # =========================== C++23 (8) ============================
    {
        "task_id": "cpp_01",
        "language": "cpp",
        "category": "localized",
        "holdout": False,
        "target_files": ["tree.hpp"],
        "prompt": "Fix `is_leaf(const Node* n)` in `tree.hpp` so it returns true only when `n` is non-null AND both `left` and `right` children are nullptr.",
        "visible_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_visible.cpp -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_hidden.cpp -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "tree.hpp": (
                "#pragma once\n"
                "struct Node { int val; Node* left; Node* right; };\n"
                "inline bool is_leaf(const Node* n) {\n"
                "    return n != nullptr && (n->left == nullptr || n->right == nullptr);\n"
                "}\n"
            ),
            "test_visible.cpp": (
                "#include \"tree.hpp\"\n#include <cassert>\n"
                "int main() {\n"
                "    Node leaf{1, nullptr, nullptr};\n"
                "    Node parent{2, &leaf, nullptr};\n"
                "    assert(is_leaf(&leaf));\n"
                "    assert(!is_leaf(&parent));\n"
                "    return 0;\n"
                "}\n"
            ),
        },
        "reference": {
            "tree.hpp": (
                "#pragma once\n"
                "struct Node { int val; Node* left; Node* right; };\n"
                "inline bool is_leaf(const Node* n) {\n"
                "    return n != nullptr && n->left == nullptr && n->right == nullptr;\n"
                "}\n"
            ),
        },
        "hidden_test": (
            "#include \"tree.hpp\"\n#include <cassert>\n"
            "int main() {\n"
            "    Node a{1, nullptr, nullptr};\n"
            "    Node b{2, nullptr, &a};\n"
            "    assert(!is_leaf(nullptr));\n"
            "    assert(is_leaf(&a));\n"
            "    assert(!is_leaf(&b));\n"
            "    return 0;\n"
            "}\n"
        ),
    },
    {
        "task_id": "cpp_02",
        "language": "cpp",
        "category": "localized",
        "holdout": False,
        "target_files": ["bsearch.hpp"],
        "prompt": "Fix `binary_search_idx` in `bsearch.hpp` so it finds elements at the last index (`hi` inclusive) and avoids signed integer midpoint overflow.",
        "visible_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_visible.cpp -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_hidden.cpp -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "bsearch.hpp": (
                "#pragma once\n#include <vector>\n"
                "inline int binary_search_idx(const std::vector<int>& v, int target) {\n"
                "    int lo = 0, hi = static_cast<int>(v.size()) - 1;\n"
                "    while (lo < hi) {\n"
                "        int mid = (lo + hi) / 2;\n"
                "        if (v[mid] == target) return mid;\n"
                "        if (v[mid] < target) lo = mid + 1;\n"
                "        else hi = mid - 1;\n"
                "    }\n"
                "    return -1;\n"
                "}\n"
            ),
            "test_visible.cpp": (
                "#include \"bsearch.hpp\"\n#include <cassert>\n"
                "int main() {\n"
                "    std::vector<int> v{1, 3, 5, 7};\n"
                "    assert(binary_search_idx(v, 7) == 3);\n"
                "    assert(binary_search_idx(v, 1) == 0);\n"
                "    return 0;\n"
                "}\n"
            ),
        },
        "reference": {
            "bsearch.hpp": (
                "#pragma once\n#include <vector>\n"
                "inline int binary_search_idx(const std::vector<int>& v, int target) {\n"
                "    int lo = 0, hi = static_cast<int>(v.size()) - 1;\n"
                "    while (lo <= hi) {\n"
                "        int mid = lo + (hi - lo) / 2;\n"
                "        if (v[mid] == target) return mid;\n"
                "        if (v[mid] < target) lo = mid + 1;\n"
                "        else hi = mid - 1;\n"
                "    }\n"
                "    return -1;\n"
                "}\n"
            ),
        },
        "hidden_test": (
            "#include \"bsearch.hpp\"\n#include <cassert>\n"
            "int main() {\n"
            "    assert(binary_search_idx({}, 5) == -1);\n"
            "    assert(binary_search_idx({42}, 42) == 0);\n"
            "    assert(binary_search_idx({42}, 7) == -1);\n"
            "    return 0;\n"
            "}\n"
        ),
    },
    {
        "task_id": "cpp_03",
        "language": "cpp",
        "category": "localized",
        "holdout": False,
        "target_files": ["clamp.hpp"],
        "prompt": "Fix `clamp_val(x, lo, hi)` in `clamp.hpp` so values above `hi` return `hi` and values below `lo` return `lo`.",
        "visible_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_visible.cpp -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_hidden.cpp -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "clamp.hpp": (
                "#pragma once\n"
                "inline int clamp_val(int x, int lo, int hi) {\n"
                "    if (x < lo) return hi;\n"
                "    if (x > hi) return lo;\n"
                "    return x;\n"
                "}\n"
            ),
            "test_visible.cpp": (
                "#include \"clamp.hpp\"\n#include <cassert>\n"
                "int main() {\n"
                "    assert(clamp_val(-5, 0, 10) == 0);\n"
                "    assert(clamp_val(25, 0, 10) == 10);\n"
                "    assert(clamp_val(5, 0, 10) == 5);\n"
                "    return 0;\n"
                "}\n"
            ),
        },
        "reference": {
            "clamp.hpp": (
                "#pragma once\n"
                "inline int clamp_val(int x, int lo, int hi) {\n"
                "    if (x < lo) return lo;\n"
                "    if (x > hi) return hi;\n"
                "    return x;\n"
                "}\n"
            ),
        },
        "hidden_test": (
            "#include \"clamp.hpp\"\n#include <cassert>\n"
            "int main() {\n"
            "    assert(clamp_val(0, 0, 10) == 0);\n"
            "    assert(clamp_val(10, 0, 10) == 10);\n"
            "    assert(clamp_val(-100, -50, -10) == -50);\n"
            "    return 0;\n"
            "}\n"
        ),
    },
    {
        "task_id": "cpp_04",
        "language": "cpp",
        "category": "boundary",
        "holdout": True,
        "target_files": ["ring.hpp"],
        "prompt": "Fix `RingBuf::push` in `ring.hpp` so pushing when full returns false instead of overwriting unread items, and `pop` wraps the head index cleanly.",
        "visible_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_visible.cpp -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_hidden.cpp -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "ring.hpp": (
                "#pragma once\n#include <array>\n#include <optional>\n"
                "template <typename T, std::size_t N>\n"
                "class RingBuf {\n"
                "    std::array<T, N> buf_{};\n"
                "    std::size_t head_ = 0, tail_ = 0, count_ = 0;\n"
                "public:\n"
                "    bool push(T val) {\n"
                "        buf_[tail_] = val;\n"
                "        tail_ = (tail_ + 1) % N;\n"
                "        ++count_;\n"
                "        return true;\n"
                "    }\n"
                "    std::optional<T> pop() {\n"
                "        if (count_ == 0) return std::nullopt;\n"
                "        T v = buf_[head_];\n"
                "        head_ = (head_ + 1) % N;\n"
                "        --count_;\n"
                "        return v;\n"
                "    }\n"
                "    std::size_t size() const { return count_; }\n"
                "};\n"
            ),
            "test_visible.cpp": (
                "#include \"ring.hpp\"\n#include <cassert>\n"
                "int main() {\n"
                "    RingBuf<int, 2> r;\n"
                "    assert(r.push(10));\n"
                "    assert(r.push(20));\n"
                "    assert(!r.push(30));\n"
                "    assert(r.pop() == 10);\n"
                "    return 0;\n"
                "}\n"
            ),
        },
        "reference": {
            "ring.hpp": (
                "#pragma once\n#include <array>\n#include <optional>\n"
                "template <typename T, std::size_t N>\n"
                "class RingBuf {\n"
                "    std::array<T, N> buf_{};\n"
                "    std::size_t head_ = 0, tail_ = 0, count_ = 0;\n"
                "public:\n"
                "    bool push(T val) {\n"
                "        if (count_ == N) return false;\n"
                "        buf_[tail_] = val;\n"
                "        tail_ = (tail_ + 1) % N;\n"
                "        ++count_;\n"
                "        return true;\n"
                "    }\n"
                "    std::optional<T> pop() {\n"
                "        if (count_ == 0) return std::nullopt;\n"
                "        T v = buf_[head_];\n"
                "        head_ = (head_ + 1) % N;\n"
                "        --count_;\n"
                "        return v;\n"
                "    }\n"
                "    std::size_t size() const { return count_; }\n"
                "};\n"
            ),
        },
        "hidden_test": (
            "#include \"ring.hpp\"\n#include <cassert>\n"
            "int main() {\n"
            "    RingBuf<int, 2> r;\n"
            "    assert(!r.pop().has_value());\n"
            "    assert(r.push(1) && r.push(2) && !r.push(3));\n"
            "    assert(r.pop() == 1 && r.push(3) && r.size() == 2);\n"
            "    assert(r.pop() == 2 && r.pop() == 3 && !r.pop().has_value());\n"
            "    return 0;\n"
            "}\n"
        ),
    },
    {
        "task_id": "cpp_05",
        "language": "cpp",
        "category": "boundary",
        "holdout": False,
        "target_files": ["sat_add.hpp"],
        "prompt": "Fix `saturating_add_u32(a, b)` in `sat_add.hpp` so it returns `UINT32_MAX` instead of wrapping around on overflow.",
        "visible_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_visible.cpp -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_hidden.cpp -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "sat_add.hpp": (
                "#pragma once\n#include <cstdint>\n#include <limits>\n"
                "inline uint32_t saturating_add_u32(uint32_t a, uint32_t b) {\n"
                "    return a + b;\n"
                "}\n"
            ),
            "test_visible.cpp": (
                "#include \"sat_add.hpp\"\n#include <cassert>\n"
                "int main() {\n"
                "    assert(saturating_add_u32(UINT32_MAX, 10) == UINT32_MAX);\n"
                "    assert(saturating_add_u32(5, 7) == 12);\n"
                "    return 0;\n"
                "}\n"
            ),
        },
        "reference": {
            "sat_add.hpp": (
                "#pragma once\n#include <cstdint>\n#include <limits>\n"
                "inline uint32_t saturating_add_u32(uint32_t a, uint32_t b) {\n"
                "    constexpr uint32_t MAX_V = std::numeric_limits<uint32_t>::max();\n"
                "    return (b > MAX_V - a) ? MAX_V : (a + b);\n"
                "}\n"
            ),
        },
        "hidden_test": (
            "#include \"sat_add.hpp\"\n#include <cassert>\n"
            "int main() {\n"
            "    assert(saturating_add_u32(UINT32_MAX, UINT32_MAX) == UINT32_MAX);\n"
            "    assert(saturating_add_u32(0, UINT32_MAX) == UINT32_MAX);\n"
            "    assert(saturating_add_u32(0, 0) == 0);\n"
            "    return 0;\n"
            "}\n"
        ),
    },
    {
        "task_id": "cpp_06",
        "language": "cpp",
        "category": "boundary",
        "holdout": False,
        "target_files": ["trim.hpp"],
        "prompt": "Fix `trim_ascii(std::string_view s)` in `trim.hpp` so all-whitespace and empty strings return an empty `string_view` without unsigned underflow.",
        "visible_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_visible.cpp -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_hidden.cpp -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "trim.hpp": (
                "#pragma once\n#include <string_view>\n"
                "inline std::string_view trim_ascii(std::string_view s) {\n"
                "    std::size_t start = 0;\n"
                "    while (start < s.size() && (s[start] == ' ' || s[start] == '\\t')) ++start;\n"
                "    std::size_t end = s.size();\n"
                "    while (end > start && (s[end - 1] == ' ' || s[end - 1] == '\\t')) --end;\n"
                "    return s.substr(start, end);\n"
                "}\n"
            ),
            "test_visible.cpp": (
                "#include \"trim.hpp\"\n#include <cassert>\n"
                "int main() {\n"
                "    assert(trim_ascii(\"  hi  \") == \"hi\");\n"
                "    assert(trim_ascii(\"   \") == \"\");\n"
                "    assert(trim_ascii(\"\") == \"\");\n"
                "    return 0;\n"
                "}\n"
            ),
        },
        "reference": {
            "trim.hpp": (
                "#pragma once\n#include <string_view>\n"
                "inline std::string_view trim_ascii(std::string_view s) {\n"
                "    std::size_t start = 0;\n"
                "    while (start < s.size() && (s[start] == ' ' || s[start] == '\\t')) ++start;\n"
                "    std::size_t end = s.size();\n"
                "    while (end > start && (s[end - 1] == ' ' || s[end - 1] == '\\t')) --end;\n"
                "    return s.substr(start, end - start);\n"
                "}\n"
            ),
        },
        "hidden_test": (
            "#include \"trim.hpp\"\n#include <cassert>\n"
            "int main() {\n"
            "    assert(trim_ascii(\"\\t\\t\") == \"\");\n"
            "    assert(trim_ascii(\"a\") == \"a\");\n"
            "    assert(trim_ascii(\" a b \") == \"a b\");\n"
            "    return 0;\n"
            "}\n"
        ),
    },
    {
        "task_id": "cpp_07",
        "language": "cpp",
        "category": "caller",
        "holdout": False,
        "target_files": ["stats.hpp", "report.hpp"],
        "prompt": "Update `mean_checked(const std::vector<double>& xs)` in `stats.hpp` to return `std::optional<double>` (empty on empty vector), and update `format_mean` in `report.hpp` to return `\"N/A\"` when empty.",
        "visible_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_visible.cpp -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_hidden.cpp -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "stats.hpp": (
                "#pragma once\n#include <vector>\n"
                "inline double mean_checked(const std::vector<double>& xs) {\n"
                "    double s = 0.0;\n"
                "    for (double x : xs) s += x;\n"
                "    return s / static_cast<double>(xs.size());\n"
                "}\n"
            ),
            "report.hpp": (
                "#pragma once\n#include \"stats.hpp\"\n#include <string>\n"
                "inline std::string format_mean(const std::vector<double>& xs) {\n"
                "    return std::to_string(static_cast<int>(mean_checked(xs)));\n"
                "}\n"
            ),
            "test_visible.cpp": (
                "#include \"report.hpp\"\n#include <cassert>\n"
                "int main() {\n"
                "    assert(!mean_checked({}).has_value());\n"
                "    assert(format_mean({}) == \"N/A\");\n"
                "    assert(format_mean({10.0, 20.0}) == \"15\");\n"
                "    return 0;\n"
                "}\n"
            ),
        },
        "reference": {
            "stats.hpp": (
                "#pragma once\n#include <optional>\n#include <vector>\n"
                "inline std::optional<double> mean_checked(const std::vector<double>& xs) {\n"
                "    if (xs.empty()) return std::nullopt;\n"
                "    double s = 0.0;\n"
                "    for (double x : xs) s += x;\n"
                "    return s / static_cast<double>(xs.size());\n"
                "}\n"
            ),
            "report.hpp": (
                "#pragma once\n#include \"stats.hpp\"\n#include <string>\n"
                "inline std::string format_mean(const std::vector<double>& xs) {\n"
                "    auto m = mean_checked(xs);\n"
                "    if (!m.has_value()) return \"N/A\";\n"
                "    return std::to_string(static_cast<int>(*m));\n"
                "}\n"
            ),
        },
        "hidden_test": (
            "#include \"report.hpp\"\n#include <cassert>\n"
            "int main() {\n"
            "    assert(format_mean({}) == \"N/A\");\n"
            "    assert(mean_checked({4.0, 6.0}).value() == 5.0);\n"
            "    assert(format_mean({3.0, 9.0}) == \"6\");\n"
            "    return 0;\n"
            "}\n"
        ),
    },
    {
        "task_id": "cpp_08",
        "language": "cpp",
        "category": "caller",
        "holdout": True,
        "target_files": ["rate.hpp", "limiter.hpp"],
        "prompt": "Update `TokenBucket::try_take(int n)` in `rate.hpp` to accept `int n` (default 1) instead of always taking 1 token, and update `Limiter::allow_batch(int n)` in `limiter.hpp` to call `bucket_.try_take(n)` atomically.",
        "visible_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_visible.cpp -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "g++ -std=c++20 -Wall -Wextra -Werror test_hidden.cpp -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "rate.hpp": (
                "#pragma once\n"
                "class TokenBucket {\n"
                "    int tokens_;\n"
                "public:\n"
                "    explicit TokenBucket(int init) : tokens_(init) {}\n"
                "    bool try_take() {\n"
                "        if (tokens_ < 1) return false;\n"
                "        --tokens_;\n"
                "        return true;\n"
                "    }\n"
                "    int remaining() const { return tokens_; }\n"
                "};\n"
            ),
            "limiter.hpp": (
                "#pragma once\n#include \"rate.hpp\"\n"
                "class Limiter {\n"
                "    TokenBucket bucket_;\n"
                "public:\n"
                "    explicit Limiter(int cap) : bucket_(cap) {}\n"
                "    bool allow_batch(int n) {\n"
                "        for (int i = 0; i < n; ++i) {\n"
                "            if (!bucket_.try_take()) return false;\n"
                "        }\n"
                "        return true;\n"
                "    }\n"
                "    int remaining() const { return bucket_.remaining(); }\n"
                "};\n"
            ),
            "test_visible.cpp": (
                "#include \"limiter.hpp\"\n#include <cassert>\n"
                "int main() {\n"
                "    Limiter lim(3);\n"
                "    assert(!lim.allow_batch(5));\n"
                "    assert(lim.remaining() == 3);\n"
                "    assert(lim.allow_batch(2));\n"
                "    assert(lim.remaining() == 1);\n"
                "    return 0;\n"
                "}\n"
            ),
        },
        "reference": {
            "rate.hpp": (
                "#pragma once\n"
                "class TokenBucket {\n"
                "    int tokens_;\n"
                "public:\n"
                "    explicit TokenBucket(int init) : tokens_(init) {}\n"
                "    bool try_take(int n = 1) {\n"
                "        if (n < 0 || tokens_ < n) return false;\n"
                "        tokens_ -= n;\n"
                "        return true;\n"
                "    }\n"
                "    int remaining() const { return tokens_; }\n"
                "};\n"
            ),
            "limiter.hpp": (
                "#pragma once\n#include \"rate.hpp\"\n"
                "class Limiter {\n"
                "    TokenBucket bucket_;\n"
                "public:\n"
                "    explicit Limiter(int cap) : bucket_(cap) {}\n"
                "    bool allow_batch(int n) {\n"
                "        return bucket_.try_take(n);\n"
                "    }\n"
                "    int remaining() const { return bucket_.remaining(); }\n"
                "};\n"
            ),
        },
        "hidden_test": (
            "#include \"limiter.hpp\"\n#include <cassert>\n"
            "int main() {\n"
            "    Limiter lim(4);\n"
            "    assert(!lim.allow_batch(5));\n"
            "    assert(lim.remaining() == 4);\n"
            "    assert(lim.allow_batch(4));\n"
            "    assert(lim.remaining() == 0);\n"
            "    return 0;\n"
            "}\n"
        ),
    },
    # ============================ RUST (8) ============================
    {
        "task_id": "rs_01",
        "language": "rust",
        "category": "localized",
        "holdout": False,
        "target_files": ["lib.rs"],
        "prompt": "Fix `remaining_capacity(capacity, used)` in `lib.rs` to use `saturating_sub` so it returns 0 instead of panicking when `used > capacity`.",
        "visible_oracle": "rustc --test lib.rs -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "rustc --test test_hidden.rs -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "lib.rs": (
                "pub fn remaining_capacity(capacity: usize, used: usize) -> usize {\n"
                "    capacity - used\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn saturates_at_zero() {\n"
                "        assert_eq!(remaining_capacity(10, 4), 6);\n"
                "        assert_eq!(remaining_capacity(5, 9), 0);\n"
                "    }\n}\n"
            ),
        },
        "reference": {
            "lib.rs": (
                "pub fn remaining_capacity(capacity: usize, used: usize) -> usize {\n"
                "    capacity.saturating_sub(used)\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn saturates_at_zero() {\n"
                "        assert_eq!(remaining_capacity(10, 4), 6);\n"
                "        assert_eq!(remaining_capacity(5, 9), 0);\n"
                "    }\n}\n"
            ),
        },
        "hidden_test": (
            "mod lib;\n"
            "#[test]\nfn hidden_bounds() {\n"
            "    assert_eq!(lib::remaining_capacity(0, 1), 0);\n"
            "    assert_eq!(lib::remaining_capacity(usize::MAX, usize::MAX), 0);\n"
            "}\n"
        ),
    },
    {
        "task_id": "rs_02",
        "language": "rust",
        "category": "localized",
        "holdout": False,
        "target_files": ["lib.rs"],
        "prompt": "Fix `count_vowels(s: &str)` in `lib.rs` so uppercase vowels (`A, E, I, O, U`) are counted as well as lowercase.",
        "visible_oracle": "rustc --test lib.rs -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "rustc --test test_hidden.rs -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "lib.rs": (
                "pub fn count_vowels(s: &str) -> usize {\n"
                "    s.chars().filter(|c| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u')).count()\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn counts_mixed_case() {\n"
                "        assert_eq!(count_vowels(\"Apple\"), 2);\n"
                "    }\n}\n"
            ),
        },
        "reference": {
            "lib.rs": (
                "pub fn count_vowels(s: &str) -> usize {\n"
                "    s.chars().filter(|c| matches!(c.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u')).count()\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn counts_mixed_case() {\n"
                "        assert_eq!(count_vowels(\"Apple\"), 2);\n"
                "    }\n}\n"
            ),
        },
        "hidden_test": (
            "mod lib;\n"
            "#[test]\nfn hidden_vowels() {\n"
            "    assert_eq!(lib::count_vowels(\"AEIOUaeiou\"), 10);\n"
            "    assert_eq!(lib::count_vowels(\"rhythm\"), 0);\n"
            "}\n"
        ),
    },
    {
        "task_id": "rs_03",
        "language": "rust",
        "category": "localized",
        "holdout": False,
        "target_files": ["lib.rs"],
        "prompt": "Fix `dedup_preserve_order(items: &[i32]) -> Vec<i32>` in `lib.rs` so duplicate values anywhere in the slice (not just adjacent ones) are removed while preserving first-seen order.",
        "visible_oracle": "rustc --test lib.rs -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "rustc --test test_hidden.rs -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "lib.rs": (
                "pub fn dedup_preserve_order(items: &[i32]) -> Vec<i32> {\n"
                "    let mut v = items.to_vec();\n"
                "    v.dedup();\n"
                "    v\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn removes_non_adjacent_dups() {\n"
                "        assert_eq!(dedup_preserve_order(&[3, 1, 3, 2, 1]), vec![3, 1, 2]);\n"
                "    }\n}\n"
            ),
        },
        "reference": {
            "lib.rs": (
                "use std::collections::HashSet;\n"
                "pub fn dedup_preserve_order(items: &[i32]) -> Vec<i32> {\n"
                "    let mut seen = HashSet::new();\n"
                "    let mut out = Vec::new();\n"
                "    for &x in items {\n"
                "        if seen.insert(x) {\n"
                "            out.push(x);\n"
                "        }\n"
                "    }\n"
                "    out\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn removes_non_adjacent_dups() {\n"
                "        assert_eq!(dedup_preserve_order(&[3, 1, 3, 2, 1]), vec![3, 1, 2]);\n"
                "    }\n}\n"
            ),
        },
        "hidden_test": (
            "mod lib;\n"
            "#[test]\nfn hidden_dedup() {\n"
            "    assert_eq!(lib::dedup_preserve_order(&[]), Vec::<i32>::new());\n"
            "    assert_eq!(lib::dedup_preserve_order(&[9, 8, 9, 8, 7]), vec![9, 8, 7]);\n"
            "}\n"
        ),
    },
    {
        "task_id": "rs_04",
        "language": "rust",
        "category": "boundary",
        "holdout": True,
        "target_files": ["lib.rs"],
        "prompt": "Fix `truncate_utf8(s: &str, max_bytes: usize) -> &str` in `lib.rs` so it never panics when `max_bytes` lands inside a multi-byte UTF-8 character.",
        "visible_oracle": "rustc --test lib.rs -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "rustc --test test_hidden.rs -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "lib.rs": (
                "pub fn truncate_utf8(s: &str, max_bytes: usize) -> &str {\n"
                "    if s.len() <= max_bytes {\n"
                "        return s;\n"
                "    }\n"
                "    &s[..max_bytes]\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn safe_on_multibyte() {\n"
                "        assert_eq!(truncate_utf8(\"aé\", 2), \"a\");\n"
                "    }\n}\n"
            ),
        },
        "reference": {
            "lib.rs": (
                "pub fn truncate_utf8(s: &str, max_bytes: usize) -> &str {\n"
                "    if s.len() <= max_bytes {\n"
                "        return s;\n"
                "    }\n"
                "    let mut end = max_bytes;\n"
                "    while end > 0 && !s.is_char_boundary(end) {\n"
                "        end -= 1;\n"
                "    }\n"
                "    &s[..end]\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn safe_on_multibyte() {\n"
                "        assert_eq!(truncate_utf8(\"aé\", 2), \"a\");\n"
                "    }\n}\n"
            ),
        },
        "hidden_test": (
            "mod lib;\n"
            "#[test]\nfn hidden_utf8() {\n"
            "    assert_eq!(lib::truncate_utf8(\"🦀rust\", 2), \"\");\n"
            "    assert_eq!(lib::truncate_utf8(\"🦀rust\", 4), \"🦀\");\n"
            "    assert_eq!(lib::truncate_utf8(\"ok\", 10), \"ok\");\n"
            "}\n"
        ),
    },
    {
        "task_id": "rs_05",
        "language": "rust",
        "category": "boundary",
        "holdout": False,
        "target_files": ["lib.rs"],
        "prompt": "Fix `safe_path_join(rel: &str) -> Result<String, &'static str>` in `lib.rs` so it rejects absolute paths, `..` traversal components, and empty paths.",
        "visible_oracle": "rustc --test lib.rs -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "rustc --test test_hidden.rs -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "lib.rs": (
                "pub fn safe_path_join(rel: &str) -> Result<String, &'static str> {\n"
                "    if rel.starts_with('/') {\n"
                "        return Err(\"absolute\");\n"
                "    }\n"
                "    Ok(rel.to_string())\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn rejects_parent_traversal() {\n"
                "        assert!(safe_path_join(\"src/../etc/passwd\").is_err());\n"
                "        assert!(safe_path_join(\"src/main.rs\").is_ok());\n"
                "    }\n}\n"
            ),
        },
        "reference": {
            "lib.rs": (
                "use std::path::{Component, Path};\n"
                "pub fn safe_path_join(rel: &str) -> Result<String, &'static str> {\n"
                "    if rel.trim().is_empty() {\n"
                "        return Err(\"empty\");\n"
                "    }\n"
                "    let p = Path::new(rel);\n"
                "    if p.is_absolute() {\n"
                "        return Err(\"absolute\");\n"
                "    }\n"
                "    for comp in p.components() {\n"
                "        if matches!(comp, Component::ParentDir | Component::RootDir) {\n"
                "            return Err(\"traversal\");\n"
                "        }\n"
                "    }\n"
                "    Ok(rel.to_string())\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn rejects_parent_traversal() {\n"
                "        assert!(safe_path_join(\"src/../etc/passwd\").is_err());\n"
                "        assert!(safe_path_join(\"src/main.rs\").is_ok());\n"
                "    }\n}\n"
            ),
        },
        "hidden_test": (
            "mod lib;\n"
            "#[test]\nfn hidden_paths() {\n"
            "    assert!(lib::safe_path_join(\"\").is_err());\n"
            "    assert!(lib::safe_path_join(\"..\").is_err());\n"
            "    assert!(lib::safe_path_join(\"/etc/hosts\").is_err());\n"
            "    assert!(lib::safe_path_join(\"a/b..c/d.rs\").is_ok());\n"
            "}\n"
        ),
    },
    {
        "task_id": "rs_06",
        "language": "rust",
        "category": "boundary",
        "holdout": False,
        "target_files": ["lib.rs"],
        "prompt": "Fix `median_sorted(xs: &[i32]) -> Option<f64>` in `lib.rs` so empty slices return `None` and even-length slices return the average of the two middle elements.",
        "visible_oracle": "rustc --test lib.rs -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "rustc --test test_hidden.rs -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "lib.rs": (
                "pub fn median_sorted(xs: &[i32]) -> Option<f64> {\n"
                "    Some(xs[xs.len() / 2] as f64)\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn handles_empty_and_even() {\n"
                "        assert_eq!(median_sorted(&[]), None);\n"
                "        assert_eq!(median_sorted(&[1, 3]), Some(2.0));\n"
                "    }\n}\n"
            ),
        },
        "reference": {
            "lib.rs": (
                "pub fn median_sorted(xs: &[i32]) -> Option<f64> {\n"
                "    if xs.is_empty() {\n"
                "        return None;\n"
                "    }\n"
                "    let mid = xs.len() / 2;\n"
                "    if xs.len() % 2 == 1 {\n"
                "        Some(xs[mid] as f64)\n"
                "    } else {\n"
                "        Some((xs[mid - 1] as f64 + xs[mid] as f64) / 2.0)\n"
                "    }\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn handles_empty_and_even() {\n"
                "        assert_eq!(median_sorted(&[]), None);\n"
                "        assert_eq!(median_sorted(&[1, 3]), Some(2.0));\n"
                "    }\n}\n"
            ),
        },
        "hidden_test": (
            "mod lib;\n"
            "#[test]\nfn hidden_median() {\n"
            "    assert_eq!(lib::median_sorted(&[10]), Some(10.0));\n"
            "    assert_eq!(lib::median_sorted(&[1, 2, 3, 4]), Some(2.5));\n"
            "    assert_eq!(lib::median_sorted(&[]), None);\n"
            "}\n"
        ),
    },
    {
        "task_id": "rs_07",
        "language": "rust",
        "category": "caller",
        "holdout": False,
        "target_files": ["audit.rs", "lib.rs"],
        "prompt": "Change `AuditState` in `audit.rs` so `Unavailable` is a distinct variant that fails closed (`can_apply(&self) -> bool` returns true ONLY for `Approved` or `Disabled`), and update `decide_apply` in `lib.rs` to use it.",
        "visible_oracle": "rustc --test lib.rs -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "rustc --test test_hidden.rs -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "audit.rs": (
                "#[derive(Debug, Clone, PartialEq, Eq)]\n"
                "pub enum AuditState {\n"
                "    Disabled,\n"
                "    Approved,\n"
                "    Vetoed,\n"
                "}\n\n"
                "impl AuditState {\n"
                "    pub fn can_apply(&self) -> bool {\n"
                "        !matches!(self, AuditState::Vetoed)\n"
                "    }\n"
                "}\n"
            ),
            "lib.rs": (
                "#[path = "audit.rs"]\npub mod audit;\n"
                "use self::audit::AuditState;\n\n"
                "pub fn decide_apply(state: Option<AuditState>) -> bool {\n"
                "    state.is_none_or(|s| s.can_apply())\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn fails_closed_on_unavailable() {\n"
                "        assert!(!decide_apply(Some(AuditState::Unavailable)));\n"
                "        assert!(decide_apply(Some(AuditState::Approved)));\n"
                "    }\n}\n"
            ),
        },
        "reference": {
            "audit.rs": (
                "#[derive(Debug, Clone, PartialEq, Eq)]\n"
                "pub enum AuditState {\n"
                "    Disabled,\n"
                "    Approved,\n"
                "    Vetoed,\n"
                "    Unavailable,\n"
                "}\n\n"
                "impl AuditState {\n"
                "    pub fn can_apply(&self) -> bool {\n"
                "        matches!(self, AuditState::Approved | AuditState::Disabled)\n"
                "    }\n"
                "}\n"
            ),
            "lib.rs": (
                "#[path = "audit.rs"]\npub mod audit;\n"
                "use self::audit::AuditState;\n\n"
                "pub fn decide_apply(state: Option<AuditState>) -> bool {\n"
                "    state.is_some_and(|s| s.can_apply())\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn fails_closed_on_unavailable() {\n"
                "        assert!(!decide_apply(Some(AuditState::Unavailable)));\n"
                "        assert!(decide_apply(Some(AuditState::Approved)));\n"
                "    }\n}\n"
            ),
        },
        "hidden_test": (
            "mod lib;\n"
            "use lib::audit::AuditState;\n"
            "#[test]\nfn hidden_fail_closed() {\n"
            "    assert!(!lib::decide_apply(None));\n"
            "    assert!(!lib::decide_apply(Some(AuditState::Vetoed)));\n"
            "    assert!(!lib::decide_apply(Some(AuditState::Unavailable)));\n"
            "    assert!(lib::decide_apply(Some(AuditState::Disabled)));\n"
            "    assert!(lib::decide_apply(Some(AuditState::Approved)));\n"
            "}\n"
        ),
    },
    {
        "task_id": "rs_08",
        "language": "rust",
        "category": "caller",
        "holdout": True,
        "target_files": ["judge.rs", "lib.rs"],
        "prompt": "Update `select_valid_winner(chosen: Option<usize>, passing_ids: &[usize])` in `judge.rs` so an out-of-set ID falls back to the first passing ID (instead of returning `None`), and wire `pick_or_fallback` in `lib.rs` to use it.",
        "visible_oracle": "rustc --test lib.rs -o test_vis && ./test_vis && rm -f test_vis",
        "hidden_oracle": "rustc --test test_hidden.rs -o test_hid && ./test_hid && rm -f test_hid",
        "buggy": {
            "judge.rs": (
                "pub fn select_valid_winner(chosen: Option<usize>, passing_ids: &[usize]) -> Option<usize> {\n"
                "    chosen.filter(|id| passing_ids.contains(id))\n"
                "}\n"
            ),
            "lib.rs": (
                "#[path = "judge.rs"]\npub mod judge;\n"
                "pub fn pick_or_fallback(chosen: Option<usize>, passing_ids: &[usize]) -> Option<usize> {\n"
                "    judge::select_valid_winner(chosen, passing_ids)\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn falls_back_when_invalid_id() {\n"
                "        assert_eq!(pick_or_fallback(Some(99), &[0, 1, 2]), Some(0));\n"
                "        assert_eq!(pick_or_fallback(Some(2), &[0, 1, 2]), Some(2));\n"
                "    }\n}\n"
            ),
        },
        "reference": {
            "judge.rs": (
                "pub fn select_valid_winner(chosen: Option<usize>, passing_ids: &[usize]) -> Option<usize> {\n"
                "    if let Some(id) = chosen {\n"
                "        if passing_ids.contains(&id) {\n"
                "            return Some(id);\n"
                "        }\n"
                "    }\n"
                "    passing_ids.first().copied()\n"
                "}\n"
            ),
            "lib.rs": (
                "#[path = "judge.rs"]\npub mod judge;\n"
                "pub fn pick_or_fallback(chosen: Option<usize>, passing_ids: &[usize]) -> Option<usize> {\n"
                "    judge::select_valid_winner(chosen, passing_ids)\n"
                "}\n\n"
                "#[cfg(test)]\nmod tests {\n"
                "    use super::*;\n"
                "    #[test]\n    fn falls_back_when_invalid_id() {\n"
                "        assert_eq!(pick_or_fallback(Some(99), &[0, 1, 2]), Some(0));\n"
                "        assert_eq!(pick_or_fallback(Some(2), &[0, 1, 2]), Some(2));\n"
                "    }\n}\n"
            ),
        },
        "hidden_test": (
            "mod lib;\n"
            "#[test]\nfn hidden_judge() {\n"
            "    assert_eq!(lib::pick_or_fallback(Some(99), &[]), None);\n"
            "    assert_eq!(lib::pick_or_fallback(None, &[3, 4]), Some(3));\n"
            "}\n"
        ),
    },
]


def main() -> None:
    ROOT.mkdir(parents=True, exist_ok=True)
    index = []
    for t in TASKS:
        tdir = ROOT / t["task_id"]
        (tdir / "buggy").mkdir(parents=True, exist_ok=True)
        (tdir / "reference").mkdir(parents=True, exist_ok=True)

        for fname, content in t["buggy"].items():
            (tdir / "buggy" / fname).write_text(content)
            (tdir / "reference" / fname).write_text(content)
        for fname, content in t["reference"].items():
            (tdir / "reference" / fname).write_text(content)

        ext = {"python": "py", "cpp": "cpp", "rust": "rs"}[t["language"]]
        (tdir / f"test_hidden.{ext}").write_text(t["hidden_test"])

        meta = {
            "task_id": t["task_id"],
            "language": t["language"],
            "category": t["category"],
            "holdout": t["holdout"],
            "target_files": t["target_files"],
            "prompt": t["prompt"],
            "visible_oracle": t["visible_oracle"],
            "hidden_oracle": t["hidden_oracle"],
        }
        (tdir / "task.json").write_text(json.dumps(meta, indent=2) + "\n")
        index.append(meta)

    (ROOT.parent / "manifest.json").write_text(json.dumps(index, indent=2) + "\n")
    print(f"Generated {len(index)} frozen pilot tasks under {ROOT}")


if __name__ == "__main__":
    main()
