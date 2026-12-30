#!/usr/bin/env python3
"""Writes the tables of letters and digits into std/prelude.wr and the names of characters into
std/html.wr, from the data of this Python.

A table of Unicode is a text of numbers in base 32, low digit first: "0".."O" are last digits,
"]".."|" say that more follow.
"""
import html.entities
import pathlib
import unicodedata

STD = pathlib.Path(__file__).parent.parent / "std"
START = "# ---------------------------------------------------------- tables of Unicode"
END = "# -------------------------------------------------------- end of the tables"
ALL = [c for c in range(0x110000) if not 0xD800 <= c < 0xE000]


def number(n):
    text = ""
    while n >= 32:
        text += chr(93 + n % 32)
        n //= 32
    return text + chr(48 + n)


def ranges(chars):
    """How far it is to the next change between outside and inside."""
    text, inside, last = "", False, 0
    chars = set(chars)
    for c in range(0x110001):
        if (c in chars) != inside:
            text += number(c - last)
            inside, last = not inside, c
    return text


def runs(pairs):
    """First letter, distance to the last one (doubled, plus 1 if only every second belongs), and
    twice the difference to the other case, negative ones as odd numbers."""
    out = []
    for c in sorted(pairs):
        diff = pairs[c] - c
        if out and out[-1][3] == diff and (c - out[-1][1] == out[-1][2] or out[-1][2] == 0 and c - out[-1][1] <= 2):
            out[-1][1:3] = [c, c - out[-1][1]]
        else:
            out.append([c, c, 0, diff])
    text, last = "", 0
    for a, b, step, diff in out:
        text += number(a - last) + number((b - a) * 2 + (step == 2)) + number(diff * 2 if diff > 0 else -diff * 2 - 1)
        last = a
    return text


def texts(table):
    """Letter, number of characters, the characters."""
    text, last = "", 0
    for c in sorted(table):
        text += number(c - last) + number(len(table[c])) + "".join(number(ord(x)) for x in table[c])
        last = c
    return text


def names():
    """`code=name,name`; the code of two characters has a `+`, a name that needs no `;` a `!`."""
    table = {}
    for name, text in html.entities.html5.items():
        if name.endswith(";"):
            table.setdefault(text, []).append(name[:-1] + "!" * (name[:-1] in html.entities.html5))
    return [f'{"+".join(f"{ord(c):x}" for c in text)}={",".join(sorted(found))}' for text, found in sorted(table.items())]


def replace(name, start, end, lines):
    path = STD / name
    before, rest = path.read_text(encoding="utf-8").split(start + "\n")
    path.write_text(before + "\n".join([start, *lines, end]) + "\n" + rest.split(end + "\n")[1], encoding="utf-8")


def main():
    upper = {c: chr(c).upper() for c in ALL if chr(c).upper() != chr(c)}
    lower = {c: chr(c).lower() for c in ALL if chr(c).lower() != chr(c)}
    lower[0x130] = "i"
    alpha = {c for c in ALL if chr(c).isalpha()}
    begin = {c for c in ALL if chr(c).isidentifier()} - {95}
    inner = {c for c in ALL if ("a" + chr(c)).isidentifier()}
    tables = [
        ("letters", "ranges", ranges(alpha), "What isalpha() accepts."),
        ("digits", "ranges", ranges(c for c in ALL if chr(c).isdigit()), "isdigit()"),
        ("numbers", "ranges", ranges(c for c in ALL if chr(c).isnumeric()), "isnumeric()"),
        ("not_first", "ranges", ranges(begin ^ alpha), "Where the first character of a name differs from isalpha()."),
        ("in_names", "ranges", ranges(inner - begin - {95}), "What can stand in a name, but not first."),
        ("small", "ranges", ranges(c for c in ALL if chr(c).islower() and c not in upper), "Lower case without a capital letter."),
        ("capital", "ranges", ranges(c for c in ALL if chr(c).isupper() and c not in lower), "Upper case without a small letter."),
        ("to_upper", "runs", runs({c: ord(s) for c, s in upper.items() if len(s) == 1}), "Letters with another case."),
        ("to_lower", "runs", runs({c: ord(s) for c, s in lower.items()}), ""),
        ("long_upper", "texts", texts({c: s for c, s in upper.items() if len(s) > 1}), "Letters whose capital form has several characters."),
        ("titles", "texts", texts({c: chr(c).title() for c in ALL if chr(c).title() != chr(c).upper()}), "Letters that look different at the start of a word than in upper()."),
    ]
    out = [f"# Unicode {unicodedata.unidata_version}. Written by tools/text_tables.py, which explains the format."]
    for name, kind, text, comment in tables:
        if comment:
            out.append("# " + comment)
        out.append(f"const __cp_{name} = __{'Texts' if kind == 'texts' else 'Numbers'}(")
        out += [f'    "{text[i:i + 140]}"' for i in range(0, len(text), 140)]
        out[-1] += ", {})" if kind == "texts" else ", [])"
    replace("prelude.wr", START, END, out)

    out = [""]
    for pair in names():
        if len(out[-1]) + len(pair) > 140:
            out.append("")
        out[-1] += pair + " "
    out = [f'        "{line}"' for line in out]
    out[-1] += ")"
    replace("html.wr", "    # Written by tools/text_tables.py, which explains the format.", "    # The end of the names.", ["    text = (", *out])


main()
