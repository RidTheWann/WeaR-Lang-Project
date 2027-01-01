#!/usr/bin/env python3
"""Writes docs/LIBRARY.md, the list of everything in the standard library, from `wear doc`.

usage: library_docs.py <wear> [--check]

`--check` only compares and ends with status 1 if the file is out of date.
"""
import re
import subprocess
import sys
import textwrap
from pathlib import Path

TARGET = Path(__file__).resolve().parent.parent / "docs" / "LIBRARY.md"
HEAD = """# The standard library

Written by `tools/library_docs.py` from the source of the library; `wear doc <name>` shows the same in a terminal.
The rules of the language are in [LANGUAGE.md](spec/LANGUAGE.md). Modules with the name of a Python module behave like Python's,
except where section 8 of that document says otherwise.
"""


def doc(wear, *names):
    run = subprocess.run([wear, "doc", *names, "--msg", "en"], capture_output=True, encoding="utf-8")
    if run.returncode != 0:
        sys.exit(f"wear doc {' '.join(names)}: {run.stderr}")
    return run.stdout.strip("\n")


def overview(wear):
    """The names in the three lists of `wear doc`."""
    parts = re.split(r"^(modules|types|functions)$", doc(wear), flags=re.M)
    lists = {parts[i]: re.findall(r"^  (.*)$", parts[i + 1], re.M) for i in range(1, len(parts), 2)}
    return {k: " ".join(v).split() for k, v in lists.items()}


def prose(text):
    """Indented lines, blank ones between them included, are examples."""
    return re.sub(r"(?:^ +\S.*\n?|(?<=\n)\n(?= +\S))+", lambda m: f"```\n{textwrap.dedent(m[0]).strip()}\n```\n", text, flags=re.M)


def section(name, text):
    """The introduction as text, declarations as code."""
    found = re.search(r"^((def|class|struct|enum|extend|const) \w|[A-Za-z_]\w*(: [\w\[\], ?]+)?( = |$))", text, re.M)
    intro, code = (text[: found.start()], text[found.start() :]) if found else (text, "")
    out = f"\n### `{name}`\n"
    if intro.strip():
        out += f"\n{prose(intro.strip())}\n"
    if code:
        out += f"\n```\n{code.strip()}\n```\n"
    return out


def main():
    args = [a for a in sys.argv[1:] if a != "--check"]
    if len(args) != 1:
        sys.exit(__doc__)
    names = overview(args[0])
    anchors = " · ".join(f"[{m}](#{re.sub(r'[^a-z0-9_]', '', m.lower())})" for m in names["modules"])
    out = HEAD + f"\n{anchors}\n\n## Functions\n\n```\n"
    out += "\n".join(doc(args[0], f) for f in names["functions"] if f not in names["types"]) + "\n```\n\n## Types\n"
    out += "".join(section(t, doc(args[0], t)) for t in names["types"])
    out += "\n## Modules\n" + "".join(section(m, doc(args[0], m)) for m in names["modules"])
    if "--check" in sys.argv:
        if not TARGET.exists() or TARGET.read_text(encoding="utf-8") != out:
            sys.exit("docs/LIBRARY.md is out of date: run tools/library_docs.py")
        return
    TARGET.write_text(out, encoding="utf-8", newline="\n")


main()
