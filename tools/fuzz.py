#!/usr/bin/env python3
"""Differential fuzzer: random programs whose result is known, because Python runs them too.

    python3 tools/fuzz.py [--seed N] [--count N] [--targets native,js,wasm,debug] [--keep DIR]

Every generated program is valid WeaR and, after a few textual replacements, valid Python with the
same meaning. All targets must print what Python prints. Failing programs are reduced by dropping
statements and saved.

Programs with an odd seed go to WeaR without type annotations, where Python programs have none either:
the types of variables, parameters and results have to be inferred.

The generator only produces code with one defined meaning: divisors are never zero, indices are taken
modulo the length, and integers are kept below 2^31 so that no target overflows.

Generator functions print while they run, so the order in which elements are asked for is compared
too, and so are the `finally` blocks of generators that are left half way. A generator that is only
dropped, not closed, does not run them on JavaScript: such programs carry the line `# drops`.
"""
import argparse, concurrent.futures, os, pathlib, random, re, subprocess, sys, tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
WEAR = os.environ.get("WEAR", str(ROOT / "target/release/wear"))
TIMEOUT = int(os.environ.get("FUZZ_TIMEOUT", "30"))   # seconds for one build and run

PRELUDE = '''
import copy, dataclasses, functools, math, sys
from functools import cache
sys.setrecursionlimit(10000)
_f = str
def _text(v, nested=False):
    if v is True: return "true"
    if v is False: return "false"
    if v is None: return "none"
    if isinstance(v, str): return repr(v) if nested else v
    if isinstance(v, list): return "[" + ", ".join(_text(x, True) for x in v) + "]"
    if isinstance(v, tuple): return "(" + ", ".join(_text(x, True) for x in v) + ("," if len(v) == 1 else "") + ")"
    if isinstance(v, dict): return "{" + ", ".join(_text(k, True) + ": " + _text(x, True) for k, x in v.items()) + "}"
    if dataclasses.is_dataclass(v):
        return type(v).__name__ + "(" + ", ".join(f.name + "=" + _text(getattr(v, f.name), True) for f in dataclasses.fields(v)) + ")"
    return "<Node>" if type(v).__name__ == "Node" else repr(v)
def show(*a): print(*[_text(x) for x in a])
def tostr(v): return _text(v)
def struct(c): return dataclasses.dataclass(c)
def cp(v): return copy.copy(v)
class Error(Exception):
    def __init__(self, message=""): self.message = message
class Custom(Error): pass
def at(xs, i): return xs[i % len(xs)]
def clampi(x): return (x + 1000000) % 2000001 - 1000000
# Iterators over lists have no close() in Python.
def iter(xs): return xs if hasattr(xs, "close") else (x for x in xs)
def traced(f):
    def w(*a):
        print("in", len(a))
        r = f(*a)
        print("out")
        return r
    return w
def twice(n):
    def deco(f):
        @functools.wraps(f)
        def w(*a, **k):
            for i in range(n - 1): f(*a, **k)
            return f(*a, **k)
        return w
    return deco
'''

# The same text for both languages.
CLASSES = '''
@dataclasses.dataclass(order=True)
class Q:
    n: int
    s: str = "q"
    @property
    def size(self) -> int: return clampi(self.n + len(self.s))
    @size.setter
    def size(self, v: int): self.n = v - len(self.s)
    @classmethod
    def make(cls, n: int): return cls(n, "made")
    @staticmethod
    def twice(n: int) -> int: return clampi(n * 2)
    def set(self, v: int) -> int:
        self.size = v
        return self.n
'''

WEAR_PRELUDE = '''
import dataclasses
import functools
from functools import cache
def traced(f):
    def w(*a):
        print("in", len(a))
        r = f(*a)
        print("out")
        return r
    return w
def twice(n):
    def deco(f):
        @functools.wraps(f)
        def w(*a, **k):
            for i in range(n - 1): f(*a, **k)
            return f(*a, **k)
        return w
    return deco
def show1(a): print(a)
def tostr(v) -> str: return str(v)
class Custom(Error): pass
def at(xs, i: int): return xs[i % len(xs)]
def clampi(x: int) -> int: return (x + 1000000) % 2000001 - 1000000
'''

INT, FLOAT, BOOL, STR = "int", "float", "bool", "str"
def L(t): return ("list", t)
def D(k, v): return ("dict", k, v)
def T(*t): return ("tuple",) + t
def O(t): return ("opt", t)
def G(t): return ("gen", t)
ELEMENTS = [INT, STR, FLOAT, L(INT), T(INT, STR), O(INT)]
S = ("struct", "P")      # struct P { a: int, b: str, c: list[int] }
C = ("class", "Node")    # class Node { v: int, items: list[str], next: Node? }

def tname(t):
    if isinstance(t, str): return t
    k = t[0]
    if k == "list": return f"list[{tname(t[1])}]"
    if k == "dict": return f"dict[{tname(t[1])}, {tname(t[2])}]"
    if k == "tuple": return "(" + ", ".join(map(tname, t[1:])) + ")"
    if k == "opt": return tname(t[1]) + "?"
    if k == "gen": return f"iter[{tname(t[1])}]"
    return t[1]

def has_struct(t): return t == S or not isinstance(t, str) and any(has_struct(x) for x in t[1:] if not isinstance(x, str))

class Gen:
    def __init__(self, seed):
        self.r = random.Random(seed)
        self.n = 0
        self.funcs = []           # (name, params, ret, raises)
        self.gens = []            # (name, params, element, raises)
        self.stars = []           # (name, params, element type of *args, keyword or None, ret)
        self.out = []
        self.depth = 0
        self.in_source = 0

    def name(self, p="v"):
        self.n += 1
        return f"{p}{self.n}"

    def type(self, depth=2):
        r = self.r.random()
        if depth == 0 or r < 0.55: return self.r.choice([INT, INT, INT, STR, STR, BOOL, FLOAT])
        if r < 0.72: return L(self.type(depth - 1))
        if r < 0.80: return D(self.r.choice([INT, STR]), self.type(depth - 1))
        if r < 0.87: return T(*[self.type(depth - 1) for _ in range(self.r.randint(2, 3))])
        if r < 0.92: return O(self.r.choice([INT, STR]))
        if r < 0.97: return S
        return C

    # ---- expressions. `env` maps names to types. Everything returned is an expression that is valid
    # in both languages; structs read from variables are wrapped in cp() because Python shares them.
    def vars(self, env, t): return [n for n, x in env.items() if x == t]

    def element(self):
        """An element type. Without a function around it, a generator of `none` has no known type."""
        known = any(g[2] == O(INT) and not g[3] for g in self.gens)
        return self.r.choice(ELEMENTS if known else ELEMENTS[:-1])

    def created(self, t, env, d, raises=False):
        """A new generator with elements of type t."""
        r = self.r
        gs = [g for g in self.gens if g[2] == t and g[3] == raises]
        if gs and (raises or t == O(INT) or r.random() < 0.75):
            g = r.choice(gs)
            return f"{g[0]}(" + ", ".join(self.expr(p, env, min(d - 1, 1)) for p in g[1]) + ")"
        if raises: return None
        w = r.choice([INT, STR])
        src = self.created(w, env, d - 1) if d > 1 and r.random() < 0.4 else self.expr(L(w), env, d - 1)
        if w == t and r.random() < 0.3: return f"iter({src})"
        x = self.name("x")
        # Python looks other variables up when it runs, and loop variables of WeaR are new ones each time.
        inner = {x: w}
        cond = f" if {self.expr(BOOL, inner, 1)}" if r.random() < 0.4 else ""
        return f"({self.expr(t, inner, d - 1)} for {x} in {src}{cond})"

    def pulled(self, t, env, d):
        """An expression of type t that uses a generator, or None."""
        r = self.r
        def source(u):
            vs = self.vars(env, G(u))
            return r.choice(vs) if vs and r.random() < 0.5 else self.created(u, env, d - 1)
        if isinstance(t, tuple) and t[0] == "list" and t[1] in ELEMENTS[:-1]:
            u = t[1]
            if u == T(INT, STR) and r.random() < 0.5:
                return r.choice([f"list(enumerate({source(STR)}))", f"list(zip({source(INT)}, {source(STR)}))"])
            return r.choice([f"list({source(u)})", f"[x for x in {source(u)}]"] + ([f"sorted({source(u)})"] if u in (INT, STR) else []))
        if t in (O(INT), O(STR)): return f"next({source(t[1])}, none)"
        if t in ELEMENTS and t != O(INT) and r.random() < 0.6: return f"next({source(t)}, {self.literal(t)})"
        if t == INT:
            return r.choice([f"sum({source(INT)}) % 1000", f"clampi(sum(len(x) for x in {source(STR)}))"])
        if t == STR: return f"{self.literal(STR)}.join({source(STR)})"
        if t == BOOL:
            x = self.name("x")
            test = self.expr(BOOL, {**env, x: INT}, 1)
            return r.choice([f"({self.expr(INT, env, 1)} in {source(INT)})", f"{r.choice(['any', 'all'])}({test} for {x} in {source(INT)})"])
        return None

    def expr(self, t, env, d=3):
        r = self.r
        if isinstance(t, tuple) and t[0] == "gen": return self.created(t[1], env, d)
        vs = self.vars(env, t)
        if d > 1 and self.gens and r.random() < 0.08:
            e = self.pulled(t, env, d)
            if e: return e
        if vs and r.random() < (0.45 if d > 0 else 0.8):
            v = r.choice(vs)
            return f"cp({v})" if t == S else v
        if d <= 0: return self.literal(t)
        fs = [f for f in self.funcs if f[2] == t and not f[3]]
        if fs and r.random() < 0.25:
            f = r.choice(fs)
            return f"{f[0]}(" + ", ".join(self.expr(p, env, d - 1) for p in f[1]) + ")"
        if r.random() < 0.08:
            return f"({self.expr(t, env, d - 1)} if {self.expr(BOOL, env, d - 1)} else {self.expr(t, env, d - 1)})"
        ls = [n for n, x in env.items() if x == L(t)]
        if ls and r.random() < 0.15 and t != S:
            n = r.choice(ls)
            return f"({n}[{self.expr(INT, env, d - 1)} % len({n})] if len({n}) > 0 else {self.expr(t, env, d - 1)})"
        e = lambda x: self.expr(x, env, d - 1)
        if r.random() < 0.12:
            x = self.python_expr(t, env, d)
            if x: return x
        if t == INT:
            k = r.randrange(13)
            if k < 4: return f"clampi({e(INT)} {r.choice(['+', '-'])} {e(INT)})"
            if k == 4: return f"clampi(clampi({e(INT)}) % 1000 * {r.randint(-9, 9)})"
            if k == 5: return f"({e(INT)} {r.choice(['div', '%'])} {r.choice([-7, -3, -2, 2, 3, 5, 10])})".replace("div", "DIV")
            if k == 6: return f"len({e(r.choice([STR, L(INT), L(STR), D(STR, INT)]))})"
            if k == 7: return f"({e(INT)} {r.choice(['&', '|', '^'])} {e(INT)})"
            if k == 8: return f"abs({e(INT)})"
            if k == 9: return f"{r.choice(['min', 'max'])}({e(INT)}, {e(INT)})"
            if k == 10: return f"({e(INT)} {r.choice(['>>', '<<'])} {r.randint(0, 5)}) % 65536"
            if k == 11: return f"sum({e(L(INT))}) % 1000"
            return f"{e(STR)}.find({e(STR)})"
        if t == FLOAT:
            k = r.randrange(5)
            if k < 2: return f"({e(FLOAT)} {r.choice(['+', '-', '*'])} {e(FLOAT)})"
            if k == 2: return f"({e(INT)} / {r.choice([2, 3, 4, 7, 10])})"
            if k == 3: return f"float({e(INT)})"
            return f"abs({e(FLOAT)})"
        if t == BOOL:
            k = r.randrange(9)
            if k < 2: return f"({e(INT)} {r.choice(['<', '<=', '>', '>=', '==', '!='])} {e(INT)})"
            if k == 2: return f"({e(STR)} {r.choice(['<', '==', '!=', '>='])} {e(STR)})"
            if k == 3: return f"({e(BOOL)} {r.choice(['and', 'or'])} {e(BOOL)})"
            if k == 4: return f"(not {e(BOOL)})"
            if k == 5: return f"({e(INT)} in {e(L(INT))})"
            if k == 6: return f"({e(STR)} in {e(D(STR, INT))})"
            if k == 7:
                u = r.choice([L(INT), L(STR), T(INT, STR), S, D(STR, INT)])
                return f"({e(u)} {r.choice(['==', '!='])} {e(u)})"
            return f"({e(INT)} < {e(INT)} <= {e(INT)})"
        if t == STR:
            k = r.randrange(11)
            if k < 3: return f"({e(STR)} + {e(STR)})"
            if k == 3: return f"tostr({e(r.choice([INT, BOOL, FLOAT, L(STR), T(INT, STR), D(INT, STR), S, O(INT)]))})"
            if k == 4: return f"{e(STR)}[{r.randint(-6, 6)}:{r.randint(-6, 9)}]"
            if k == 5: return f"{e(STR)}.{r.choice(['upper', 'lower', 'strip'])}()"
            if k == 6: return f"{e(STR)}.replace({self.literal(STR, True)}, {e(STR)})"
            if k == 7: return f"({e(STR)} * {r.randint(0, 3)})"
            if k == 8: return f"{self.literal(STR)}.join({e(L(STR))})"
            if k == 9: return "f\"<{%s}|{%s:5d}>\"" % (self.simple(INT, env), self.simple(INT, env))
            return f"{e(STR)}[::{r.choice([-1, 2, -2, 3])}]"
        k = t[0]
        if k == "list":
            u = t[1]
            q = r.randrange(8)
            if q == 0 and u != S: return f"({e(t)} + {e(t)})"
            if q == 1 and u != S: return f"{e(t)}[{r.randint(-4, 4)}:{r.randint(-4, 6)}]"
            if q == 2 and u in (INT, STR): return f"sorted({e(t)})"
            if q == 3:
                x = self.name("x")
                w = r.choice([INT, STR])
                src = self.source(L(w), env, d - 1)
                inner = {**env, x: w}
                cond = f" if {self.expr(BOOL, inner, 1)}" if r.random() < 0.4 else ""
                return f"[{self.expr(u, inner, d - 1)} for {x} in {src}{cond}]"
            if q == 4:
                x = self.name("x")
                return f"[{self.expr(u, {**env, x: INT}, d - 1)} for {x} in range({r.randint(0, 5)})]"
            if q == 5 and u != S: return f"({e(t)} * {r.randint(0, 2)})"
            if q == 6 and u != S: return f"{e(t)}[::{r.choice([-1, 2, -2])}]"
            return "[" + ", ".join(e(u) for _ in range(r.randint(1, 4))) + "]"
        if k == "dict":
            return "{" + ", ".join(f"{e(t[1])}: {e(t[2])}" for _ in range(r.randint(1, 3))) + "}"
        if k == "tuple": return "(" + ", ".join(e(u) for u in t[1:]) + ")"
        if k == "struct": return f"P({e(INT)}, {e(STR)}, {e(L(INT))})"
        if k == "class": return f"Node({e(INT)}, {e(L(STR))}, none)"
        return self.literal(t)

    def source(self, t, env, d):
        """What a comprehension iterates over; Python allows no `:=` there."""
        self.in_source += 1
        try: return self.expr(t, env, d)
        finally: self.in_source -= 1

    def python_expr(self, t, env, d):
        """Stars, `**`, `%` and `.format`: syntax that is translated when the program is compiled."""
        r = self.r
        e = lambda x: self.expr(x, env, d - 1)
        stars = [f for f in self.stars if f[4] == t]
        if stars and r.random() < 0.6:
            name, params, u, key, _ = r.choice(stars)
            args = [e(p) for p in params] + [f"*{e(L(u))}" if r.random() < 0.4 else e(u) for _ in range(r.randint(0, 3))]
            if key and r.random() < 0.5: args.append(f"{key}={e(INT)}")
            return f"{name}({', '.join(args)})"
        if t == INT:
            k = r.randrange(5)
            if k == 3: return f"{r.choice(['Q.make', 'Q'])}({e(INT)}){r.choice(['.size', f'.set({e(INT)})', '.n'])}"
            if k == 4: return f"Q.twice({e(INT)})"
            if k == 0: return f"{r.choice(['max', 'min'])}(*[{e(INT)}, {e(INT)}], {e(INT)})"
            if k == 1: return f"int(\"%x\" % abs({e(INT)}), 16)"
            return f"len([*{e(L(INT))}, *{e(L(INT))}])"
        if t == BOOL: return f"(Q({e(INT)}, {e(STR)}) {r.choice(['==', '!=', '<', '>='])} Q({e(INT)}))"
        if t == STR and r.random() < 0.2: return f"tostr(Q({e(INT)}, {e(STR)}))"
        if t == STR:
            fields = [r.choice([("d", INT), ("5d", INT), ("-6d", INT), ("05d", INT), ("+d", INT), ("x", INT), ("X", INT), ("o", INT), ("s", INT),
                                ("s", STR), ("8s", STR), ("-8s", STR), (".3s", STR), (".2f", FLOAT), ("9.3f", FLOAT), ("e", FLOAT), ("g", FLOAT), ("s", FLOAT)])
                      for _ in range(r.randint(1, 3))]
            if r.random() < 0.5:
                text = r.choice(["", "%%", "a"]) + "|".join("%" + s for s, _ in fields)
                args = ", ".join(e(u) if s not in "xXo" else f"abs({e(u)})" for s, u in fields)
                return f'("{text}" % ({args}{"," if len(fields) == 1 else ""}))'
            spec = {INT: ["", ":d", ":5", ":<6", ":^7d", ":05d", ":,", ":#x", ":b"], STR: ["", ":>5", ":*^9", ":.2", ":s"], FLOAT: ["", ":.2f", ":8.1f", ":g", ":%"]}
            types = [u for _, u in fields]
            form = r.randrange(3)
            if form == 0: names = ["" for _ in types]
            elif form == 1: names = [str(i) for i in range(len(types))]
            else: names = [f"k{i}" for i in range(len(types))]
            holes = ["{" + n + r.choice(spec[u]) + "}" for n, u in zip(names, types)]
            if form: r.shuffle(holes); holes += [r.choice(holes)]
            args = ", ".join((f"{n}={e(u)}" if form == 2 else e(u)) for n, u in zip(names, types))
            return f'"{r.choice(["", "{{", "é"])}{"-".join(holes)}".format({args})'
        if isinstance(t, str) or has_struct(t): return None
        if t[0] == "list":
            u = t[1]
            k = r.randrange(4)
            if k == 0 and u == INT: return f"sorted({{*{e(t)}, {e(INT)}}})"
            if k == 1 and u == INT:
                rows = ", ".join(self.source(t, env, d - 1) for _ in range(r.randint(1, 3)))
                return f"[sum(c) % 1000 for c in zip(*[{rows}])]"
            if k == 2 and not self.in_source:
                x, y = self.name("x"), self.name("w")
                return f"[{self.expr(u, {**env, x: INT, y: INT}, d - 1)} for {x} in {self.source(L(INT), env, d - 1)} if ({y} := {x} % 7) > {r.randint(0, 5)}]"
            return "[" + ", ".join(f"*{e(t)}" if r.random() < 0.6 else e(u) for _ in range(r.randint(1, 3))) + f", {e(u)}]"
        if t[0] == "dict":
            return "{" + f"**{e(t)}, " + (f"{e(t[1])}: {e(t[2])}, " if r.random() < 0.6 else "") + f"**{e(t)}" + "}"
        if t[0] == "tuple" and len(t) == 3: return f"({e(t[1])}, *({e(t[2])},))"
        return None

    def simple(self, t, env):
        vs = self.vars(env, t)
        return self.r.choice(vs) if vs else self.literal(t)

    def literal(self, t, nonempty=False):
        r = self.r
        if t == INT: return str(r.choice([0, 1, 2, 3, 7, 10, 42, 99, 1000, 65535]))
        if t == FLOAT: return r.choice(["0.0", "0.5", "1.25", "3.0", "0.1", "100.75", "1e-07", "12345.678"])
        if t == BOOL: return r.choice(["true", "false"])
        if t == STR:
            s = r.choice(["a", "b", "ab", "Hello", " x ", "w–", "日本", "zz9", "😀!", "it's", "\\n", "q"] + ([] if nonempty else [""]))
            return '"' + s + '"'
        k = t[0]
        if k == "opt": return "none" if r.random() < 0.3 else self.literal(t[1])
        if k == "list": return "[" + ", ".join(self.literal(t[1]) for _ in range(r.randint(1, 3))) + "]"
        if k == "dict": return "{" + ", ".join(f"{self.literal(t[1])}: {self.literal(t[2])}" for _ in range(r.randint(1, 3))) + "}"
        if k == "tuple": return "(" + ", ".join(self.literal(u) for u in t[1:]) + ")"
        if k == "struct": return f"P({self.literal(INT)}, {self.literal(STR)}, {self.literal(L(INT))})"
        return f"Node({self.literal(INT)}, {self.literal(L(STR))}, none)"

    # ---- statements: lists of lines; nested blocks are lists.
    def show(self, e): return f"SHOW({e})"

    def block(self, env, n, ctx):
        env = dict(env)
        out = []
        for _ in range(n): out += self.stmt(env, ctx)
        return out or ["pass"]

    def stmt(self, env, ctx):
        r = self.r
        self.depth += 1
        try:
            deep = self.depth > 4
            if ctx.get("yield") and r.random() < 0.3:
                t = ctx["yield"]
                if r.random() < 0.25: return [f"yield from {self.expr(r.choice([L(t), G(t)]), env, 2)}"]
                return [f"yield {self.expr(t, env, 2)}"]
            if self.gens and r.random() < 0.12: return self.generators(env, ctx, deep)
            k = r.random()
            if k < 0.24 or not env:
                t = self.type()
                n = self.name()
                e = self.expr(t, env)
                env[n] = t
                return [f"var {n}: {tname(t)} = {e}"]
            if k < 0.36:
                n = r.choice(list(env)); t = env[n]
                if t[0] == "gen": return [self.show(f"next({n}, {self.literal(t[1])})")]
                return [self.show(n)] if t != C else [self.show(f"{n}.v, {n}.items")]
            if k < 0.46:
                n = r.choice(list(env))
                if n in ctx["fixed"]: return []
                if env[n][0] == "gen":
                    if self.drops: return [f"{n} = {self.expr(env[n], env)}"]
                    return [f"{n}.close()", f"{n} = {self.expr(env[n], env)}"]
                return [f"{n} = {self.expr(env[n], env)}"]
            if k < 0.60: return self.mutate(env, ctx)
            if k < 0.63 and not deep: return self.idiom(env)
            if r.random() < 0.10:
                s = self.python_stmt(env, ctx, deep)
                if s: return s
            if deep: return [self.show(self.expr(r.choice([INT, STR]), env))]
            if k < 0.70:
                out = [f"if {self.expr(BOOL, env)}:", self.block(env, r.randint(1, 3), ctx)]
                if r.random() < 0.3: out += [f"elif {self.expr(BOOL, env)}:", self.block(env, r.randint(1, 2), ctx)]
                if r.random() < 0.6: out += ["else:", self.block(env, r.randint(1, 3), ctx)]
                return out
            if k < 0.82:
                out = self.loop(env, ctx)
                # The loop variable may be unset there.
                if r.random() < 0.25: out += ["else:", self.block(env, r.randint(1, 2), ctx)]
                return out
            if k < 0.88:
                # try/except/finally with errors raised by helper functions or directly
                body = self.block(env, r.randint(1, 2), ctx)
                rf = [f for f in self.funcs if f[3]]
                if rf:
                    f = r.choice(rf)
                    call = f"{f[0]}(" + ", ".join(self.expr(p, env, 1) for p in f[1]) + ")"
                    body.append(self.show(call) if f[2] != C else f"{f[0]}_n = {call}")
                    if f[2] == C: body.pop()
                if r.random() < 0.5: body += [f"if {self.expr(BOOL, env, 1)}:", [f"raise {r.choice(['Error', 'Custom'])}({self.expr(STR, env, 1)})"]]
                body += self.block(env, 1, ctx)
                e = self.name("e")
                out = ["try:", body]
                if r.random() < 0.6: out += [f"except Custom as {e}:", [self.show(f'"custom", {e}.message')]]
                k = r.random()
                # In a generator that is left early, Python's bare `except` catches GeneratorExit.
                if k < 0.15 and not ctx.get("yield"): out += ["except:", [self.show('"anything"')] + self.block(env, 1, ctx)]
                elif k < 0.3: out += [f"except (Custom, Error) as {e}:", [self.show(f'"both", {e}.message')]]
                else: out += [f"except Error as {e}:", [self.show(f'"error", {e}.message')] + self.block(env, 1, ctx)]
                if r.random() < 0.3: out += ["else:", self.block(env, 1, ctx)]
                if r.random() < 0.15:
                    # The handler raises again and another one catches it.
                    out[-1].append(self.show('"last"'))
                    again = r.choice(["raise", f"raise Custom({self.literal(STR)}) from none", f"raise Error({e}.message + \"!\") from {e}"])
                    out = ["try:", ["try:", body, f"except Error as {e}:", [self.show('"again"'), again]], f"except Error as {e}:", [self.show(f"{e}.message")]] 
                if r.random() < 0.4: out += ["finally:", [self.show('"finally"')] + self.block(env, 1, {**ctx, "loop": False, "ret": None, "yield": None})]
                return out
            if k < 0.91 and ctx["loop"]:
                return [f"if {self.expr(BOOL, env, 1)}:", [r.choice(["break", "continue"])]]
            if k < 0.94 and ctx["ret"] is not None:
                if ctx["ret"] == "stop": return [f"if {self.expr(BOOL, env, 1)}:", ["return"]]
                return [f"if {self.expr(BOOL, env, 1)}:", [f"return {self.expr(ctx['ret'], env, 2)}"]]
            if k < 0.97:
                os_ = [n for n, t in env.items() if t in (O(INT), O(STR))]
                if os_:
                    n = r.choice(os_)
                    inner = {**env, n: env[n][1]}
                    known = {"fixed": ctx["fixed"] | {n}, "known": ctx["known"] | {n}}
                    return [f"if {n} is not none:", self.block(inner, 2, {**ctx, **known})]
            # closure that shares a variable; it sees the variable itself, not what a test found out about it
            ns = [n for n, t in env.items() if t == INT and n not in ctx["fixed"]]
            if ns:
                n, f, p = r.choice(ns), self.name("g"), self.name("p")
                q = self.name("c")
                seen = {m: t for m, t in env.items() if m not in ctx["known"]}
                return [f"CLOSURE {f} {p} {q} {n} {self.expr(INT, {**seen, p: INT}, 2)}", self.show(f"{f}({r.randint(0, 9)}), {f}(2)"), self.show(n)]
            return []
        finally:
            self.depth -= 1

    def idiom(self, env):
        """Loops that start with `{}`, `[]` or `none`: the type is known only after the first use."""
        r = self.r
        n, x, t = self.name("w"), self.name("x"), r.choice([INT, STR])
        head = f"for {x} in {self.expr(L(t), env)}:"
        inner = {**env, x: t}
        k = r.randrange(7)
        if k == 6:
            # Two names for one list, dict or set.
            olds = [(o, u) for o, u in env.items() if isinstance(u, tuple) and u[0] in ("list", "dict", "set")]
            if olds:
                o, env[n] = r.choice(olds)
                return [f"{n} = {o}"]
            k = 0
        if k == 0:
            env[n] = D(t, INT)
            return [f"{n} = {{}}", head, [f"if {x} in {n}:", [f"{n}[{x}] += 1"], "else:", [f"{n}[{x}] = 1"]]]
        if k == 1:
            u = r.choice([INT, STR, T(INT, STR)])
            env[n] = D(t, L(u))
            return [f"{n} = {{}}", head, [f"if {x} not in {n}:", [f"{n}[{x}] = []"], f"{n}[{x}].append({self.expr(u, inner, 1)})"]]
        if k == 2:
            out = [f"{n} = none", head, [f"if {n} is none or {x} {r.choice(['<', '>'])} {n}:", [f"{n} = {x}"]], self.show(n)]
            return out + [f"if {n} is not none:", [self.show(f"{n} + {n}")]]
        if k == 3:
            u = r.choice([INT, STR, L(INT)])
            env[n] = L(u)
            step = [f"if len({n}) > 0:", [self.show(f"{n}[-1]")], f"{n}.append({self.expr(u, inner, 1)})"]
            return [f"{n} = []", head, step]
        if k == 4:
            env[n] = D(t, INT)
            return [f"{n} = {{}}", head, [f"{n}[{x}] = {n}.get({x}, {r.randint(0, 3)}) + 1"], self.show(f"sorted({n}, key={n}.get)")]
        u = r.choice([INT, STR])
        env[n] = L(T(u, t))
        flip = r.choice(["", ", reverse=true"])
        return [f"{n} = []", head, [f"{n}.append(({self.expr(u, inner, 1)}, {x}))"], self.show(f"sorted({n}, key=lambda p: (p[1], p[0]){flip})")]
    def generators(self, env, ctx, deep):
        """Statements that make generators, ask them for elements and leave them half way."""
        r = self.r
        k = r.randrange(5)
        # Variables of inner blocks end earlier than in Python.
        if k == 0 and ctx.get("top") and self.depth == 1:
            t, n = self.element(), self.name("g")
            e = self.expr(G(t), env)
            env[n] = G(t)
            return [f"var {n}: {tname(G(t))} = {e}"]
        held = [n for n, t in env.items() if t[0] == "gen"]
        if k == 1 and held:
            n = r.choice(held)
            return r.choice([[f"{n}.close()"], [self.show(f"next({n}, {self.literal(env[n][1])})")], [self.show(f"list({n})")]])
        if deep: return []
        x = self.name("i")
        inner = {**ctx, "loop": True, "fixed": ctx["fixed"] | {x}}
        raising = self.created(r.choice([g[2] for g in self.gens]), env, 2, True) if k == 2 else None
        if raising:
            e = self.name("e")
            loop = [f"for {x} in {raising}:", [self.show(x)] + self.block(env, 1, inner)]
            return ["try:", loop, f"except Error as {e}:", [self.show(f'"error", {e}.message')]]
        t = self.element()
        if k == 3 and held:
            n = r.choice(held)
            t, src = env[n][1], n
        elif k == 4:
            y = self.name("i")
            inner["fixed"] |= {y}
            pair = f"{self.expr(G(INT), env, 2)}, {self.expr(r.choice([G(STR), L(STR)]), env, 2)}"
            return [f"for {x}, {y} in zip({pair}):", [self.show(f"{x}, {y}")] + self.block({**env, x: INT, y: STR}, 1, inner)]
        else: src = self.expr(G(t), env)
        return [f"for {x} in {src}:", [self.show(x)] + self.block({**env, x: t}, r.randint(1, 2), inner)]
    def loop(self, env, ctx):
        r = self.r
        x = self.name("i")
        loop = {**ctx, "loop": True, "fixed": ctx["fixed"] | {x}}
        kind = r.randrange(6)
        if kind == 0:
            a, b, s = r.randint(-3, 3), r.randint(-2, 6), r.choice([1, 1, 2, -1, -2])
            return [f"for {x} in range({a}, {b}, {s}):", self.block({**env, x: INT}, r.randint(1, 3), loop)]
        if kind == 1:
            t = r.choice([INT, STR, L(INT), T(INT, STR)])
            return [f"for {x} in {self.expr(L(t), env)}:", self.block({**env, x: t}, r.randint(1, 3), loop)]
        if kind == 2:
            y = self.name("i")
            loop["fixed"] = loop["fixed"] | {y}
            return [f"for {x}, {y} in enumerate({self.expr(L(STR), env)}):", self.block({**env, x: INT, y: STR}, r.randint(1, 2), loop)]
        if kind == 3:
            y = self.name("i")
            loop["fixed"] = loop["fixed"] | {y}
            return [f"for {x}, {y} in ITEMS({self.expr(D(STR, INT), env)}):", self.block({**env, x: STR, y: INT}, r.randint(1, 2), loop)]
        if kind == 4:
            return [f"for {x} in {self.expr(STR, env)}:", self.block({**env, x: STR}, r.randint(1, 2), loop)]
        return [f"var {x} = {r.randint(1, 5)}", f"while {x} > 0:", [f"{x} -= 1"] + self.block({**env, x: INT}, r.randint(1, 3), loop)]

    def pattern(self, u, env, ctx):
        """A list pattern for elements of type `u`, and what it binds."""
        r = self.r
        binds, items = {}, []
        for _ in range(r.randint(0, 3)):
            k = r.random()
            if k < 0.45:
                n = self.name("m")
                items.append(n); binds[n] = u
            elif k < 0.6: items.append("_")
            elif u in (INT, STR): items.append(self.literal(u) if k < 0.85 else f"({self.literal(u)} | {self.literal(u)})")
            elif u[0] == "list" and not has_struct(u):
                p, b = self.pattern(u[1], env, ctx) if r.random() < 0.5 else ("[]", {})
                items.append(p); binds.update(b)
            else: items.append("_")
        if r.random() < 0.6:
            n = self.name("m")
            items.insert(r.randint(0, len(items)), f"*{n}" if r.random() < 0.7 else "*_")
            if f"*{n}" in items: binds[n] = L(u)
        text = "[" + ", ".join(items) + "]"
        if r.random() < 0.1:
            n = self.name("m")
            text += f" as {n}"; binds[n] = L(u)
        return text, binds

    def python_stmt(self, env, ctx, deep):
        """Starred targets, `:=`, `match` on lists and dicts, `print(*xs)`."""
        r = self.r
        k = r.randrange(6)
        if k == 0:
            return [f"print(*{self.expr(L(r.choice([INT, STR])), env)}, sep={self.literal(STR)}, end=\"|\\n\")"]
        if k == 1:
            u = r.choice([INT, STR, L(INT), T(INT, STR)])
            n = r.randint(1, 3)
            names = [self.name() for _ in range(n + 1)]
            star = r.randint(0, n)
            left = ", ".join(("*" if i == star else "") + x for i, x in enumerate(names))
            src = "[" + ", ".join(self.expr(u, env, 1) for _ in range(n)) + f", *{self.expr(L(u), env, 1)}]"
            env.update({x: L(u) if i == star else u for i, x in enumerate(names)})
            return [f"{left} = {src}"] + ([self.show(names[star])] if r.random() < 0.7 else [])
        if deep: return None
        if k == 2:
            n = self.name()
            head = f"if ({n} := {self.expr(INT, env)}) {r.choice(['>', '<', '!='])} {self.expr(INT, env, 1)}:"
            env[n] = INT
            return [head, self.block(env, r.randint(1, 2), ctx), "else:", [self.show(n)]]
        if k == 3:
            i, n = self.name("i"), self.name()
            inner = {**ctx, "loop": True, "fixed": ctx["fixed"] | {i, n}}
            out = [f"var {i} = {r.randint(0, 4)}", f"while ({n} := {i} * 3 % 7) > 0:", [f"{i} -= 1"] + self.block({**env, i: INT, n: INT}, r.randint(1, 2), inner)]
            if r.random() < 0.5: out += ["else:", [self.show(n)]]
            return out
        if k == 4:
            u = r.choice([INT, INT, STR, L(INT)])
            arms = []
            for _ in range(r.randint(1, 4)):
                p, binds = self.pattern(u, env, ctx)
                inner = {**env, **binds}
                guard = f" if {self.expr(BOOL, inner, 1)}" if r.random() < 0.25 else ""
                arms += [f"case {p}{guard}:", self.block(inner, r.randint(1, 2), {**ctx, "fixed": ctx["fixed"] | set(binds)})]
            arms += ["case _:", self.block(env, 1, ctx)]
            return [f"match {self.expr(L(u), env)}:", arms]
        n = self.name("m")
        key, other = self.literal(STR, True), self.literal(STR, True)
        inner = {**ctx, "fixed": ctx["fixed"] | {n}}
        arms = [f"case {{{key}: {n}}}{r.choice(['', f' if {n} > 5'])}:", self.block({**env, n: INT}, 1, inner)]
        if other != key: arms += [f"case {{{key}: {self.literal(INT)}, {other}: _}}:", self.block(env, 1, ctx)]
        return [f"match {self.expr(D(STR, INT), env)}:", arms + ["case _:", self.block(env, 1, ctx)]]

    def mutate(self, env, ctx):
        r = self.r
        cands = [(n, t) for n, t in env.items() if isinstance(t, tuple) and t[0] in ("list", "dict", "struct", "class")]
        ints = [n for n, t in env.items() if t in (INT, STR) and n not in ctx["fixed"]]
        if not cands or r.random() < 0.25:
            if not ints: return []
            n = r.choice(ints)
            if env[n] == INT: return [f"{n} = clampi({n} + {self.expr(INT, env, 2)})"]
            return [f"{n} += {self.expr(STR, env, 1)}", f"{n} = {n}[:40]"]
        n, t = r.choice(cands)
        k = t[0]
        if k == "list":
            u = t[1]
            q = r.randrange(8)
            grow = f"if len({n}) < 30:"
            if q == 6 and n not in ctx["fixed"]: return [grow, [f"{n} += {self.expr(t, env, 2)}[:9]"]]
            if q == 7 and n not in ctx["fixed"]: return [grow, [f"{n} += [{self.expr(u, env, 2)}]"]]
            if q == 0: return [grow, [f"{n}.append({self.expr(u, env, 2)})"]]
            if q == 1: return [f"if len({n}) > 0:", [f"{n}[{self.expr(INT, env, 1)} % len({n})] = {self.expr(u, env, 2)}"]]
            if q == 2: return [f"if len({n}) > 0:", [f"{n}.pop()"]]
            if q == 3: return [grow, [f"{n}.insert({r.randint(-3, 5)}, {self.expr(u, env, 2)})"]]
            if q == 4 and u in (INT, STR): return [f"{n}.sort()"]
            if q == 5 and u == S: return [f"if len({n}) > 0:", [f"{n}[-1].a = clampi({n}[-1].a + {r.randint(1, 9)})", f"{n}[0].b += \"!\"", f"{n}[0].b = {n}[0].b[:20]"]]
            return [f"{n}.reverse()"]
        if k == "dict":
            key = self.expr(t[1], env, 1)
            return r.choice([[f"{n}[{key}] = {self.expr(t[2], env, 2)}"], [f"{n}.pop({key}, {self.literal(t[2])})"]])
        if k == "struct":
            return r.choice([[f"{n}.a = {self.expr(INT, env, 2)}"], [f"{n}.b += {self.literal(STR)}", f"{n}.b = {n}.b[:20]"],
                             [f"{n}.bump({self.expr(INT, env, 1)})"], [f"{n}.c.append({self.expr(INT, env, 1)})"] if not ctx["loop"] else [f"{n}.c = {self.expr(L(INT), env, 1)}"]])
        return r.choice([[f"{n}.v = {self.expr(INT, env, 2)}"], [f"{n}.items = {self.expr(L(STR), env, 1)}"], [f"{n} = Node({self.expr(INT, env, 1)}, {n}.items, {n})", f"if {n}.next is not none:", [self.show(f"{n}.next.v")]] if not ctx["loop"] and n not in ctx["fixed"] else [f"{n}.v = 1"]])

    def generator(self):
        r = self.r
        name = self.name("y")
        params = [self.type(1) for _ in range(r.randint(0, 2))]
        t = r.choice(ELEMENTS + [INT, STR])
        raises = r.random() < 0.25
        names = [self.name("a") for _ in params]
        env = dict(zip(names, params))
        ctx = {"loop": False, "ret": "stop", "fixed": frozenset(), "known": frozenset(), "yield": t}
        self.depth = 1
        body = self.block(env, r.randint(2, 5), ctx)
        if r.random() < 0.4:
            body = ["try:", body, "finally:", [self.show(f'"end of {name}"')]]
        if raises: body += [f"if {self.expr(BOOL, env, 1)}:", [f"raise {r.choice(['Error', 'Custom'])}({self.expr(STR, env, 1)})"]]
        body.append(f"yield {self.expr(t, env, 2)}")
        if r.random() < 0.3: body += self.block(env, 1, ctx)
        sig = ", ".join(f"{n}: {tname(t)}" for n, t in zip(names, params))
        self.gens.append((name, params, t, raises))
        return f"def {name}({sig}) -> {tname(G(t))}:", body

    def program(self):
        r = self.r
        prog = []
        self.drops = r.random() < 0.3
        for _ in range(r.randint(1, 5)):
            name = self.name("f")
            params = [self.type(1) for _ in range(r.randint(0, 3))]
            ret = self.type(1)
            raises = r.random() < 0.3
            names = [self.name("a") for _ in params]
            env = dict(zip(names, params))
            ctx = {"loop": False, "ret": ret, "fixed": frozenset(), "known": frozenset()}
            self.depth = 1
            body = self.block(env, r.randint(1, 5), ctx)
            if raises: body += [f"if {self.expr(BOOL, env, 1)}:", [f"raise {r.choice(['Error', 'Custom'])}({self.expr(STR, env, 1)})"]]
            body.append(f"return {self.expr(ret, env, 2)}")
            sig = ", ".join(f"{n}: {tname(t)}" for n, t in zip(names, params))
            basic = lambda t: t in (INT, STR, BOOL) or t[0] == "tuple" and all(map(basic, t[1:]))
            if not any(map(has_struct, [ret, *params])) and r.random() < 0.25:
                # Decorators keep the signature.
                body.insert(0, self.show(f'"{name}"'))
                deco = r.choice(["traced", "twice(2)"] + ["cache", "functools.lru_cache(maxsize=none)"] * all(map(basic, params)))
                prog.append((f"@{deco}", None))
            prog.append((f"def {name}({sig}) -> {tname(ret)}:", body))
            self.funcs.append((name, params, ret, raises))
            if r.random() < 0.5: prog.append(self.generator())
        for _ in range(r.randint(0, 2)):
            name, rest = self.name("s"), self.name("a")
            params = [self.type(1) for _ in range(r.randint(0, 2))]
            u, ret = r.choice([INT, INT, STR, L(INT), T(INT, STR)]), r.choice([INT, STR, L(INT)])
            names = [self.name("a") for _ in params]
            key = self.name("k") if r.random() < 0.5 else None
            env = {**dict(zip(names, params)), rest: L(u), **({key: INT} if key else {})}
            self.depth = 1
            body = self.block(env, r.randint(1, 3), {"loop": False, "ret": ret, "fixed": frozenset({rest}), "known": frozenset()})
            body.insert(0, f"{rest} = list({rest})")     # a tuple in Python
            body += [self.show(f"len({rest}), {rest}"), f"return {self.expr(ret, env, 2)}"]
            sig = [f"{n}: {tname(t)}" for n, t in zip(names, params)] + [f"*{rest}: {tname(u)}"] + ([f"{key}: int = {r.randint(0, 9)}"] if key else [])
            prog.append((f"def {name}({', '.join(sig)}) -> {tname(ret)}:", body))
            self.stars.append((name, params, u, key, ret))
        self.depth = 0
        ctx = {"loop": False, "ret": None, "fixed": frozenset(), "known": frozenset(), "top": True}
        env, main = {}, ["# drops"] if self.drops else []
        for _ in range(r.randint(5, 16)): main += self.stmt(env, ctx)
        for n, t in env.items():
            if t[0] == "gen": main += [f"{n}.close()"]
            else: main.append(self.show(n) if t != C else self.show(f"{n}.v, {n}.items"))
        return prog, main

def lines(block, ind=0):
    for s in block:
        if isinstance(s, list): yield from lines(s or ["pass"], ind + 1)
        else: yield "    " * ind + s

STRUCT_W = '''struct P:
    a: int
    b: str
    c: list[int]
    def bump(self, k: int): self.a = clampi(self.a + k); self.b += "."
class Node:
    v: int
    items: list[str]
    next: Node?
'''
STRUCT_P = '''@struct
class P:
    a: int
    b: str
    c: list
    def bump(self, k): self.a = clampi(self.a + k); self.b += "."
class Node:
    def __init__(self, v, items, next): self.v, self.items, self.next = v, items, next
    def __repr__(self): return "<Node>"
'''

def text_of(prog, main):
    out = []
    for head, body in prog: out += [head] + list(lines(body or [], 1))
    return out + list(lines(main))

def without_types(l):
    """Only `T?` is written down: a variable that starts with a value is never none."""
    if l.startswith("def "): return l if "?" in l else untyped(l)
    return re.sub(r"^( *)var (\w+)(: [^?=]*)? = ", r"\1\2 = ", l)

def to_wear(src, infer=False):
    out = []
    for l in src:
        if infer: l = without_types(l)
        m = re.match(r"( *)CLOSURE (\w+) (\w+) (\w+) (\w+) (.*)", l)
        if m:
            i, f, p, q, n, e = m.groups()
            l = f"{i}{f} = ({p}: int) => {{ {n} = clampi({n} + {e}); return {n} * 2 }}"
        l = re.sub(r"\bSHOW\(", "print(", l)
        l = re.sub(r"\bITEMS\((.*)\):$", r"(\1).items():", l)
        l = re.sub(r"\bcp\((\w+)\)", r"\1", l).replace("DIV", "div")
        l = re.sub(r"\.next\.v", ".next!.v", l)
        out.append(l)
    return WEAR_PRELUDE + STRUCT_W + CLASSES + "\n".join(out) + "\n"

def untyped(head):
    """`def f(a: list[(int, str)], b: int) -> str:` without the types."""
    name, rest = head.split("(", 1)
    names, depth, take = [], 0, True
    rest = re.sub(r"\bk(\d+): int = (\d+)", r"k\1=\2", rest)
    for m in re.finditer(r"[\[(]|[\])]|,|\*?\w+(?:=\d+)?", rest):
        t = m[0]
        if t in "[(": depth += 1
        elif t in "])":
            if depth == 0: break
            depth -= 1
        elif t == ",": take = take or depth == 0
        elif take and depth == 0: names.append(t); take = False
    return f"{name}({', '.join(names)}):"

def to_python(src):
    # Lambdas cannot assign, so closures become nested functions; `nonlocal`/`global` by position.
    out, infunc = [], False
    for l in src:
        if l.startswith("def "): infunc = True
        elif not l.startswith(" "): infunc = False
        m = re.match(r"( *)CLOSURE (\w+) (\w+) (\w+) (\w+) (.*)", l)
        if m:
            i, f, p, q, n, e = m.groups()
            l = f"{i}def {f}({p}):\n{i}    {'nonlocal' if infunc else 'global'} {n}\n{i}    {n} = clampi({n} + {e})\n{i}    return {n} * 2"
        else:
            l = re.sub(r"^( *)var (\w+)(: .*?)? = ", r"\1\2 = ", l) if not re.match(r" *var \w+: ", l) else re.sub(r"^( *)var (\w+): .*? = ", r"\1\2 = ", l, count=1)
            if l.startswith("def "): l = untyped(l)
        l = re.sub(r"\bSHOW\(", "show(", l)
        l = re.sub(r"\bITEMS\((.*)\):$", r"(\1).items():", l)
        l = l.replace("DIV", "//")
        l = re.sub(r"\btrue\b", "True", l); l = re.sub(r"\bfalse\b", "False", l); l = re.sub(r"\bnone\b", "None", l)
        out.append(l)
    return PRELUDE + STRUCT_P + CLASSES + "\n".join(out) + "\n"

def run(cmd, cwd=None):
    try:
        r = subprocess.run(cmd, capture_output=True, timeout=TIMEOUT, cwd=cwd)
        return r.returncode, r.stdout.decode("utf-8", "replace"), r.stderr.decode("utf-8", "replace")
    except subprocess.TimeoutExpired:
        return -99, "", "timeout"

def flags(target): return ["--debug"] if target == "debug" else ["--target", target]

def check(prog, main, targets, d, infer):
    """Returns None if fine, else (target, detail, wear source)."""
    src = text_of(prog, main)
    py = pathlib.Path(d) / "p.py"; wr = pathlib.Path(d) / "p.wr"
    py.write_text(to_python(src), encoding="utf-8"); wr.write_text(to_wear(src, infer), encoding="utf-8")
    code, want, err = run([sys.executable, str(py)])
    if code != 0: return "skip", err.strip().splitlines()[-1] if err.strip() else "?", None
    for t in targets:
        if t == "js" and "# drops" in src: continue
        c, got, e = run([WEAR, "run", *flags(t), str(wr)])
        if c != 0 or got != want or "leak:" in e:
            return t, f"status {c}\n{first_diff(want, got)}\n{e[-1500:]}", wr.read_text(encoding="utf-8")
    return None

def first_diff(a, b):
    a, b = a.splitlines(), b.splitlines()
    for i in range(max(len(a), len(b))):
        x, y = a[i] if i < len(a) else "<end>", b[i] if i < len(b) else "<end>"
        if x != y: return f"line {i + 1}: python {x!r}, wear {y!r}"
    return "same output"

def reduce(prog, main, target, d, infer, kind):
    def bad(p, m):
        r = check(p, m, [target], d, infer)
        return r is not None and r[0] == target and classify(r[1]) == kind
    def shrink(block, rebuild):
        i = 0
        while i < len(block):
            # A header and its nested block go together.
            j = i + 1
            while j < len(block) and (isinstance(block[j], list) or re.match(r"(elif|else|except|finally)\b", block[j]) and not isinstance(block[i], list) and block[i].endswith(":")): j += 1
            cand = block[:i] + block[j:]
            if rebuild(cand): block[:] = cand
            else:
                for k in range(i, j):
                    if isinstance(block[k], list): shrink(block[k], lambda c, k=k: rebuild(block[:k] + [c] + block[k + 1:]))
                i = j
    for _ in range(2):
        i = 0
        while i < len(prog):
            if bad(prog[:i] + prog[i + 1:], main): prog = prog[:i] + prog[i + 1:]
            else: i += 1
        shrink(main, lambda c: bad(prog, c))
        for k, (h, b) in enumerate(prog): b and shrink(b, lambda c: bad(prog[:k] + [(h, c)] + prog[k + 1:], main))
    return prog, main

def classify(detail):
    if "error:" in detail or "galat:" in detail:
        m = re.search(r"(?:error|galat): (.*)", detail)
        return "error " + re.sub(r"`[^`]*`|\d+", "_", m[1])[:60]
    for w in ("Sanitizer", "leak:", "panic", "timeout", "internal"):
        if w in detail: return w
    return "output"

def one(args):
    seed, targets, keep, do_reduce = args
    prog, main = Gen(seed).program()
    infer = seed % 2 == 1
    with tempfile.TemporaryDirectory() as d:
        r = check(prog, main, targets, d, infer)
        if r is None or r[0] == "skip": return seed, r, None
        kind = classify(r[1])
        if do_reduce:
            prog, main = reduce(prog, main, r[0], d, infer, kind)
            r = check(prog, main, [r[0]], d, infer) or r
        if keep:
            pathlib.Path(keep).mkdir(parents=True, exist_ok=True)
            (pathlib.Path(keep) / f"fuzz_{seed}.wr").write_text(r[2] or "", encoding="utf-8")
        return seed, r, kind

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seed", type=int, default=0)
    ap.add_argument("--count", type=int, default=200)
    ap.add_argument("--targets", default="native,js")
    ap.add_argument("--keep")
    ap.add_argument("--no-reduce", action="store_true")
    ap.add_argument("--jobs", type=int, default=os.cpu_count())
    ap.add_argument("--print", action="store_true", help="only print the program of --seed")
    ap.add_argument("--selftest", action="store_true", help="only check that the programs are valid Python")
    a = ap.parse_args()
    if a.print:
        print(to_wear(text_of(*Gen(a.seed).program()), a.seed % 2 == 1)); return
    targets = [] if a.selftest else a.targets.split(",")
    seen, failures, skipped = {}, 0, 0
    with concurrent.futures.ThreadPoolExecutor(a.jobs) as ex:
        for seed, r, kind in ex.map(one, [(s, targets, a.keep, not a.no_reduce) for s in range(a.seed, a.seed + a.count)]):
            if r is None: continue
            if r[0] == "skip":
                skipped += 1
                if a.selftest: print(f"seed {seed}: {r[1]}")
                continue
            failures += 1
            seen.setdefault((r[0], kind), []).append(seed)
            if len(seen[(r[0], kind)]) <= 2: print(f"==== seed {seed} on {r[0]}: {kind}\n{r[1]}\n---- program\n{r[2]}")
    print(f"{a.count} programs, {failures} failures, {skipped} skipped (invalid in Python)")
    for (t, k), s in sorted(seen.items(), key=lambda x: -len(x[1])): print(f"  {len(s):4} {t}: {k}  seeds {s[:8]}")
    sys.exit(failures > 0)

if __name__ == "__main__": main()
