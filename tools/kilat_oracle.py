#!/usr/bin/env python3
"""Runs programs through the lowering of Kilat and a C compiler instead of its own code generator.

    python3 tools/kilat_oracle.py [--wear PATH] [--jobs N] [--shard I/N] [--opt FLAGS] tests/run/*.wr

The MIR of each program becomes C (`wear emit --mir-c`), which is compiled with AddressSanitizer and with checks of
every reference count, and has to print what the test expects. So mistakes of the lowering show up without the register
allocator and the encoder in between, and as an error at the place where they happen.
"""
import argparse, concurrent.futures, os, re, subprocess, sys, tempfile, time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RUNTIME = Path(os.environ.get("KC_RUNTIME", ROOT / "runtime" / "c"))
CFLAGS = "-std=gnu11 -fwrapv -ffp-contract=off -fno-math-errno -fno-strict-aliasing -w -g1".split()


def runtime_source():
    rt = (ROOT / "crates/wear-backend-native/src/rt.rs").read_text()
    listed = re.sub(r"//.*", "", rt[rt.index("names! {") + 8:rt.index("impl Rt")])
    names = re.findall(r"wrk?_\w+", listed)
    externals = sorted({n for f in (ROOT / "std").glob("*.wr") for n in re.findall(r'\bc "(wr_\w+)"', f.read_text())})
    line = lambda n: f"    (U)(uintptr_t)&{n},\n"
    return f"""#define _GNU_SOURCE
#include <signal.h>
#include "kilat.c"
typedef uint64_t U;
#if defined(WR_LIBC_MALLOC)
static void *wr_free_lists[1]; /* only the encoder uses them */
#endif
const U KC_RT[] = {{
{"".join(map(line, names))}}};
static const char *const names[] = {{{", ".join(f'"{n}"' for n in externals)}, 0}};
static const U functions[] = {{
{"".join(map(line, externals))}}};
U KC_external(const char *name) {{
    for (int i = 0; names[i]; i++) if (!strcmp(names[i], name)) return functions[i];
    fprintf(stderr, "kilat: no function %s\\n", name);
    abort();
}}
void *KC_alloc(size_t n) {{ return wr_alloc_any(n); }}
void KC_free(void *p, size_t n) {{ wr_free_any(p, n); }}
void KC_flush(void) {{ wr_flush(); }}
"""


def side(path, ext):
    p = path.with_suffix(ext)
    return p.read_bytes() if p.exists() else None


def run_case(path, options, work, flags):
    """None, or what is wrong."""
    skip = side(path, ".skip")
    if skip and re.match(rb"\s*(?!windows|macos)(\w+[ ,]+)*(native|all|linux)\b", skip):
        return None
    source = subprocess.run([options.wear, "emit", "--mir-c", str(path)], capture_output=True, timeout=60)
    if b"needs a C compiler" in source.stderr:
        return None
    if source.returncode:
        return "does not compile\n" + source.stderr.decode(errors="replace")[:1500]
    c, exe = work / "p.c", work / "p"
    c.write_bytes(source.stdout)
    built = subprocess.run([*options.cc, *CFLAGS, *flags, "-I", RUNTIME, c, options.runtime, "-o", exe, "-lm", "-ldl"],
                           capture_output=True, text=True, timeout=300)
    if built.returncode:
        keep = Path(options.keep) / (path.stem + ".c")
        keep.write_bytes(source.stdout)
        return f"C compiler ({keep})\n" + built.stderr[:1500]
    args = (side(path, ".args") or b"").decode().splitlines()
    code = int((side(path, ".code") or b"0").strip())
    place = work / "here"
    place.mkdir()
    env = dict(os.environ, ASAN_OPTIONS=f"detect_leaks={int(code == 0)}:exitcode=99", UBSAN_OPTIONS="halt_on_error=1:exitcode=99")
    try:
        got = subprocess.run([exe, *args], input=side(path, ".in") or b"", capture_output=True, cwd=place, env=env, timeout=60)
    except subprocess.TimeoutExpired:
        return "time limit"
    problems = []
    if got.returncode != code:
        problems.append(f"exit status {got.returncode}, expected {code}")
    want = side(path, ".linux.out") or side(path, ".out")
    if got.stdout != want:
        a, b = want.decode(errors="replace").splitlines(), got.stdout.decode(errors="replace").splitlines()
        at = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
        problems.append(f"wrong output in line {at + 1}\n  - {a[at:at + 1]}\n  + {b[at:at + 1]}")
    stderr = got.stderr.decode(errors="replace")
    expected = (side(path, ".err") or b"").decode().splitlines()
    problems += [f"stderr lacks: {l}" for l in expected if l.strip() and not any(l.rstrip() in s for s in stderr.splitlines())]
    if "leak:" in stderr and not any("leak:" in l for l in expected):
        problems.append("memory leak")
    if problems and stderr.strip():
        problems.append("stderr:\n" + "\n".join(stderr.splitlines()[:25]))
    return "\n".join(problems) or None


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("files", nargs="+", type=Path)
    parser.add_argument("--wear", default=str(ROOT / "target/release/wear"))
    parser.add_argument("--jobs", type=int, default=os.cpu_count())
    parser.add_argument("--shard", default="1/1")
    parser.add_argument("--cc", type=str.split, default="gcc -O0")
    parser.add_argument("--opt", default="-fsanitize=address -DWR_LIBC_MALLOC -DWR_DEBUG")
    parser.add_argument("--keep", default=tempfile.gettempdir(), help="where C files go that do not compile")
    options = parser.parse_args()
    flags = options.opt.split()
    cases = sorted(f for f in options.files if f.with_suffix(".out").exists())
    i, n = map(int, options.shard.split("/"))
    cases = cases[i - 1::n]
    start = time.time()
    with tempfile.TemporaryDirectory(prefix="kilat-oracle-") as top:
        top = Path(top)
        (top / "runtime.c").write_text(runtime_source())
        options.runtime = top / "runtime.o"
        subprocess.run([*options.cc, *CFLAGS, *flags, "-I", RUNTIME, "-c", top / "runtime.c", "-o", options.runtime], check=True)

        def one(job):
            number, path = job
            work = top / str(number)
            work.mkdir()
            try:
                return path, run_case(path, options, work, flags)
            except Exception as e:
                return path, f"{type(e).__name__}: {e}"
            finally:
                subprocess.run(["rm", "-rf", work])

        failed = 0
        with concurrent.futures.ThreadPoolExecutor(options.jobs) as pool:
            for path, problem in pool.map(one, enumerate(cases)):
                if problem:
                    failed += 1
                    print(f"FAIL {path.name}\n" + "\n".join("    " + l for l in problem.splitlines()), flush=True)
    print(f"{len(cases) - failed} passed, {failed} failed in {time.time() - start:.0f} s")
    return failed > 0


if __name__ == "__main__":
    sys.exit(main())
