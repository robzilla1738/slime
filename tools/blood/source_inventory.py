"""Produce a conservative source inventory for the Blood migration guide.

Only the reference compiler and paired execution establish compatibility.
This scanner never rewrites source and makes no semantic equivalence claim.
"""
from collections import Counter
import json
from pathlib import Path
import re

RULES = json.loads(Path(__file__).with_name("rules.json").read_text())
TOKEN = re.compile(r"""//[^\n]*|/\*|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[A-Za-z_]\w*|\S""")
COMMENT = re.compile(r"/\*|\*/")


def tokens(text):
    pos = 0
    line = 1
    while match := TOKEN.search(text, pos):
        line += text.count("\n", pos, match.start())
        word = match.group()
        pos = match.end()
        if word == "/*":
            depth = 1
            while depth:
                mark = COMMENT.search(text, pos)
                if mark is None:
                    raise ValueError(f"unterminated block comment at line {line}")
                depth += 1 if mark.group() == "/*" else -1
                pos = mark.end()
            line += text.count("\n", match.start(), pos)
        elif word in {'"', "'"}:
            raise ValueError(f"unterminated literal at line {line}")
        elif not word.startswith("//"):
            yield word, line
            line += word.count("\n")


def functions(stream):
    """Find named declarations and balance bodies after capability and error sets."""
    for start, (word, line) in enumerate(stream):
        if word != "fn" or start + 1 == len(stream):
            continue
        name = stream[start + 1][0]
        if not name.isidentifier():
            continue
        depth = 0
        first = start - 1 if start and stream[start - 1][0] in ("pub", "priv") else start
        for index in range(start + 2, len(stream)):
            token = stream[index][0]
            if not depth and token in ("fn", ";"):
                break
            if token == "{":
                if depth == 0:
                    effects = stream[index - 1][0] in ("needs", "uses", "fails")
                depth += 1
            elif token == "}" and depth:
                depth -= 1
                if not depth and not effects:
                    yield name, line, tuple(s for s, _ in stream[first:index + 1])
                    break
        else:
            raise ValueError(f"missing function body for {name} at line {line}")


def inspect_source(text, port=""):
    stream = list(tokens(text))
    notes = []
    for token, line in stream:
        if token in RULES:
            target, reason = RULES[token]
            notes.append(dict(line=line, kind=token, target=target, decision=reason))
    items = [dict(name=name, line=line) for name, line, _ in functions(stream)]
    identical = compare_functions(text, port)["unchanged"]
    # Ready for the paired check only. A source inventory cannot approve an ABI.
    ready = bool(items) and identical == len(items) and not notes and [
        word for word, _ in stream
    ] == [word for word, _ in tokens(port)]
    return dict(functions=items, notes=notes, automatic=identical, ready=ready)


def compare_functions(original, port):
    """Count identical declarations conservatively, retaining literals and types."""
    def inventory(text):
        return Counter(body for _, _, body in functions(list(tokens(text))))

    before = inventory(original)
    after = inventory(port)
    return dict(original_functions=sum(before.values()), port_functions=sum(after.values()),
                unchanged=sum((before & after).values()))
