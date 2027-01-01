#!/usr/bin/env python3
"""Second differential fuzzer. tools/fuzz.py looks for wrong arithmetic; this one looks for wrong ownership.

    python3 tools/fuzz_memory.py [--seed N] [--count N] [--targets debug,js] [--keep DIR] [--selftest]

Every program has global strings, lists, structs, objects and closures. Random functions take some of them as
arguments and change, replace and release the very same things while the arguments, elements, loop variables
and half-evaluated operands are still in use. Errors are raised in the middle of expressions, and `__del__`,
`__eq__` and `__lt__` replace strings that may be borrowed at that moment.

Target `debug` is native code with address and undefined-behaviour sanitizers and a leak check. All targets
must print what Python prints. A program is written in both languages at once: an expression is a pair of
texts. Structs are values in WeaR and references in Python, so the Python side copies them where WeaR does.
"""
import argparse, concurrent.futures, os, pathlib, random, sys, tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from fuzz import classify, first_diff, run, WEAR  # noqa: E402

SANITIZE = "-fsanitize=address,undefined -fno-omit-frame-pointer -DWR_LIBC_MALLOC -O0 -g1"  # -O1 takes 6 times as long

WEAR_HEAD = '''
class Custom(Error): pass
struct Q:
    n: str
    ys: list[str]
class B:
    name: str
    def __del__(self):
        churn()
        for w in gws:
            o = w
            if o is not none:
                junk = o.name + "!"
    def __eq__(self, o: B) -> bool:
        churn()
        return self.name == o.name
    def __hash__(self) -> int:
        churn()
        return len(self.name) % 3
    def __lt__(self, o: B) -> bool:
        churn()
        return self.name < o.name
struct S:
    a: int
    s: str
    xs: list[str]
    q: Q
    o: B?
@METHODS_S
class C:
    id: int
    name: str
    items: list[str]
    st: S
    next: C?
    f: fn(str) -> str
    o: B?
@METHODS_C
class D(C):
    extra: str
@METHODS_D
enum E:
    Leaf(s: str)
    Pair(l: E, r: E)
    Obj(b: B)
    Many(xs: list[str])
gws: list[weak B] = []
gid = 0
fuel = 1000
ticks = 0
ending = false
def churn():
    global gs
    if ending: return   # the globals may be gone
    gs = gs[:1] + gs[1:]
    gq.s = gq.s[:1] + gq.s[1:]
    gc.name = gc.name[:1] + gc.name[1:]
    junk = ["#" * n for n in range(1, 6)]
def tick(s: str) -> str:
    global ticks
    ticks += 1
    if ticks % @TICK == 0: raise Custom(s)
    return s
def mkb(n: str) -> B:
    b = B(n)
    if len(gws) < 6: gws.append(b)
    else: gws[len(n) % 6] = b
    return b
def mkq(n: str) -> Q: return Q(n + "q", [n, n + n])
def mks(n: str) -> S: return S(len(n), n + "s", [n + "x", "k"], mkq(n), mkb(n + "b") if len(n) % 2 == 0 else none)
def mkc(n: str) -> C:
    global gid
    gid += 1
    if gid % 3 == 0: return D(gid, n + "D", [n, "i"], mks(n + "t"), none, id_text, none, n + "e")
    return C(gid, n + "C", [n, "i"], mks(n + "t"), none, id_text, mkb(n + "o"))
def id_text(s: str) -> str: return s + "~"
def older(a: C?, b: C) -> bool: return true if a is none else a.id < b.id
def ts(s: S) -> str: return f"S({s.a}|{s.s}|{s.xs}|{s.q.n}|{s.q.ys}|{tb(s.o)})"
def tb(b: B?) -> str: return "-" if b is none else b.name
def tc(c: C?) -> str: return "-" if c is none else f"C({c.id}|{c.name}|{c.items}|{ts(c.st)}|{tb(c.o)})"
def te(e: E) -> str:
    match e:
        case Leaf(s): return "L" + s
        case Pair(l, r): return "P" + te(l) + te(r)
        case Obj(b): return "O" + b.name
        case Many(xs): return "M" + ",".join(xs)
gs: str = "g" + str(gid)
gq: S = mks("q")
gc: C = mkc("c")
go: C? = none
gb: B = mkb("b")
gl: list[S] = [mks("l1"), mks("l22")]
gx: list[str] = ["x" + str(gid), "yy"]
gk: list[C] = [mkc("k1"), mkc("k22")]
gd: dict[str, S] = {"k0": mks("d0"), "k1": mks("d11")}
gm: dict[str, list[str]] = {"k0": ["m0" + gs], "k1": ["m1" + gs]}
ge: E = Pair(Leaf("e" + gs), Many(["m" + gs]))
gf: fn(str) -> str = id_text
gt: (str, S) = ("t" + gs, mks("t"))
gz: set[B] = {mkb("z1"), mkb("zz2")}
gu: S? = none
'''

PY_HEAD = '''
import sys
sys.setrecursionlimit(20000)
class Error(Exception):
    def __init__(self, message=""): self.message = message
class Custom(Error): pass
def cp(v):
    if isinstance(v, Q): return Q(v.n, v.ys)
    if isinstance(v, S): return S(v.a, v.s, v.xs, cp(v.q), v.o)
    if isinstance(v, tuple): return tuple(cp(x) for x in v)
    return v
class Struct:
    def set(self, v):
        for k, x in cp(v).__dict__.items():
            if isinstance(x, Struct): getattr(self, k).set(x)
            else: setattr(self, k, x)
class Q(Struct):
    def __init__(self, n, ys): self.n, self.ys = n, ys
class B:
    def __init__(self, name): self.name = name
    def __eq__(self, o): return self.name == o.name
    def __hash__(self): return len(self.name) % 3
    def __lt__(self, o): return self.name < o.name
class S(Struct):
    def __init__(self, a, s, xs, q, o): self.a, self.s, self.xs, self.q, self.o = a, s, xs, q, o
@METHODS_S
class C:
    def __init__(self, id, name, items, st, next, f, o): self.id, self.name, self.items, self.st, self.next, self.f, self.o = id, name, items, st, next, f, o
@METHODS_C
class D(C):
    def __init__(self, id, name, items, st, next, f, o, extra): super().__init__(id, name, items, st, next, f, o); self.extra = extra
@METHODS_D
gid = 0
fuel = 1000
ticks = 0
def tick(s):
    global ticks
    ticks += 1
    if ticks % @TICK == 0: raise Custom(s)
    return s
def mkb(n): return B(n)
def mkq(n): return Q(n + "q", [n, n + n])
def mks(n): return S(len(n), n + "s", [n + "x", "k"], mkq(n), mkb(n + "b") if len(n) % 2 == 0 else None)
def mkc(n):
    global gid
    gid += 1
    if gid % 3 == 0: return D(gid, n + "D", [n, "i"], mks(n + "t"), None, id_text, None, n + "e")
    return C(gid, n + "C", [n, "i"], mks(n + "t"), None, id_text, mkb(n + "o"))
def id_text(s): return s + "~"
def older(a, b): return a is None or a.id < b.id
def ts(s): return f"S({s.a}|{s.s}|{s.xs}|{s.q.n}|{s.q.ys}|{tb(s.o)})"
def tb(b): return "-" if b is None else b.name
def tc(c): return "-" if c is None else f"C({c.id}|{c.name}|{c.items}|{ts(c.st)}|{tb(c.o)})"
def te(e):
    if e[0] == "L": return "L" + e[1]
    if e[0] == "P": return "P" + te(e[1]) + te(e[2])
    if e[0] == "O": return "O" + e[1].name
    return "M" + ",".join(e[1])
gs = "g" + str(gid)
gq = mks("q")
gc = mkc("c")
go = None
gb = mkb("b")
gl = [mks("l1"), mks("l22")]
gx = ["x" + str(gid), "yy"]
gk = [mkc("k1"), mkc("k22")]
gd = {"k0": mks("d0"), "k1": mks("d11")}
gm = {"k0": ["m0" + gs], "k1": ["m1" + gs]}
ge = ("P", ("L", "e" + gs), ("M", ["m" + gs]))
gf = id_text
gt = ("t" + gs, mks("t"))
gz = {mkb("z1"): 0, mkb("zz2"): 0}
gu = None
'''

DUMP = '''def dump():
    print(gs, ts(gq), tc(gc), tc(go), tb(gb), len(gz))
    print([ts(s) for s in gl], gx, [tc(c) for c in gk])
    print([k + ts(gd[k]) for k in gd], gm, te(ge), gt[0], ts(gt[1]))
    print(@GU)
'''
DUMP_GU = ('"-" if gu is none else ts(gu)', '"-" if gu is None else ts(gu)')

STR, LS, SS, QQ, LL, CC, OC, BB, OB, EE, FN, TP, LC, OS, INT = (
    "str", "list[str]", "S", "Q", "list[S]", "C", "C?", "B", "B?", "E", "fn(str) -> str", "(str, S)", "list[C]", "S?", "int")
GLOBALS = {"gs": STR, "gq": SS, "gc": CC, "go": OC, "gb": BB, "gl": LL, "gx": LS, "gk": LC, "ge": EE, "gf": FN, "gt": TP, "gu": OS}
GLOBAL_LINE = "global " + ", ".join(list(GLOBALS) + ["fuel"])
STRUCTS = (SS, QQ)
SFIELDS = {"a": INT, "s": STR, "xs": LS, "q": QQ, "o": OB}
CFIELDS = {"name": STR, "items": LS, "st": SS, "o": OB, "f": FN}
QFIELDS = {"n": STR, "ys": LS}


class Place:
    """`root` is what the target of an assignment refers to; it is evaluated before the value. `path` goes on from
    there, through structs and elements that may meanwhile hold something else."""
    def __init__(self, t, path, root=None): self.t, self.path, self.root = t, path, root
    def text(self): return (self.root or "") + self.path
    def read(self):
        p = self.text()
        return p, (f"cp({p})" if self.t in (SS, QQ, TP, OS) else p)
    def store(self): return ("r_" if self.root else "") + self.path


class Node:
    """A statement; `more` are the parts of the same statement that follow (`else`, `except`)."""
    def __init__(self, w, p, body=None, more=()): self.w, self.p, self.body, self.more = w, p, body, list(more)


def say(w, p): return Node([w], [p])


class Gen:
    def __init__(self, seed):
        self.r = random.Random(seed)
        self.n = 0
        self.funcs = []       # (name, params, ret)
        self.depth = 0
        # Variables that belong to one round of a loop exist only in WeaR.
        self.block_vars = self.r.random() < 0.25
        self.tick = self.r.choice([7, 13, 29, 1000000])
        # In WeaR a struct in a list is changed by its index, in Python by its identity. So either the elements
        # of such lists never move, or nothing is called while one of them is being changed.
        self.shift = self.r.random() < 0.5
        self.calls = True

    def name(self, p):
        self.n += 1
        return f"{p}{self.n}"

    # ---- places
    def bases(self, env, t):
        out = [Place(t, n) for n, (x, _) in env.items() if x == t]
        return out + [Place(t, n) for n, x in GLOBALS.items() if x == t]

    def obj(self, env):
        """Something of type C, and whether it can be narrowed away: always a plain path."""
        r = self.r
        cs = self.bases(env, CC)
        if r.random() < 0.3: return f"gk[{r.choice([0, -1])}]"
        return r.choice(cs).text()

    def struct(self, env, d=2):
        r = self.r
        k = r.random()
        if k < 0.35: return r.choice(self.bases(env, SS))
        if k < 0.6:
            l = r.choice(self.bases(env, LL)).text()
            return Place(SS, f"[{r.choice([0, -1])}]", l)
        if k < 0.75: return Place(SS, f'["k{r.randint(0, 1)}"]', "gd")
        return Place(SS, ".st", self.obj(env))

    def place(self, t, env):
        r = self.r
        opts = []
        for f, x in SFIELDS.items():
            if x == t: opts += [("s", f)] * 3
        for f, x in QFIELDS.items():
            if x == t: opts.append(("q", f))
        for f, x in CFIELDS.items():
            if x == t: opts += [("c", f)] * 2
        if t == STR: opts += [("xs", "")] * 2
        if t == SS: opts += [("st", "")] * 3
        if t == LS: opts.append(("gm", ""))
        if t == CC: opts.append(("gk", ""))
        base = self.bases(env, t)
        if base and (not opts or r.random() < 0.4): return r.choice(base)
        if not opts: return None
        k, f = r.choice(opts)
        if k == "s":
            s = self.struct(env)
            return Place(t, f"{s.path}.{f}", s.root)
        if k == "q":
            if r.random() < 0.3 and self.bases(env, QQ):
                return Place(t, f"{r.choice(self.bases(env, QQ)).text()}.{f}")
            s = self.struct(env)
            return Place(t, f"{s.path}.q.{f}", s.root)
        if k == "c": return Place(t, f".{f}", self.obj(env))
        if k == "xs": return Place(t, f"[{r.choice([0, -1])}]", self.place(LS, env).text())
        if k == "gm": return Place(t, f'["k{r.randint(0, 1)}"]', "gm")
        if k == "gk": return Place(t, f"[{r.choice([0, -1])}]", "gk")
        return self.struct(env)

    # ---- expressions: (WeaR, Python)
    def ex(self, t, env, d=2):
        r = self.r
        k = r.random()
        if k < (0.45 if d > 0 else 0.7):
            p = self.place(t, env)
            if p: return p.read()
        fs = [f for f in self.funcs if f[2] == t and self.calls]
        if fs and d > 0 and k < 0.72: return self.call(r.choice(fs), env, d)
        if d > 0 and k < 0.77:
            c, a, b = self.cond(env), self.ex(t, env, d - 1), self.ex(t, env, d - 1)
            return tuple(f"({a[i]} if {c[i]} else {b[i]})" for i in (0, 1))
        return self.make(t, env, d)

    def join(self, fmt, *parts):
        """`{0}` in the format are the parts, in either language."""
        return tuple(fmt.format(*[p[i] for p in parts]) for i in (0, 1))

    def make(self, t, env, d):
        r = self.r
        e = lambda x: self.ex(x, env, d - 1)
        lit = f'"{r.choice(["a", "bc", "é", "wxyz", ""])}{r.randint(0, 9)}"'
        lit = (lit, lit)
        if t == INT: return self.join("len({0})", e(r.choice([STR, LS]))) if d > 0 else ("7", "7")
        if t == STR:
            if d <= 0: return lit
            k = r.randrange(12 if self.calls else 8)
            if k < 2: return self.join("({0} + {1})", e(STR), e(STR))
            if k == 2: return self.join("({0} + {1} + {2})", e(STR), e(STR), e(STR))
            if k == 3: return self.join("tick({0})", e(STR))
            if k == 4: return self.join('",".join({0})', e(LS))
            if k == 5: return self.join("ts({0})[:12]", e(SS))
            if k == 6: return self.join("tc({0})[:14]", e(OC))
            if k == 7: return self.join("te({0})[:10]", e(EE))
            if k == 8: return self.join("{0}({1})", r.choice(self.bases(env, FN)).read(), e(STR))
            if k == 9: return self.join("{0}.f({1})", (self.obj(env),) * 2, e(STR))
            if k == 10: return self.join("{0}.{2}({1})", (self.obj(env),) * 2, e(STR), (r.choice(["m1", "m2"]),) * 2)
            return self.join("{0}[{1}:]", e(STR), (str(r.randint(0, 1)),) * 2)
        if t == LS:
            if d <= 0: return self.join("[{0}]", lit)
            k = r.randrange(5)
            if k == 0: return self.join("({0} + {1})[:6]", e(LS), e(LS))
            if k == 1: return self.join("{0}[:3]", e(LS))
            if k == 2:
                x = self.name("x")
                src = self.place(LS, env).read()
                body = self.ex(STR, {**env, x: (STR, False)}, d - 1)
                return self.join("[{0} for {1} in {2}]", body, (x, x), src)
            return self.join("[{0}, {1}]", e(STR), e(STR))
        if t == SS:
            if d <= 0: return self.join("mks({0})", lit)
            if r.random() < 0.5: return self.join("mks({0})", self.join("{0}[:4]", e(STR)))
            return self.join("S({0}, {1}, {2}, {3}, {4})", e(INT), e(STR), e(LS), e(QQ), e(OB))
        if t == QQ: return self.join("Q({0}, {1})", e(STR), e(LS)) if d > 0 else self.join("mkq({0})", lit)
        if t == LL: return self.join("[{0}, {1}]", e(SS), e(SS))
        if t == CC: return self.join("mkc({0})", self.join("{0}[:4]", e(STR)) if d > 0 else lit)
        if t == LC: return self.join("[{0}]", e(CC))
        if t == OC: return ("none", "None") if r.random() < 0.2 else self.ex(CC, env, d - 1)
        if t == BB: return self.join("mkb({0})", e(STR) if d > 0 else lit)
        if t == OB: return ("none", "None") if r.random() < 0.3 else self.ex(BB, env, d - 1)
        if t == OS: return ("none", "None") if r.random() < 0.3 else self.ex(SS, env, d - 1)
        if t == TP: return self.join("({0}, {1})", e(STR), e(SS))
        if t == FN: return ("id_text", "id_text")
        if t == EE:
            k = r.randrange(4)
            if k == 0 and d > 0:
                # Trees grow without limit if they are made of each other.
                a, b = self.make(EE, env, 0), self.make(EE, env, 0)
                return f"Pair({a[0]}, {b[0]})", f'("P", {a[1]}, {b[1]})'
            if k == 1:
                b = self.ex(BB, env, d - 1)
                return f"Obj({b[0]})", f'("O", {b[1]})'
            if k == 2:
                xs = self.ex(LS, env, d - 1)
                return f"Many({xs[0]})", f'("M", {xs[1]})'
            s = self.ex(STR, env, d - 1)
            return f"Leaf({s[0]})", f'("L", {s[1]})'
        raise AssertionError(t)

    def call(self, f, env, d):
        args = [self.ex(p, env, d - 1) for p in f[1]]
        return tuple(f"{f[0]}(" + ", ".join(a[i] for a in args) + ")" for i in (0, 1))

    def cond(self, env):
        r = self.r
        k = r.randrange(6)
        if k == 0: return ("fuel % 2 == 0",) * 2
        if k == 1: return self.join("len({0}) % 2 == 0", self.ex(STR, env, 1))
        if k == 2: return self.join("{0} < {1}", self.ex(STR, env, 1), self.ex(STR, env, 1))
        if k == 3: return self.join("{0} in {1}", self.ex(STR, env, 1), self.ex(LS, env, 1))
        if k == 4: return self.join("{0} in gz", self.ex(BB, env, 0))
        return self.join("len({0}) > 2", self.ex(LS, env, 1))

    # ---- statements
    def block(self, env, n, ctx):
        env = dict(env)
        out = []
        for _ in range(n): out += self.stmt(env, ctx)
        return out or [say("pass", "pass")]

    def show(self, env):
        t = self.r.choice([STR, STR, LS, SS, OC, EE])
        e = self.ex(t, env, 2)
        f = {SS: "ts({0})", OC: "tc({0})", EE: "te({0})"}.get(t, "{0}")
        return say(*self.join("print(" + f + ")", e))

    def assign(self, p, v, op="="):
        """Assignment in the order of WeaR and Python: value, target, store."""
        w = f"{p.text()} {op} {v[0]}"
        root = [f"r_ = {p.root}"] if p.root else []
        if op == "+=": lines = [f"{p.text()} += {v[1]}"]
        elif p.t in STRUCTS: lines = [f"v_ = {v[1]}", *root, f"{p.store()}.set(v_)"]
        else: lines = [f"v_ = {v[1]}", *root, f"{p.store()} = v_"]
        out = [Node([w], lines)]
        # Text must not double for ever.
        if p.t == STR:
            q = p.text()
            out.append(say(f"if len({q}) > 40: {q} = {q}[:5]", f"if len({q}) > 40: {q} = {q}[:5]"))
        return out

    def assignable(self, env, ts):
        for _ in range(8):
            p = self.place(self.r.choice(ts), env)
            if p and not (p.root is None and p.path in env and not env[p.path][1]): return p
        return Place(STR, "gs")

    def stmt(self, env, ctx):
        self.depth += 1
        try: return self.stmt_(env, ctx)
        finally: self.depth -= 1

    def stmt_(self, env, ctx):
        r = self.r
        k = r.random()
        deep = self.depth > 3
        if k < 0.17:
            t = r.choice([STR, STR, LS, SS, SS, QQ, LL, CC, CC, OC, BB, EE, FN, TP, LC])
            v = self.ex(t, env)
            n = self.name("v")
            env[n] = (t, True)
            var = "var " if self.block_vars else ""
            return [say(f"{var}{n}: {t} = {v[0]}", f"{n} = {v[1]}")]
        if k < 0.33:
            p = self.assignable(env, [STR, STR, LS, SS, SS, QQ, LL, CC, OC, OB, BB, EE, TP, LC, FN, OS])
            v = self.ex(p.t, env)
            return self.assign(p, v)
        if k < 0.43:
            p = self.assignable(env, [STR])
            if r.random() < 0.6:
                self.calls = not self.shift
                v = self.ex(STR, env)
                self.calls = True
                return self.assign(p, v, "+=")
            a, b = self.ex(STR, env, 1), self.ex(STR, env, 1)
            return self.assign(p, self.join("{0} + {1} + {2}", p.read(), a, b))
        if k < 0.56: return self.change(env, ctx)
        if k < 0.64 or deep: return [self.show(env)]
        if k < 0.70:
            c = self.cond(env)
            more = [Node(["else:"], ["else:"], self.block(env, r.randint(1, 2), ctx))] if r.random() < 0.5 else []
            return [Node([f"if {c[0]}:"], [f"if {c[1]}:"], self.block(env, r.randint(1, 3), ctx), more)]
        if k < 0.79: return self.loop(env, ctx)
        if k < 0.87: return self.closure(env, ctx)
        if k < 0.93:
            body = self.block(env, r.randint(1, 3), ctx)
            e = self.name("e")
            more = [Node([f"except Custom as {e}:"], [f"except Custom as {e}:"],
                         [say(f'print("caught", {e}.message)', f'print("caught", {e}.message)')] + self.block(env, 1, ctx))]
            if r.random() < 0.4:
                more.append(Node(["finally:"], ["finally:"], self.block(env, 1, {"ret": None, "loop": False})))
            return [Node(["try:"], ["try:"], body, more)]
        if k < 0.96 and ctx["ret"]:
            c, v = self.cond(env), self.ex(ctx["ret"], env)
            return [Node([f"if {c[0]}:"], [f"if {c[1]}:"], [say(f"return {v[0]}", f"return {v[1]}")])]
        if ctx["loop"]:
            c, w = self.cond(env), r.choice(["break", "continue"])
            return [Node([f"if {c[0]}:"], [f"if {c[1]}:"], [say(w, w)])]
        return self.match(env, ctx)

    def change(self, env, ctx):
        """Changes something in place."""
        r = self.r
        k = r.randrange(13)
        if k < 5:
            t = r.choice([LS, LS, LL, LC])
            ps = self.place(t, env)
            p, u = ps.text(), {LS: STR, LL: SS, LC: CC}[t]
            q = r.randrange(9)
            if q < 2:
                v = self.ex(u, env, 1)
                return [say(f"if len({p}) < 6: {p}.append({v[0]})", f"if len({p}) < 6: {p}.append({v[1]})")]
            if t == LL and not self.shift and q in (2, 3, 5, 7, 8): q = 6
            if q == 2:
                v = self.ex(u, env, 1)
                return [say(f"if len({p}) < 6: {p}.insert(0, {v[0]})", f"if len({p}) < 6: {p}.insert(0, {v[1]})")]
            if q == 3: return [self.pop(p)]
            if q == 4:
                # An element that is replaced by another one of the same list.
                a, b = Place(u, "[0]", p), Place(u, "[-1]", p)
                return self.assign(a, b.read())
            if q == 5: return [say(f"{p}.reverse()", f"{p}.reverse()")]
            if q == 6 and t != LL: return [say(f"if len({p}) < 4: {p}.extend({p})", f"if len({p}) < 4: {p}.extend({p})")]
            if q == 7 and t == LS: return [say(f"{p}.sort()", f"{p}.sort()")]
            v = self.ex(u, env, 0)
            if t == LL and not self.shift: return self.assign(Place(u, "[-1]", p), v)
            return [say(f"replace_{'s' if t == LS else 'l' if t == LL else 'c'}({p}, {v[0]})", f"replace_({p}, {v[1]})")]
        if k < 8:
            # A method of a struct that modifies it.
            s = self.struct(env)
            v = self.ex(STR, env, 1)
            n = self.name("v")
            m = r.choice(["put", "mix"])
            if self.shift: s = r.choice(self.bases(env, SS))
            pre = [f"r_ = {s.root}"] if s.root else []
            if s.root is None and s.path in env and not env[s.path][1]: return [self.show(env)]
            env[n] = (STR, True)
            var = "var " if self.block_vars else ""
            return [Node([f"{var}{n} = {s.text()}.{m}({v[0]})"], pre + [f"v_ = {v[1]}", f"{n} = {s.store()}.{m}(v_)"])]
        if k == 8:
            v, i = self.ex(SS, env, 1), r.randint(0, 5)
            return [say(f'gd["k{i}"] = {v[0]}', f'v_ = {v[1]}\ngd["k{i}"].set(v_) if "k{i}" in gd else gd.__setitem__("k{i}", v_)')]
        if k == 9:
            v, i = self.ex(LS, env, 1), r.randint(0, 5)
            return [say(f'gm["k{i}"] = {v[0]}', f'gm["k{i}"] = {v[1]}')]
        if k == 10:
            v = self.ex(BB, env, 1)
            if r.random() < 0.5: return [say(f"if len(gz) < 12: gz.add({v[0]})", f"if len(gz) < 12: gz.setdefault({v[1]}, 0)")]
            return [say(f"gz.discard({v[0]})", f"gz.pop({v[1]}, 0)")]
        if k == 11:
            # Links only from newer to older objects, so there are no cycles.
            a, b = self.obj(env), self.ex(OC, env, 1)
            x, y = self.name("v"), self.name("v")
            var = "var " if self.block_vars else ""
            return [say(f"{var}{x}: C = {a}", f"{x} = {a}"), say(f"{var}{y}: C? = {b[0]}", f"{y} = {b[1]}"),
                    say(f"if older({y}, {x}): {x}.next = {y}", f"if older({y}, {x}): {x}.next = {y}")]
        t = r.choice([STR, LS])
        a, b = self.place(t, env), self.place(t, env)
        if any(p.root is None and p.path in env and not env[p.path][1] for p in (a, b)): return [self.show(env)]
        return [Node([f"{a.text()}, {b.text()} = {b.text()}, {a.text()}"],
                     [f"a_, b_ = {b.text()}, {a.text()}", f"{a.text()} = a_", f"{b.text()} = b_"])]

    def pop(self, p):
        i = self.r.choice(["", "0"])
        return say(f"if len({p}) > 1: {p}.pop({i})", f"if len({p}) > 1: {p}.pop({i})")

    def loop(self, env, ctx):
        r = self.r
        k = r.randrange(7)
        inner = {**ctx, "loop": True}
        n = r.randint(1, 3)
        if k < 4:
            t, u = r.choice([(LS, STR), (LS, STR), (LL, SS), (LC, CC)])
            p = (self.place(t, env)).text()
            x = self.name("x")
            body = self.block({**env, x: (u, False)}, n, inner)
            first = [Node([], [f"{x} = cp({x})"])] if u == SS else []
            if r.random() < 0.3:
                i = self.name("i")
                return [Node([f"for {i}, {x} in enumerate({p}):"], [f"for {i}, {x} in enumerate({p}):"], first + body)]
            return [Node([f"for {x} in {p}:"], [f"for {x} in {p}:"], first + body)]
        if k == 4:
            # Walks along the links while the body changes things.
            x, start = self.name("w"), self.obj(env)
            var = "var " if self.block_vars else ""
            body = self.block({**env, x: (CC, False)}, n, {**ctx, "loop": False})
            return [say(f"{var}{x}: C? = {start}", f"{x} = {start}"),
                    Node([f"while {x} is not none:"], [f"while {x} is not None:"], body + [say(f"{x} = {x}.next", f"{x} = {x}.next")])]
        i = self.name("i")
        head = f"for {i} in range({r.randint(1, 3)}):"
        return [Node([head], [head], self.block(env, n, inner))]

    def closure(self, env, ctx):
        r = self.r
        f, a = self.name("f"), self.name("a")
        # Neither objects of class C nor functions are captured, they could refer back to the closure.
        inner = {n: v for n, v in env.items() if v[0] not in (CC, OC, LC, FN) and n[0] != "x" and n != "self"}
        body = self.block({**inner, a: (STR, True)}, r.randint(1, 2), {"ret": STR, "loop": False})
        ret = self.ex(STR, inner, 1)
        body.append(say(f"return {ret[0]}[:30]", f"return {ret[1]}[:30]"))
        outer = [n for n in inner if n != a]
        head = [Node([], ["nonlocal " + ", ".join(outer)])] if outer else []
        env[f] = (FN, False)
        out = [Node([f"def {f}({a}: str) -> str:"], [f"def {f}({a}):"],
                    [say(GLOBAL_LINE, GLOBAL_LINE), say("fuel -= 1", "fuel -= 1"),
                     say('if fuel < 0: return "-"', 'if fuel < 0: return "-"')] + head + body)]
        k = r.random()
        if k < 0.4: out.append(say(f"gf = {f}", f"gf = {f}"))
        elif k < 0.6:
            o = self.obj(env)
            out.append(say(f"{o}.f = {f}", f"{o}.f = {f}"))
        if r.random() < 0.7: out.append(say(*self.join("print({0}({1}))", (f, f), self.ex(STR, env, 1))))
        return out

    def match(self, env, ctx):
        e = self.place(EE, env).read()
        s, xs, b, l, q = (self.name("x") for _ in range(5))
        c = lambda pat, py, extra: Node([f"case {pat}:"], [py], self.block({**env, **extra}, 1, {**ctx, "loop": False}))
        m = "m_" + s
        cases = [c(f"Leaf({s})", f"if {m}[0] == 'L':", {s: (STR, False)}),
                 c(f"Many({xs})", f"if {m}[0] == 'M':", {xs: (LS, False)}),
                 c(f"Obj({b})", f"if {m}[0] == 'O':", {b: (BB, False)}),
                 c(f"Pair({l}, {q})", f"if {m}[0] == 'P':", {l: (EE, False), q: (EE, False)})]
        for case, names in zip(cases, ([s], [xs], [b], [l, q])):
            case.body.insert(0, Node([], [f"{n} = {m}[{i + 1}]" for i, n in enumerate(names)]))
        return [Node([f"match {e[0]}:"], [f"{m} = {e[1]}", "if True:"], cases)]

    # ---- whole programs
    def body(self, env, ret, n):
        """Statements of a function that stops working when the fuel is used up."""
        self.depth = 0
        zero = self.make(ret, {}, 0)
        out = [say(GLOBAL_LINE, GLOBAL_LINE), say("fuel -= 1", "fuel -= 1"),
               say(f"if fuel < 0: return {zero[0]}", f"if fuel < 0: return {zero[1]}")]
        env = dict(env)
        for _ in range(n): out += self.stmt(env, {"ret": ret, "loop": False})
        v = self.ex(ret, env)
        if ret == STR: v = self.join("{0}[:30]", v)
        return out + [say(f"return {v[0]}", f"return {v[1]}")]

    def function(self, name, params, ret, n, this=None):
        names = [self.name("p") for _ in params]
        env = {n: (t, True) for n, t in zip(names, params)}
        if this: env["self"] = (this, False)
        body = self.body(env, ret, n)
        # A method that only reads `self` works on a copy.
        if this == SS: body.insert(0, say("self.a += 0", "self.a += 0"))
        first = ["self"] if this else []
        w = ", ".join(first + [f"{n}: {t}" for n, t in zip(names, params)])
        return Node([f"def {name}({w}) -> {ret}:"], [f"def {name}({', '.join(first + names)}):"], body)

    def program(self):
        r = self.r
        parts = {}
        types = [STR, LS, SS, QQ, LL, CC, OC, BB, OB, EE, FN, TP, LC]
        main_funcs = []
        # Methods first: they can only call each other through objects, never the functions below.
        parts["S"] = [self.function(m, [STR], STR, r.randint(1, 3), SS) for m in ("put", "mix")]
        parts["C"] = [self.function(m, [STR], STR, r.randint(1, 3), CC) for m in ("m1", "m2")]
        parts["D"] = [self.function("m1", [STR], STR, r.randint(1, 3), CC)]
        for _ in range(r.randint(4, 8)):
            name, params = self.name("f"), [r.choice(types) for _ in range(r.randint(0, 3))]
            ret = r.choice([STR, STR, STR, LS, SS, CC, OC, LL, EE])
            main_funcs.append(self.function(name, params, ret, r.randint(2, 6)))
            self.funcs.append((name, params, ret))
        main = []
        for _ in range(r.randint(6, 12)):
            self.depth = 0
            f = r.choice(self.funcs)
            c = self.call(f, {}, 2)
            show = {SS: "ts({0})", OC: "tc({0})", CC: "tc({0})", EE: "te({0})", LL: "len({0})"}.get(f[2], "{0}")
            body = [say("fuel = 40", "fuel = 40"), say(*self.join("print(" + show + ")", c))]
            main.append(Node(["try:"], ["try:"], body, [Node(["except Custom as e:"], ["except Custom as e:"],
                                                             [say('print("error", e.message)', 'print("error", e.message)')])]))
            main.append(say("dump()", "dump()"))
        parts["main"] = main
        parts["funcs"] = main_funcs
        return parts


def render(nodes, side, ind):
    out = []
    for n in nodes:
        for l in n.w if side == 0 else n.p:
            for x in l.split("\n"): out.append("    " * ind + x)
        if n.body is not None:
            inner = render(n.body, side, ind + 1)
            out += inner or ["    " * (ind + 1) + "pass"]
        out += render(n.more, side, ind)
    return out


def source(parts, side, tick):
    head = (WEAR_HEAD, PY_HEAD)[side].replace("@TICK", str(tick))
    for c in "SCD":
        head = head.replace(f"@METHODS_{c}\n", "".join(l + "\n" for l in render(parts[c], side, 1)))
    if side == 0:
        head += ("def replace_s(xs: list[str], x: str):\n    xs.clear()\n    xs.append(x)\n"
                 "def replace_l(xs: list[S], x: S):\n    xs.clear()\n    xs.append(x)\n"
                 "def replace_c(xs: list[C], x: C):\n    xs.clear()\n    xs.append(x)\n")
    else: head += "def replace_(xs, x):\n    xs.clear()\n    xs.append(x)\n"
    text = head + DUMP.replace("@GU", DUMP_GU[side])
    text += "\n".join(render(parts["funcs"], side, 0)) + "\n"
    g = [say(GLOBAL_LINE, GLOBAL_LINE)]
    text += "\n".join(render([Node(["def main_():"], ["def main_():"], g + parts["main"])], side, 0)) + "\nmain_()\n" + ("ending = true\n" if side == 0 else "")
    return text


def flags(target): return ["--debug", "--cflags", SANITIZE] if target == "debug" else ["--target", target]


def check(parts, gen, targets, d):
    """None if fine, else (target, detail, program)."""
    wr, py = pathlib.Path(d) / "p.wr", pathlib.Path(d) / "p.py"
    text = source(parts, 0, gen.tick)
    wr.write_text(text, encoding="utf-8")
    want = None
    if not gen.block_vars:
        py.write_text(source(parts, 1, gen.tick), encoding="utf-8")
        code, want, err = run([sys.executable, str(py)])
        if code != 0: return "skip", err.strip().splitlines()[-1] if err.strip() else "?", text
    for t in targets:
        code, got, err = run([WEAR, "run", *flags(t), str(wr)])
        if want is None and code == 0: want = got
        if code != 0 or got != want or "leak:" in err:
            return t, f"status {code}\n{first_diff(want or '', got)}\n{err[:1800]}", text
    return None


def kind_of(detail):
    for w in ("heap-use-after-free", "double-free", "heap-buffer-overflow", "SEGV", "LeakSanitizer", "runtime error", "stack overflow"):
        if w in detail: return w
    return classify(detail)


def reduce(parts, gen, target, d, kind, limit=250):
    """Drops statements as long as the same kind of failure remains."""
    left = [limit]
    def bad():
        left[0] -= 1
        if left[0] < 0: return False
        r = check(parts, gen, [target] if not gen.block_vars or target != "js" else ["debug", "js"], d)
        return r is not None and r[0] == target and kind_of(r[1]) == kind
    def shrink(block):
        size = max(1, len(block) // 2)
        while size:
            i = 0
            while i < len(block):
                saved = block[:]
                del block[i:i + size]
                if not bad():
                    block[:] = saved
                    i += size
            size //= 2
        for n in block:
            if n.body: shrink(n.body)
            for m in n.more: shrink(m.body)
    for key in ("main", "funcs", "D", "C", "S"): shrink(parts[key])
    return parts


def one(args):
    seed, targets, keep, do_reduce = args
    gen = Gen(seed)
    parts = gen.program()
    with tempfile.TemporaryDirectory() as d:
        r = check(parts, gen, targets, d)
        if r is None or r[0] == "skip": return seed, r, None
        kind = kind_of(r[1])
        if do_reduce:
            reduce(parts, gen, r[0], d, kind)
            r = check(parts, gen, [r[0]] if not gen.block_vars else targets, d) or r
        if keep:
            pathlib.Path(keep).mkdir(parents=True, exist_ok=True)
            (pathlib.Path(keep) / f"mem_{seed}.wr").write_text(r[2], encoding="utf-8")
        return seed, r, kind


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seed", type=int, default=0)
    ap.add_argument("--count", type=int, default=100)
    ap.add_argument("--targets", default="debug,js")
    ap.add_argument("--keep")
    ap.add_argument("--no-reduce", action="store_true")
    ap.add_argument("--jobs", type=int, default=os.cpu_count())
    ap.add_argument("--print", action="store_true", help="only print the program of --seed")
    ap.add_argument("--selftest", action="store_true", help="only check that the programs are valid Python")
    a = ap.parse_args()
    if a.print:
        gen = Gen(a.seed)
        parts = gen.program()
        print(source(parts, 0, gen.tick))
        return
    targets = [] if a.selftest else a.targets.split(",")
    seen, failures, skipped = {}, 0, 0
    with concurrent.futures.ThreadPoolExecutor(a.jobs) as ex:
        for seed, r, kind in ex.map(one, [(s, targets, a.keep, not a.no_reduce) for s in range(a.seed, a.seed + a.count)]):
            if r is None: continue
            if r[0] == "skip":
                skipped += 1
                if a.selftest or skipped < 3: print(f"seed {seed}: {r[1]}")
                continue
            failures += 1
            seen.setdefault((r[0], kind), []).append(seed)
            if len(seen[r[0], kind]) <= 2: print(f"==== seed {seed} on {r[0]}: {kind}\n{r[1]}", flush=True)
    print(f"{a.count} programs, {failures} failures, {skipped} skipped (invalid in Python)")
    for (t, k), s in sorted(seen.items(), key=lambda x: -len(x[1])): print(f"  {len(s):4} {t}: {k}  seeds {s[:8]}")
    sys.exit(failures > 0 or a.selftest and skipped > 0)


if __name__ == "__main__": main()
