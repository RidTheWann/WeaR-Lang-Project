"""Build the lessons from tested Markdown examples and bundle the offline playground.

Opt in by placing a playground link with ?lesson=en-slug or ?lesson=id-slug
and a quoted title directly after a program's output block. Keep IDs stable.
"""
import base64
import json
import re
import sys
from pathlib import Path

from test_docs import BLOCK, ROOT

PLAYGROUND = ROOT / "docs/playground"
URL = "https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson="
LINK = re.compile(r'\s*\[[^\]\n]+\]\(' + re.escape(URL) + r'((?:en|id)-[a-z0-9-]+) "([^"\n]+)"\)')


def collect():
    lessons = {}
    links = set()
    for name in ["docs/TUTORIAL.md", "docs/BELAJAR.md", "README.md"]:
        text = (ROOT / name).read_text(encoding="utf-8")
        links.update(re.findall(re.escape(URL) + r'([^\s)]*)', text))
        for block in BLOCK.finditer(text):
            link = LINK.match(text, block.end())
            if not link:
                continue
            key, title = link.groups()
            if key in lessons:
                raise ValueError(f"{name}: duplicate lesson {key}")
            if block[2] is None:
                raise ValueError(f"{name}: missing output for {key}")
            lessons[key] = dict(id=key, lang=key[:2], title=title, code=block[1], output=block[2])
    missing = links - lessons.keys()
    if missing or not lessons:
        raise ValueError(f"Missing playground lessons: {sorted(missing)}")
    return list(lessons.values())


def standalone(out):
    html = (PLAYGROUND / "index.html").read_text(encoding="utf-8")
    for name in ["examples.js", "lessons.js", "wear_playground.wasm"]:
        # Data URLs keep arbitrary source code out of the HTML parser.
        mime = "application/wasm" if name.endswith(".wasm") else "text/javascript;charset=utf-8"
        data = base64.b64encode((PLAYGROUND / name).read_bytes()).decode("ascii")
        if html.count(f'"{name}"') != 1:
            raise ValueError(f"Expected one reference to {name} in the playground")
        html = html.replace(f'"{name}"', f'"data:{mime};base64,{data}"')
    license_text = (ROOT / "LICENSE").read_text(encoding="utf-8")
    out.write_text(html + f"\n<!--\n{license_text}-->\n", encoding="utf-8")
    print(f"{out}: {out.stat().st_size} bytes")


if __name__ == "__main__":
    lessons = collect()
    out = PLAYGROUND / "lessons.js"
    out.write_text("globalThis.WEAR_LESSONS = " + json.dumps(lessons, ensure_ascii=False) + ";\n", encoding="utf-8")
    print(f"{out.name}: {len(lessons)} lessons")
    if len(sys.argv) > 1:
        standalone(Path(sys.argv[1]))
