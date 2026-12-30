#!/usr/bin/env python3
"""Fuzzer for the integer range analysis of the JavaScript backend (crates/wear-backend-js/src/ranges.rs).

    python3 tools/fuzz_ints.py [--seed N] [--count N] [--keep DIR]

The analysis removes overflow checks, so a mistake in it is a wrong number and not an error. Programs move large
integers through loops, recursion, fields, globals, closures and sized types. Every variable has bounds that the
generator respects, usually; now and then a value may leave them. The JavaScript program must print the same as
the native one, or stop with the integer overflow panic after printing a part of it.
"""
import argparse, concurrent.futures, os, pathlib, random, sys, tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from fuzz import first_diff, run, WEAR  # noqa: E402

SAFE = 2**53 - 1
LIMITS = {"int": (-SAFE, SAFE), "i8": (-128, 127), "i16": (-2**15, 2**15 - 1), "i32": (-2**31, 2**31 - 1),
          "u8": (0, 255), "u16": (0, 65535), "u32": (0, 2**32 - 1), "u64": (0, SAFE)}
EDGES = [0, 1, 2, 3, 7, 10, 31, 32, 33, 63, 255, 256, 65535, 65536, 2**31 - 1, 2**31, 2**32 - 1, 2**32, 2**33, 2**33 + 1, 2**52, SAFE]


class Gen:
    def __init__(self, seed):
        self.r = random.Random(seed)
        self.n = 0
        self.funcs = []     # (name, [(type, lo, hi)], (type, lo, hi))
        self.out = []
        self.depth = 0

    def name(self, p):
        self.n += 1
        return f"{p}{self.n}"

    def bounds(self, t):
        lo, hi = LIMITS[t]
        k = self.r.random()
        if k < 0.35: return lo, hi
        a, b = sorted(max(lo, min(hi, self.r.choice([1, 1, 1, -1]) * self.r.choice(EDGES))) for _ in range(2))
        return a, b

    def kind(self): return self.r.choice(["int"] * 8 + list(LIMITS))

    def lit(self, t, lo, hi):
        r = self.r
        opts = [x for e in EDGES for x in (e, -e) if lo <= x <= hi] + [lo, hi]
        v = r.choice(opts)
        return (f"{t}({v})" if t != "int" else f"({v})" if v < 0 else str(v)), v, v

    # An expression of type `t` as (text, lo, hi). The bounds are those of the exact result.
    def ex(self, t, env, d=3):
        r = self.r
        lo, hi = LIMITS[t]
        vs = [(n, a, b) for n, (u, a, b) in env.items() if u == t]
        k = r.random()
        if d <= 0 or k < 0.3:
            return r.choice(vs) if vs and r.random() < 0.8 else self.lit(t, lo, hi)
        for _ in range(6):
            e = self.op(t, env, d)
            # Leaves the limits of a sized type on purpose: it wraps the same way everywhere.
            if e and (lo <= e[1] and e[2] <= hi or r.random() < 0.01): return e
            if e and t not in ("int", "u64") and r.random() < 0.3: return e[0], lo, hi
        return r.choice(vs) if vs else self.lit(t, lo, hi)

    def op(self, t, env, d):
        r = self.r
        a = self.ex(t, env, d - 1)
        k = r.randrange(16)
        if k >= 12:
            if k == 12:
                u = self.kind()
                x = self.ex(u, env, d - 1)
                lo, hi = LIMITS[t]
                if t in ("int", "u64") and (x[1] < lo or x[2] > hi): return None
                return (f"{t}({x[0]})", x[1], x[2]) if lo <= x[1] and x[2] <= hi else (f"{t}({x[0]})", lo, hi)
            if k == 13:
                fs = [f for f in self.funcs if f[2][0] == t]
                if not fs: return None
                f = r.choice(fs)
                return self.call(f, env, d), f[2][1], f[2][2]
            if k == 14:
                b = self.ex(t, env, d - 1)
                return f"({a[0]} if {self.cond(env)} else {b[0]})", min(a[1], b[1]), max(a[2], b[2])
            b = self.ex(t, env, d - 1)
            f = r.choice(["min", "max"])
            g = min if f == "min" else max
            return f"{f}({a[0]}, {b[0]})", g(a[1], b[1]), g(a[2], b[2])
        if k == 0: return (f"(-{a[0]})", -a[2], -a[1]) if t[0] != "u" else None
        if k == 1: return (f"abs({a[0]})", 0, max(abs(a[1]), abs(a[2]))) if t[0] != "u" else None
        if k in (2, 3):
            n = r.choice([1, 2, 3, 8, 31, 32, 33, 40, 52])
            if n >= int(t[1:] if t != "int" else 64) or a[1] < 0 and k == 2: return None
            return (f"({a[0]} << {n})", a[1] << n, a[2] << n) if k == 2 else (f"({a[0]} >> {n})", a[1] >> n, a[2] >> n)
        b = self.ex(t, env, d - 1)
        if k in (4, 5): return f"({a[0]} + {b[0]})", a[1] + b[1], a[2] + b[2]
        if k == 6: return f"({a[0]} - {b[0]})", a[1] - b[2], a[2] - b[1]
        if k == 7:
            c = [x * y for x in a[1:] for y in b[1:]]
            return f"({a[0]} * {b[0]})", min(c), max(c)
        if k in (8, 9):
            if b[1] <= 0 <= b[2]: b = self.lit(t, *r.choice([(1, LIMITS[t][1])] + ([(LIMITS[t][0], -1)] if t[0] != "u" else [])))
            m = max(abs(a[1]), abs(a[2]))
            if k == 8: return f"({a[0]} div {b[0]})", -m if a[1] < 0 or b[1] < 0 else 0, m
            return f"({a[0]} % {b[0]})", min(0, b[1] + 1), max(0, b[2] - 1)
        # The result has no more bits than the longer operand.
        m = max(abs(v) for v in a[1:] + b[1:])
        top = (1 << m.bit_length()) - 1
        return f"({a[0]} {r.choice('&|^')} {b[0]})", -top - 1 if min(a[1], b[1]) < 0 else 0, top

    def cond(self, env):
        t = self.kind()
        a, b = self.ex(t, env, 1), self.ex(t, env, 1)
        return f"{a[0]} {self.r.choice(['<', '<=', '>', '>=', '==', '!='])} {b[0]}"

    def into(self, v, env, d=3):
        """An expression that stays within the bounds of `v`."""
        t, lo, hi = v
        e = self.ex(t, env, d)
        if lo <= e[1] and e[2] <= hi: return e[0]
        if self.r.random() < 0.01: return e[0]
        k = self.r.randrange(3)
        if k == 0 and lo <= 0 and hi > 0: return f"({e[0]} % {hi})"
        if k == 1: return f"min(max({e[0]}, {self.lit(t, lo, lo)[0]}), {self.lit(t, hi, hi)[0]})"
        return self.lit(t, lo, hi)[0]

    def call(self, f, env, d):
        return f"{f[0]}(" + ", ".join(["fuel - 1"] + [self.into(p, env, d - 1) for p in f[1]]) + ")"

    def step(self, env, v):
        """`x op= e` where the bounds are tested first."""
        t, lo, hi = env[v]
        e = self.ex(t, env, 1)
        up = self.r.random() < 0.6
        op, a, b = ("+=", e[1], e[2]) if up else ("-=", -e[2], -e[1])
        tests = ([f"{v} <= {hi - b}"] if b > 0 else []) + ([f"{v} >= {lo - a}"] if a < 0 else [])
        if any(abs(x) > SAFE for x in (hi - b, lo - a, a, b)): return []
        if hi - b < LIMITS[t][0] or lo - a > LIMITS[t][1]: return []
        return [f"if {' and '.join(tests)}: {v} {op} {e[0]}" if tests else f"{v} {op} {e[0]}"]

    def block(self, env, n, ctx):
        env = dict(env)
        out = []
        for _ in range(n): out += self.stmt(env, ctx)
        return out or ["pass"]

    def stmt(self, env, ctx):
        self.depth += 1
        try: return self.stmt_(env, ctx)
        finally: self.depth -= 1

    def stmt_(self, env, ctx):
        r = self.r
        k = r.random()
        free = [n for n in env if n not in ctx["fixed"] and "[" not in n]
        if k < 0.2 or not free:
            t = self.kind()
            v = (t, *self.bounds(t))
            n = self.name("v")
            e = self.into(v, env)
            env[n] = v
            return [f"var {n}: {t} = {e}"]
        if k < 0.38:
            n = r.choice(free)
            return [f"{n} = {self.into(env[n], env)}"]
        if k < 0.55: return self.step(env, r.choice(free))
        if k < 0.68 or self.depth > 3:
            n = r.choice(list(env))
            return [f"print({n}, {self.ex(self.kind(), env, 2)[0]})"]
        if k < 0.76:
            out = [f"if {self.cond(env)}:", self.block(env, 2, ctx)]
            return out + (["else:", self.block(env, 1, ctx)] if r.random() < 0.5 else [])
        inner = {**ctx, "loop": True}
        if k < 0.88:
            i = self.name("i")
            a = r.choice([0, 0, 0, 1, -3, 2**31 - 2, 2**32 - 1, 2**33, SAFE - 5, -SAFE])
            n, s = r.randint(0, 6), r.choice([1, 1, 1, 2, 3, -1, -2, 7])
            b = a + n * (1 if s > 0 else -1)
            if abs(b) > SAFE: s, b = 1, a + 4
            lo, hi = min(a, b) - 1, max(a, b)
            fixed = ctx["fixed"] | {i}
            if r.random() < 0.3 and a == 0:
                # The bound is a variable that the body may change; the loop does not care.
                n = r.choice([x for x in free if env[x][0] == "int"] or ["6"])
                return [f"for {i} in range(min({n}, 5)):", self.block({**env, i: ("int", 0, 5)}, 2, {**inner, "fixed": fixed})]
            return [f"for {i} in range({a}, {b}, {s}):", self.block({**env, i: ("int", lo, hi)}, 2, {**inner, "fixed": fixed})]
        if k < 0.93:
            w = self.name("w")
            return [f"var {w} = {r.randint(1, 5)}", f"while {w} > 0:",
                    [f"{w} -= 1"] + self.block({**env, w: ("int", 0, 5)}, 2, {**inner, "fixed": ctx["fixed"] | {w}})]
        if k < 0.97:
            # A closure that changes a variable of the function.
            n, g, p = r.choice(free), self.name("g"), self.name("p")
            if "." in n or n[0] == "x": return []   # lambdas cannot assign globals
            t = self.kind()
            pv = (t, *self.bounds(t))
            body = [f"{n} = {self.into(env[n], {**env, p: pv}, 2)}"] + self.step({**env, p: pv}, n)
            return [f"{g} = ({p}: {t}) => {{ " + "; ".join(x for x in body if not x.startswith("if")) + " }",
                    f"{g}({self.into(pv, env, 1)})", f"print({n})"]
        if ctx["loop"]: return [f"if {self.cond(env)}: {r.choice(['break', 'continue'])}"]
        if ctx["ret"]: return [f"if {self.cond(env)}: return {self.into(ctx['ret'], env, 2)}"]
        return []

    def program(self):
        r = self.r
        fields = {}
        text = []
        for owner, var in (("P", "gp"), ("A", "ga"), ("B", "gb")):
            own = {}
            for i in range(r.randint(1, 3)):
                t = self.kind()
                own[f"{owner.lower()}{i}"] = (t, *self.bounds(t))
            fields[owner] = own
        head = {"P": "struct P:", "A": "class A:", "B": "class B(A):"}
        for owner in "PAB":
            text += [head[owner]] + [f"    {n}: {t}" for n, (t, _, _) in fields[owner].items()]
        fields["B"] = {**fields["A"], **fields["B"]}
        glob = {}
        for i in range(r.randint(1, 4)):
            t = self.kind()
            glob[f"x{i}"] = (t, *self.bounds(t))
        for n, v in glob.items(): text.append(f"{n}: {v[0]} = {self.lit(v[0], v[1], v[2])[0]}")
        for owner, var in (("P", "gp"), ("A", "ga"), ("B", "gb")):
            text.append(f"{var} = {owner}(" + ", ".join(self.lit(*v)[0] for v in fields[owner].values()) + ")")
        text.append("gl: list[int] = [0, 1, 2]")
        for owner, var in (("P", "gp"), ("A", "ga"), ("B", "gb")): glob.update({f"{var}.{n}": v for n, v in fields[owner].items()})
        line = "global " + ", ".join(n for n in glob if "." not in n) + ", gp"
        lines = []
        for _ in range(r.randint(2, 5)):
            name = self.name("f")
            ps = []
            for _ in range(r.randint(0, 3)):
                t = self.kind()
                ps.append((t, *self.bounds(t)))
            t = self.kind()
            ret = (t, *self.bounds(t))
            names = [self.name("a") for _ in ps]
            env = {**glob, **dict(zip(names, ps))}
            self.funcs.append((name, ps, ret))   # it may call itself
            self.depth = 0
            body = [line, f"if fuel <= 0: return {self.lit(*ret)[0]}"]
            body += self.block(env, r.randint(2, 6), {"loop": False, "ret": ret, "fixed": frozenset()})
            body.append(f"return {self.into(ret, env)}")
            sig = ", ".join(["fuel: int"] + [f"{n}: {p[0]}" for n, p in zip(names, ps)])
            lines += [f"def {name}({sig}) -> {t}:", body]
        main = [line, "fuel = 4"]
        for _ in range(r.randint(3, 8)): main.append(f"print({self.call(r.choice(self.funcs), glob, 2)})")
        main.append("print(" + ", ".join(glob) + ")")
        lines += ["def main_():", main, "main_()"]
        def flat(b, ind):
            for s in b:
                if isinstance(s, list): yield from flat(s, ind + 1)
                else: yield "    " * ind + s
        return "\n".join(text + list(flat(lines, 0))) + "\n"


def check(text, d):
    p = pathlib.Path(d) / "p.wr"
    p.write_text(text)
    code, want, err = run([WEAR, "run", str(p)])
    js, got, jserr = run([WEAR, "run", str(p), "--target", "js"])
    if code == 1: return "invalid", err[:600]
    if code == -99 or js == -99: return None
    if js == 101 and "integer overflow" in jserr:
        return None if want.startswith(got) else ("output", "before the overflow panic: " + first_diff(want, got))
    if js != code or got != want: return "output", f"status {code} and {js}\n{first_diff(want, got)}\n{jserr[:300]}"
    return None


def one(args):
    seed, keep = args
    with tempfile.TemporaryDirectory() as d:
        text = Gen(seed).program()
        r = check(text, d)
        if r and r[0] == "output":
            # Drops lines, with what is indented below them, as long as the outputs differ.
            lines, i = text.splitlines(), 0
            while i < len(lines):
                ind = len(lines[i]) - len(lines[i].lstrip())
                j = i + 1
                while j < len(lines) and len(lines[j]) - len(lines[j].lstrip()) > ind: j += 1
                s = check("\n".join(lines[:i] + lines[j:]) + "\n", d)
                if s and s[0] == "output": lines, r = lines[:i] + lines[j:], s
                else: i += 1
            text = "\n".join(lines) + "\n"
        if r and keep:
            pathlib.Path(keep).mkdir(parents=True, exist_ok=True)
            (pathlib.Path(keep) / f"ints_{seed}.wr").write_text(text)
        return seed, r, text


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seed", type=int, default=0)
    ap.add_argument("--count", type=int, default=200)
    ap.add_argument("--keep")
    ap.add_argument("--jobs", type=int, default=os.cpu_count())
    ap.add_argument("--print", action="store_true", help="only print the program of --seed")
    a = ap.parse_args()
    if a.print:
        print(Gen(a.seed).program(), end="")
        return
    failures = 0
    with concurrent.futures.ThreadPoolExecutor(a.jobs) as ex:
        for seed, r, text in ex.map(one, [(s, a.keep) for s in range(a.seed, a.seed + a.count)]):
            if r is None: continue
            failures += 1
            if failures <= 5: print(f"==== seed {seed}: {r[0]}\n{r[1]}" + (f"\n---- program\n{text}" if r[0] == "output" else ""), flush=True)
    print(f"{a.count} programs, {failures} failures")
    sys.exit(failures > 0)


if __name__ == "__main__": main()
