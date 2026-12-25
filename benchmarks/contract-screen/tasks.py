"""Public repair problems and literal probes, separate from upstream labels."""

from dataclasses import dataclass


@dataclass(frozen=True)
class Task:
    fields: str
    prompt: str
    bug: str
    visible: tuple
    probes: list
    prop: str = ""  # restrict exercises with multiple operations

    def source(self, body):
        return f"def solve({self.fields.replace(' ', ', ')}):\n    {body}\n"

    def files(self):
        args, expected = self.visible
        return {
            "logic.py": self.source(self.bug),
            "test_visible.py": f"from logic import solve\nassert solve(*{args!r}) == {expected!r}\n",
        }


ERROR = {"error": "ValueError"}
TASKS = {
    "all-your-base": Task(
        "inputBase digits outputBase",
        "Convert a most-significant-first list of integer digits to the new base. Return a list "
        "without leading zeroes. Empty input and zero become [0]. Raise ValueError for bases below "
        "2 or digits outside the input base.",
        "return digits[:]",
        ([3, [2, 1], 2], [1, 1, 1]),
        [([3, [], 7], [0]), ([8, [0, 0, 7], 5], [1, 2]), ([4, [4], 6], ERROR), ([7, [3], 1], ERROR)],
    ),
    "binary-search": Task(
        "array value",
        "Return the zero-based index of value in a sorted list of distinct integers. "
        "Raise ValueError if absent.",
        "return 0",
        ([[2, 5, 9, 13], 9], 2),
        [([[-6, 4, 10], -6], 0), ([[8], 9], ERROR), ([[1, 4, 7], 2], ERROR)],
    ),
    "bob": Task(
        "heyBob",
        "Return 'Fine. Be that way!' for whitespace-only input. A question ends in ? ignoring "
        "trailing whitespace. Shouting requires at least one letter and all letters uppercase. "
        'Answer shouted questions with "Calm down, I know what I\'m doing!", other questions with '
        "'Sure.', other shouting with 'Whoa, chill out!' and everything else with 'Whatever.'",
        "return 'Whatever.'",
        (["Hey now?"], "Sure."),
        [
            (["ZZ 99?  "], "Calm down, I know what I'm doing!"),
            (["456?!"], "Whatever."),
            ([" \t   \r "], "Fine. Be that way!"),
            (["HEY!"], "Whoa, chill out!"),
        ],
    ),
    "crypto-square": Task(
        "plaintext",
        "Lowercase and keep ASCII letters and digits only. Write row by row in the smallest "
        "rectangle with width equal to height or one larger, padding with spaces. Read columns "
        "top to bottom and join them with one space, preserving padding. Empty produces ''.",
        "return plaintext.lower()",
        (["a2Cd"], "ac 2d"),
        [(["Ab+CDE"], "ad be c "), (["7!a"], "7 a"), (["!?\t"], "")],
    ),
    "diamond": Task(
        "letter",
        "Given an uppercase ASCII letter, return a list of equal-width strings drawing a hollow "
        "diamond. A at top center, next letter one step out on each side per row up to the given "
        "letter at both edges, then mirror vertically. Preserve space padding.",
        "return [letter]",
        (["B"], [" A ", "B B", " A "]),
        [
            (
                ["F"],
                [
                    "     A     ",
                    "    B B    ",
                    "   C   C   ",
                    "  D     D  ",
                    " E       E ",
                    "F         F",
                    " E       E ",
                    "  D     D  ",
                    "   C   C   ",
                    "    B B    ",
                    "     A     ",
                ],
            ),
            (["A"], ["A"]),
        ],
    ),
    "isbn-verifier": Task(
        "isbn",
        "Return a bool for ISBN-10 validity. Ignore hyphens only. Require exactly ten ASCII digits "
        "except the last may be uppercase X meaning 10. The weighted sum with weights 10 down to 1 "
        "must be divisible by 11.",
        "return len(isbn.replace('-', '')) == 10",
        (["1111111112"], False),
        [
            (["0-00000006-X"], True),
            (["000000006x"], False),
            (["00000X0000"], False),
            (["22-222222-22"], True),
        ],
    ),
    "largest-series-product": Task(
        "digits span",
        "Return the largest integer product of any span consecutive ASCII digits in the string. "
        "Span zero yields 1. Raise ValueError for non-digits, negative span or span exceeding length.",
        "return int(digits[:span])",
        (["3479", 2], 63),
        [(["2980", 0], 1), (["8509", 2], 40), (["77a", 1], ERROR), (["31", -3], ERROR)],
    ),
    "luhn": Task(
        "value",
        "Return a bool. Ignore ordinary spaces only. Require at least two ASCII digits and no other "
        "characters. Double every second digit from the right starting with the penultimate digit, "
        "subtract 9 from doubled values above 9. The sum must be divisible by ten.",
        "return value.replace(' ', '').isdigit()",
        (["57 8"], False),
        [(["8 3"], True), (["1 8"], True), (["0 "], False), (["0\t0"], False)],
    ),
    "matching-brackets": Task(
        "value",
        "Return a bool for balanced, properly nested (), [], and {}. Ignore all other characters.",
        "return value.count('(') == value.count(')')",
        (["{(x})"], False),
        [(["a[(b){!}]"], True), (["z}{"], False), (["[{c}"], False)],
    ),
    "phone-number": Task(
        "phrase",
        "Return ten ASCII digits after removing spaces, periods, hyphens, parentheses and an optional "
        "initial +. Allow an extra leading country digit 1. Both area and exchange (first and fourth "
        "digits) must start with 2-9. Raise ValueError on invalid input including other characters.",
        "return phrase.strip()",
        (["(987) 654-3041"], "9876543041"),
        [
            (["+1 201.301.0404"], "2013010404"),
            (["2121236789"], ERROR),
            (["234A5678901"], ERROR),
            (["1234567890"], ERROR),
        ],
    ),
    "pig-latin": Task(
        "phrase",
        "Translate each lowercase word separated by single spaces. Words beginning with a e i o u "
        "or xr or yt just append ay. Otherwise move the initial consonant cluster to the end and "
        "append ay. Treat qu as a consonant unit and y after initial consonants as a vowel.",
        "return phrase + 'ay'",
        (["branch"], "anchbray"),
        [
            (["squid yard"], "idsquay ardyay"),
            (["xraybeam yttria"], "xraybeamay yttriaay"),
            (["crypt"], "yptcray"),
        ],
    ),
    "rail-fence-cipher": Task(
        "msg rails",
        "Decode a rail fence string. Encoding writes characters diagonally from the top rail down "
        "one rail per character then up, bouncing at each edge, and concatenates the rails from "
        "top to bottom. Preserve all characters. rails >= 2.",
        "return msg",
        (["acebd", 2], "abcde"),
        [(["AEBDFCG", 3], "ABCDEFG"), (["z", 4], "z"), (["a! b", 2], "a !b")],
        "decode",
    ),
    "run-length-encoding": Task(
        "string",
        "Encode runs of identical consecutive characters as decimal count followed by the character. "
        "Omit counts of one. Preserve spaces and case. Input contains no digits.",
        "return string",
        (["eeerr"], "3e2r"),
        [(["Zz  k"], "Zz2 k"), (["x" * 13], "13x"), (["yyxxy"], "2y2xy")],
        "encode",
    ),
    "say": Task(
        "number",
        "Spell the integer in lowercase English for 0 through 999999999999 inclusive. Use billion, "
        "million, thousand and hundred, no commas or 'and', single spaces, hyphens for compound "
        "tens. Raise ValueError outside this range.",
        "return str(number)",
        ([43], "forty-three"),
        [
            ([3000000047], "three billion forty-seven"),
            ([710003], "seven hundred ten thousand three"),
            ([-13], ERROR),
            ([10**12 + 7], ERROR),
        ],
    ),
    "sublist": Task(
        "listOne listTwo",
        "Compare two lists. Return 'equal' if identical, 'sublist' if the first is a contiguous "
        "slice of the second, 'superlist' for the reverse, otherwise 'unequal'. Empty is a slice.",
        "return 'equal' if listOne == listTwo else 'unequal'",
        ([[6, 4], [9, 6, 4, 1]], "sublist"),
        [
            ([[4, 4, 7], [4, 7]], "superlist"),
            ([[], [77]], "sublist"),
            ([[3, 5], [3, 6, 5]], "unequal"),
            ([[8], [8]], "equal"),
        ],
    ),
    "word-count": Task(
        "sentence",
        "Return a dict mapping lowercased words to counts. Words are runs of ASCII letters or digits "
        "including internal apostrophes. Other punctuation, quotes and whitespace delimit words.",
        "return {word: 1 for word in sentence.split()}",
        (["Me, me!"], {"me": 2}),
        [
            (["'Kay' KAY"], {"kay": 2}),
            (["we're:we're 17"], {"we're": 2, "17": 1}),
            (["A_b-c"], {"a": 1, "b": 1, "c": 1}),
        ],
    ),
}
