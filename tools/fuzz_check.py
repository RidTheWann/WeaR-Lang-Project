#!/usr/bin/env python3
"""Robustness of the front end: damaged programs must be rejected with a message, not with a crash.

    python3 tools/fuzz_check.py [--seed N] [--count N] [--keep DIR] [--build]

Takes the programs below tests/ and examples/, deletes, doubles, swaps and replaces tokens, cuts files off and
changes indentation, and runs `wear check` and `wear fmt --check` on the result. Only the statuses 0 and 1 are
allowed, within a few seconds. `wear check` runs on many files at once; if that fails they are tried one by one.
With --build, programs that are still correct are translated, and clang and node check the generated code.
"""
import argparse, concurrent.futures, os, pathlib, random, re, sys, tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from fuzz import run, ROOT, WEAR  # noqa: E402

TOKEN = re.compile(r'"(?:[^"\\\n]|\\.)*"|\'(?:[^\'\\\n]|\\.)*\'|\w+|[ \t]+|\n[ \t]*|\r|[-+*/%&|^<>=!?]{1,2}|.', re.S)
ODD = ["(", ")", "[", "]", "{", "}", ":", ",", ".", "=", "?", "!", "->", "=>", "*", "&", "|", "def", "class", "struct", "enum", "match", "case",
       "lambda", "for", "in", "if", "else", "none", "self", "super", "yield", "async", "await", "global", "var", "const", "import", "extern", "extend", "type",
       "0", "-1", "9" * 30, "1e999", "0x", "\"", "'", "f\"{", "\"\"\"", "#", "\\", "\0", "\t", "é", "😀", "T", "int", "list", "fn", "weak", "raise"]


def damage(r, text, other):
    tokens = TOKEN.findall(text)
    if len(tokens) < 3: return text
    for _ in range(r.choice([1, 1, 1, 2, 4])):
        i, j = r.randrange(len(tokens)), r.randrange(len(tokens))
        k = r.randrange(9)
        if k == 0: tokens[i] = ""
        elif k == 1: tokens[i] *= 2
        elif k == 2: tokens[i], tokens[j] = tokens[j], tokens[i]
        elif k == 3: tokens[i] = r.choice(ODD)
        elif k == 4: tokens[i] = tokens[j]
        elif k == 5: tokens.insert(i, r.choice(ODD))
        elif k == 6: tokens = tokens[:max(i, 3)]
        elif k == 7: tokens[i] = r.choice(other)
        else:
            a, b = sorted((i, min(j, i + 40)))
            del tokens[a:b]
            if len(tokens) < 3: tokens += ["x", " ", "="]
    text = "".join(tokens)
    return text.replace("\n", "\r\n") if r.random() < 0.05 else text


def bad(code): return code not in (0, 1)


def translate(f):
    """Finds programs that `check` accepts and the back ends cannot translate. Nothing is run."""
    if run([WEAR, "check", str(f)])[0] != 0: return
    c, js = f.with_suffix(".c"), f.with_suffix(".mjs")
    for command, out, verify in ((["build", "--target", "c"], c, ["clang", "-std=gnu11", "-w", "-fsyntax-only", str(c)]),
                                 (["build", "--target", "js"], js, ["node", "--check", str(js)])):
        code, _, err = run([WEAR, *command, str(f), "-o", str(out)])
        if bad(code): yield command, code, err
        elif code == 0:
            code, _, err = run(verify)
            if code != 0: yield [*command, "+", verify[0]], code, "internal compiler error: bad code\n" + err[:600]


def batch(args):
    seed, size, sources, build = args
    r = random.Random(seed)
    found = []
    with tempfile.TemporaryDirectory() as d:
        files = []
        for i in range(size):
            path, text = r.choice(sources)
            other = TOKEN.findall(r.choice(sources)[1]) or ["x"]
            f = pathlib.Path(d) / f"p{i}.wr"
            f.write_bytes(damage(r, text, other).encode("utf-8", "surrogatepass"))
            files.append((f, path))
        for command in (["check"], ["check", "--target", "js"], ["fmt", "--check"]):
            if not bad(run([WEAR, *command, *[str(f) for f, _ in files]])[0]): continue
            for f, path in files:
                code, _, err = run([WEAR, *command, str(f)])
                if bad(code): found.append((command, path, code, err[-600:], f.read_bytes()))
        if build:
            for f, path in files:
                found += [(command, path, code, err[-600:], f.read_bytes()) for command, code, err in translate(f)]
    return seed, found


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seed", type=int, default=0)
    ap.add_argument("--count", type=int, default=100, help="number of batches with 40 programs each")
    ap.add_argument("--keep")
    ap.add_argument("--build", action="store_true", help="translate the programs that pass `wear check`")
    ap.add_argument("--jobs", type=int, default=os.cpu_count())
    a = ap.parse_args()
    sources = [(str(p.relative_to(ROOT)), p.read_text(encoding="utf-8", errors="replace"))
               for top in ("tests", "examples", "std") for p in sorted((ROOT / top).rglob("*.wr"))]
    sources = [s for s in sources if len(s[1]) < 60000]
    seen = {}
    with concurrent.futures.ThreadPoolExecutor(a.jobs) as ex:
        for seed, found in ex.map(batch, [(s, 40, sources, a.build) for s in range(a.seed, a.seed + a.count)]):
            for n, (command, path, code, err, data) in enumerate(found):
                kind = (command[0], code, (re.findall(r"internal compiler error: .*|panicked at .*|overflowed its stack", err) or ["?"])[0])
                seen[kind] = seen.get(kind, 0) + 1
                if seen[kind] > 2: continue
                print(f"==== seed {seed}, {path}: wear {' '.join(command)} gives status {code}\n{err}", flush=True)
                if a.keep:
                    pathlib.Path(a.keep).mkdir(parents=True, exist_ok=True)
                    (pathlib.Path(a.keep) / f"check_{seed}_{n}.wr").write_bytes(data)
    print(f"{a.count * 40} programs, {sum(seen.values())} failures")
    for k, n in seen.items(): print(f"  {n:4} {k}")
    sys.exit(bool(seen))


if __name__ == "__main__": main()
