#!/usr/bin/env python3
"""Compares float formatting and parsing of wear_rt.c with Python, which rounds correctly.

usage: compare_python.py [-n MILLIONS] [--cc CC] [--full-float32]
Random bit patterns, all powers of two and ten with their neighbours, subnormals, exact ties. With numpy
installed the f32 output is compared, too.
"""
import argparse, math, os, random, struct, subprocess, sys, tempfile

here = os.path.dirname(os.path.abspath(__file__))
ap = argparse.ArgumentParser()
ap.add_argument("-n", type=float, default=1.0, help="millions of random numbers per test")
ap.add_argument("--cc", default=os.environ.get("CC", "cc"))
ap.add_argument("--cflags", default="-O2")
ap.add_argument("--seed", type=int, default=random.randrange(1 << 32))
ap.add_argument("--full-float32", action="store_true")
a = ap.parse_args()
random.seed(a.seed)
N = int(a.n * 1e6)
tmp = tempfile.TemporaryDirectory()
exe = os.path.join(tmp.name, "rt_tool")
subprocess.check_call([a.cc, "-std=c11", *a.cflags.split(), os.path.join(here, "rt_tool.c"), "-o", exe, "-lm"])
failures = 0


def run(mode, data):
    return subprocess.run([exe, mode], input=data, stdout=subprocess.PIPE, check=True).stdout.decode().split("\n")[:-1]


def f64(b):
    return struct.unpack("<d", struct.pack("<Q", b))[0]


def bits(v):
    return struct.unpack("<Q", struct.pack("<d", v))[0]


def report(name, wrong, total):
    global failures
    failures += len(wrong)
    print(f"{name}: {total} compared, {len(wrong)} different (seed {a.seed})")
    for w in wrong[:10]:
        print("   ", *w)


def special_bits():
    out = [0, 1 << 63, 0x7FF << 52, 0xFFF << 52, 0x7FF8 << 48, 1, 2, 3, (1 << 52) - 1, (1 << 52), (0x7FF << 52) - 1]
    for e in range(-1074, 1024):
        b = bits(math.ldexp(1.0, e))
        out += [b - 2, b - 1, b, b + 1, b + 2]
    for e in range(-323, 309):
        b = bits(float(f"1e{e}"))
        out += [b - 1, b, b + 1]
        for d in range(2, 10):
            out.append(bits(float(f"{d}e{e}")))
    out += [bits(float(i)) for i in range(2000)]
    out += [bits(i / 100) for i in range(20000)] + [bits(i / 1000) for i in range(20000)]
    out += [bits(float(2 ** 53 + i)) for i in range(-100, 100)]
    out += [bits(float(10 ** 16 + i)) for i in range(-200, 200)]
    out += [i for i in range(1, 5000)]
    return [b & (1 << 64) - 1 for b in out if b >= 0]


def random_bits(n):
    return list(struct.unpack(f"<{n}Q", random.randbytes(8 * n)))


def chunks(total, size=500000):
    while total > 0:
        yield min(size, total)
        total -= size


# --- the table
sys.path.insert(0, here)
import contextlib, io
with contextlib.redirect_stdout(io.StringIO()):
    sys.dont_write_bytecode = True  # keep the source tree clean
    import gen_pow10
wrong = []
lines = run("pow10", b"")
for line in lines:
    k, h = line.split()
    if int(h, 16) != gen_pow10.g(int(k)):
        wrong.append((k, h, hex(gen_pow10.g(int(k)))))
report("powers of ten", wrong, len(lines))
assert len(lines) == 667

# --- repr
wrong, total = [], 0
def check_repr(bs):
    global total
    got = run("fmt64", struct.pack(f"<{len(bs)}Q", *bs))
    want = [repr(x) for x in struct.unpack(f"<{len(bs)}d", struct.pack(f"<{len(bs)}Q", *bs))]
    assert len(got) == len(want)
    total += len(want)
    if got != want:
        wrong.extend((hex(b), g, w) for b, g, w in zip(bs, got, want) if g != w)
check_repr(special_bits())
for n in chunks(N):
    check_repr(random_bits(n))
for n in chunks(N // 2):
    check_repr([bits(random.random() * 10 ** random.randrange(-8, 20)) for _ in range(n)])
for n in chunks(N // 4):
    check_repr([bits(float(f"{random.randrange(10 ** random.randrange(1, 18))}e{random.randrange(-40, 40)}")) for _ in range(n)])
report("repr(float)", wrong, total)

# --- f32
try:
    import numpy as np
except ImportError:
    np = None
    print("f32: numpy is not installed, only the self check")
if np is not None:
    wrong, total = [], 0
    from decimal import Decimal
    def same(g, w):  # numpy changes to the exponent form at other sizes, so compare digits and exponent
        return g == w or (g[-1] not in "fn" and w[-1] not in "fn" and Decimal(g).normalize() == Decimal(w).normalize())
    def check_f32(bs):
        global total
        arr = np.array(bs, dtype=np.uint32).view(np.float32)
        got = run("fmt32", arr.tobytes())
        want = [str(x) for x in arr]
        total += len(want)
        wrong.extend((hex(b), g, w) for b, g, w in zip(bs, got, want) if not same(g, w))
    sp = [0, 1 << 31, 0x7F800000, 0xFF800000, 0x7FC00000]
    for e in range(0, 255):
        for d in (-2, -1, 0, 1, 2):
            if (e << 23) + d >= 0:
                sp.append((e << 23) + d)
    sp += list(range(1, 3000))
    for e in range(-45, 39):
        for d in range(1, 10):
            sp.append(int(np.array([f"{d}e{e}" if e < 38 else "3e38"], dtype=np.float32).view(np.uint32)[0]))
    check_f32(sp)
    for n in chunks(N // 2, 200000):
        check_f32(list(struct.unpack(f"<{n}I", random.randbytes(4 * n))))
    report("str(numpy.float32)", wrong, total)
r = subprocess.run([exe, "float32", "1" if a.full_float32 else "997"], stdout=subprocess.PIPE)
print(r.stdout.decode().strip())
failures += r.returncode != 0

# --- fixed
wrong, total = [], 0
def check_fixed(pairs):
    global total
    got = run("fixed", b"".join(struct.pack("<Qq", b, d) for b, d in pairs))
    want = ["%.*f" % (d, f64(b)) for b, d in pairs]
    assert len(got) == len(want)
    total += len(want)
    wrong.extend((hex(b), d, g, w) for (b, d), g, w in zip(pairs, got, want) if g != w)
sp = special_bits()
check_fixed([(b, d) for b in sp[::7] for d in (0, 1, 2, 5, 17, 19, 20, 25, 60)])
check_fixed([(b, 1080) for b in sp[::40]])
check_fixed([(bits(i / 8), d) for i in range(-4000, 4000) for d in (0, 1, 2)])   # exact ties
check_fixed([(bits((2 * i + 1) / 2 ** k), k - 1) for k in range(1, 60) for i in range(40)])
check_fixed([(bits(9.999999999999999 * 10 ** k), d) for k in range(-20, 30) for d in range(30)])
check_fixed([(bits(1 - 2 ** -k), d) for k in range(1, 54) for d in range(60)])
for n in chunks(N // 4, 100000):
    check_fixed([(b, random.randrange(0, 40)) for b in random_bits(n)])
for n in chunks(N // 2):
    check_fixed([(bits(random.uniform(-1, 1) * 10 ** random.randrange(-6, 22)), random.randrange(0, 21)) for _ in range(n)])
report("'%.*f'", wrong, total)

# --- parsing
wrong, total = [], 0
def check_parse(texts):
    global total
    got = run("parse", ("\n".join(texts) + "\n").encode())
    want = ["%016x" % bits(float(t)) for t in texts]
    assert len(got) == len(want), (len(got), len(want))
    total += len(want)
    wrong.extend((t[:60], g, w) for t, g, w in zip(texts, got, want) if g != w)
def middle(b):
    """The exact decimal text of the point between a double and its successor."""
    from fractions import Fraction
    x = Fraction(f64(b))
    y = Fraction(f64(b + 1)) if b + 1 < 0x7FF << 52 else Fraction(2 ** 1024)
    m = (x + y) / 2
    k = 0
    d = m.denominator
    while d > 1:
        d //= 2
        k += 1
    digits = str(m.numerator * 5 ** k)
    return digits, -k
check_parse([repr(f64(b & ~(0x7FF << 52) | (b >> 52 & 0x7FE) << 52)) for b in special_bits()])
check_parse(["0", "-0", "0.0", "00012.500", ".5", "5.", "1e5", "1E+05", "1.e-3", "0e999999999999999999999", "1e-999999999999999999",
             "1e99999999999999999999", "inf", "-inf", "Infinity", "2.4703282292062327e-324", "2.4703282292062328e-324",
             "1.7976931348623158e308", "1.7976931348623159e308", "9007199254740993", "9007199254740993.0000000000000000000000001",
             "0." + "0" * 400 + "123e390", "123" + "0" * 400 + "e-400", "1" + "0" * 5000 + "e-5000", "0." + "0" * 5000 + "1e5001",
             "8.5e-324", "  12.5\t", "+7.25"])
ties = []
for b in [0, 1, 2, (1 << 52) - 1, 1 << 52, (0x7FF << 52) - 1] + [x & (0x7FE << 52 | (1 << 52) - 1) for x in random_bits(3000)]:
    digits, e = middle(b)
    ties += [f"{digits}e{e}", f"{digits}0000001e{e - 7}", f"{int(digits) - 1}e{e}", digits[0] + "." + digits[1:] + f"e{e + len(digits) - 1}"]
    if len(digits) > 25:
        ties += [f"{digits[:20]}e{e + len(digits) - 20}", f"{int(digits[:20]) + 1}e{e + len(digits) - 20}"]
check_parse(ties)
for n in chunks(N // 2):
    check_parse([repr(f64(b)) for b in random_bits(n) if (b >> 52 & 0x7FF) != 0x7FF])
for n in chunks(N // 2):
    check_parse([f"{random.randrange(10 ** random.randrange(1, 40))}e{random.randrange(-360, 330)}" for _ in range(n)])
for n in chunks(N // 4):
    check_parse([f"{random.randrange(10 ** 6)}.{random.randrange(10 ** random.randrange(1, 25))}" for _ in range(n)])
report("float(text)", wrong, total)
bad = ["", " ", ".", "e5", "1e", "1e+", "--1", "1.2.3", "1x", "0x10", "1 2", "in", "infi", "nanx", "+", "-", "1e5.0", "1,5"]
got = run("parse", ("\n".join(bad) + "\n").encode())
assert got == ["-"] * len(bad), got
sys.exit(1 if failures else 0)
