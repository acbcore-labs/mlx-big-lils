"""Reference implementations for preflight only. Never generate hidden labels from them."""

import math
import re
from itertools import groupby


def all_your_base(b, digits, out):
    if min(b, out) < 2 or any(not 0 <= d < b for d in digits):
        raise ValueError
    n = 0
    for d in digits:
        n = n * b + d
    result = []
    while n:
        n, digit = divmod(n, out)
        result.append(digit)
    return result[::-1] or [0]


def binary_search(array, value):
    return array.index(value)


def bob(msg):
    msg = msg.strip()
    if not msg:
        return "Fine. Be that way!"
    if msg.isupper():
        return "Calm down, I know what I'm doing!" if msg.endswith("?") else "Whoa, chill out!"
    return "Sure." if msg.endswith("?") else "Whatever."


def crypto_square(msg):
    text = re.sub("[^a-z0-9]", "", msg.lower())
    if not text:
        return ""
    w = math.ceil(math.sqrt(len(text)))
    padded = text.ljust(w * math.ceil(len(text) / w))
    return " ".join(padded[i::w] for i in range(w))


def diamond(letter):
    n = ord(letter) - 65
    return [
        "".join(chr(65 + abs(x)) if abs(x) + abs(y) == n else " " for x in range(-n, n + 1))
        for y in range(-n, n + 1)
    ]


def isbn_verifier(text):
    digits = text.replace("-", "")
    return (
        bool(re.fullmatch("[0-9]{9}[0-9X]", digits))
        and sum(i * (10 if x == "X" else int(x)) for i, x in enumerate(digits[::-1], 1)) % 11 == 0
    )


def largest_series_product(text, n):
    if not 0 <= n <= len(text) or re.search("[^0-9]", text):
        raise ValueError
    return max(math.prod(map(int, text[i : i + n])) for i in range(len(text) - n + 1))


def luhn(text):
    digits = text.replace(" ", "")[::-1]
    return (
        bool(re.fullmatch("[0-9]{2,}", digits))
        and sum(sum(map(int, str(int(d) * (1 + i % 2)))) for i, d in enumerate(digits)) % 10 == 0
    )


def matching_brackets(text):
    s = re.sub(r"[^(){}\[\]]", "", text)
    while s:
        old = s
        s = s.replace("()", "").replace("[]", "").replace("{}", "")
        if old == s:
            return False
    return True


def phone_number(text):
    number = re.sub(r"[ ().-]", "", text)
    m = re.fullmatch(r"\+?1?([2-9][0-9]{2}[2-9][0-9]{6})", number)
    if not m:
        raise ValueError
    return m[1]


def pig_latin(text):
    def word(s):
        i = 0
        if not s.startswith(("xr", "yt")):
            while i < len(s) and s[i] not in "aeiou" and not (s[i] == "y" and i):
                i += 2 if s.startswith("qu", i) else 1
        return s[i:] + s[:i] + "ay"

    return " ".join(map(word, text.split()))


def rail_fence_cipher(msg, n):
    period = 2 * n - 2
    positions = sorted(range(len(msg)), key=lambda i: min(i % period, period - i % period))
    return "".join(c for _, c in sorted(zip(positions, msg)))


def run_length_encoding(text):
    result = ""
    for c, group in groupby(text):
        n = len(list(group))
        result += (str(n) if n > 1 else "") + c
    return result


def say(n):
    if not 0 <= n < 10**12:
        raise ValueError
    if n < 20:
        return [
            "zero",
            "one",
            "two",
            "three",
            "four",
            "five",
            "six",
            "seven",
            "eight",
            "nine",
            "ten",
            "eleven",
            "twelve",
            "thirteen",
            "fourteen",
            "fifteen",
            "sixteen",
            "seventeen",
            "eighteen",
            "nineteen",
        ][n]
    if n < 100:
        return ["x", "x", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"][
            n // 10
        ] + ("-" + say(n % 10) if n % 10 else "")
    for scale, name in [(10**9, "billion"), (10**6, "million"), (1000, "thousand"), (100, "hundred")]:
        if n >= scale:
            return say(n // scale) + " " + name + (" " + say(n % scale) if n % scale else "")


def sublist(a, b):
    def inside(x, y):
        return any(y[i : i + len(x)] == x for i in range(len(y) + 1))

    if a == b:
        return "equal"
    if inside(a, b):
        return "sublist"
    return "superlist" if inside(b, a) else "unequal"


def word_count(text):
    words = re.findall("[a-z0-9]+(?:'[a-z0-9]+)*", text.lower())
    return {w: words.count(w) for w in words}
