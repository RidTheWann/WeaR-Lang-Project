#!/usr/bin/env python3
"""Runs every ```wear example of the tutorials and compares it with the output block that follows.

    python3 tools/test_docs.py [--target native] [files...]
"""
import argparse, os, pathlib, re, subprocess, sys, tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
BLOCK = re.compile(r"```wear\n(.*?)```\n(?:```(?:hasil|output)\n(.*?)```)?", re.S)

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--target", default="native")
    ap.add_argument("files", nargs="*", default=["docs/BELAJAR.md", "docs/TUTORIAL.md", "README.md"])
    a = ap.parse_args()
    wear = os.environ.get("WEAR", str(ROOT / "target/release/wear"))
    failed = total = 0
    for name in a.files:
        text = (ROOT / name).read_text(encoding="utf-8")
        for m in BLOCK.finditer(text):
            if m[2] is None: continue
            # JavaScript has no deterministic release, so __del__ never runs there.
            if a.target == "js" and "__del__" in m[1]: continue
            line = text[: m.start()].count("\n") + 1
            total += 1
            with tempfile.TemporaryDirectory() as d:
                src = pathlib.Path(d) / "example.wr"
                src.write_text(m[1], encoding="utf-8")
                r = subprocess.run([wear, "run", "--target", a.target, str(src)], capture_output=True, text=True, encoding="utf-8", timeout=60, cwd=d)
            if r.returncode or r.stdout != m[2]:
                failed += 1
                print(f"FAIL {name}:{line} (status {r.returncode})\n--- expected\n{m[2]}--- got\n{r.stdout}{r.stderr}")
    print(f"{total - failed} of {total} examples ok on {a.target}")
    sys.exit(failed > 0)

if __name__ == "__main__":
    main()
