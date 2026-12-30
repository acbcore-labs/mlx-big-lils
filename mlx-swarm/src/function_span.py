"""Read one source buffer on stdin. Never import or execute its contents."""
import ast
import json
import re
import signal
import sys


def python_spans(source):
    tree = ast.parse(source)
    compile(tree, "<target>", "exec")
    for node in ast.walk(tree):
        if not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            continue
        # Leave decorators and sibling comments outside the edit. Nested
        # definitions are part of the enclosing function's implementation.
        signature = ast.unparse(node).splitlines()
        header = next(line for line in signature if line.startswith(("def ", "async def ")))
        yield [node.name, node.lineno - 1, node.end_lineno, header, node in tree.body]


def masked(source, rust):
    """Preserve positions and line breaks while matching native delimiters."""
    chars = list(source)
    i = 0
    while i < len(source):
        start = i
        if source.startswith("//", i):
            i = source.find("\n", i)
            i = len(source) if i < 0 else i
        elif source.startswith("/*", i):
            depth = 1
            i += 2
            while depth:
                if i == len(source):
                    raise ValueError("unclosed comment")
                if rust and source.startswith("/*", i):
                    depth += 1
                    i += 2
                elif source.startswith("*/", i):
                    depth -= 1
                    i += 2
                else:
                    i += 1
        elif rust and source[i] == "r" and (m := re.compile(r'r(#*)"').match(source, i)):
            end = '"' + m[1]
            i = source.index(end, m.end()) + len(end)
        elif not rust and source.startswith('R"', i):
            left = source.index("(", i + 2)
            end = ")" + source[i + 2:left] + '"'
            i = source.index(end, left + 1) + len(end)
        elif source[i] == "'" and rust and re.compile(r"'[a-zA-Z_]\w*(?![\w'])").match(source, i):
            i += 1  # lifetime
            continue
        elif source[i] in "'\"":
            i += 1
            while source[i] != source[start]:
                i += 2 if source[i] == "\\" else 1
            i += 1
        else:
            i += 1
            continue
        for j in range(start, i):
            if chars[j] != "\n":
                chars[j] = " "
    return "".join(chars)


def native_spans(source, rust):
    # Accept ordinary definitions. No macro expansion, overload guessing,
    # prototypes, partial lines or inferred windows when scope is uncertain.
    code = masked(source, rust)
    if not rust and re.search(r"\\\r?\n|^\s*#\s*(?:if|else|elif|endif)", code, re.M):
        raise ValueError("conditional or continued preprocessor lines")
    stack, ends = [], {}
    for i, ch in enumerate(code):
        if ch in "({[":
            stack.append(i)
        elif ch in ")}]":
            start = stack.pop()
            if "({[".index(code[start]) != ")}]".index(ch):
                raise ValueError("unbalanced delimiter")
            ends[start] = i
    if stack:
        raise ValueError("unclosed delimiter")
    pat = (r"^[ \t]*(?:pub(?:\([^)]*\))?\s+)?(?:(?:async|unsafe|const)\s+)*fn\s+(\w+)(?:<[^;{}]*>)?\s*\("
           if rust else r"^[ \t]*[\w:<>,*& \t]+[ \t*&](\w+)\s*\(")
    for m in re.finditer(pat, code, re.M):
        if m[1] in ("if", "while", "switch", "for", "catch", "return"):
            continue
        end_args = ends[m.end() - 1]
        tail = re.compile(r"[^;{}]*\{").match(code, end_args + 1)
        if not tail or (not rust and not re.fullmatch(
                r"\s*(?:(?:const|noexcept|override|final)\s*)*\{", tail[0])):
            continue
        end = ends[tail.end() - 1]
        if code[end + 1:].partition("\n")[0].strip():
            continue
        yield [m[1], code.count("\n", 0, m.start()), code.count("\n", 0, end) + 1,
               source[m.start():tail.end()].strip(), False]


def locate(path, task, source):
    lang = path.rsplit(".", 1)[-1]
    if lang not in ("py", "rs", "c", "cpp", "cc", "cxx", "h", "hh", "hpp"):
        raise ValueError("unsupported language")
    spans = list(python_spans(source) if lang == "py" else native_spans(source, lang == "rs"))
    for word in re.findall(r"\w+", task):
        matches = [s for s in spans if s[0] == word]
        if matches:
            if len(matches) != 1:
                raise ValueError("ambiguous declaration")
            return matches[0]
    if len(spans) == 1:
        return spans[0]
    raise ValueError("name one unambiguous function")


if __name__ == "__main__":
    signal.alarm(3)
    try:
        print(json.dumps(locate(*json.load(sys.stdin)), ensure_ascii=False))
    except (SyntaxError, IndexError, KeyError, ValueError, RecursionError) as e:
        sys.exit(str(e)[:160])
