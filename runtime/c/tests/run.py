#!/usr/bin/env python3
"""Builds and runs the tests of the C runtime in every configuration this machine supports.

usage: run.py [--quick] [--zig "zig" ] [--keep DIR]
--zig: command of a zig compiler; cross-compiles for Windows, macOS and arm64 and runs the Windows
program with wine when that is installed.
"""
import argparse, itertools, os, platform, pty, re, shutil, subprocess, sys, tempfile, time
import elf2pe

here = os.path.dirname(os.path.abspath(__file__))
ap = argparse.ArgumentParser()
ap.add_argument("--quick", action="store_true", help="one compiler, no wasm variants")
ap.add_argument("--zig", default="")
ap.add_argument("--keep", default="")
opt = ap.parse_args()
tmp = opt.keep or tempfile.mkdtemp(prefix="wear-rt-")
os.makedirs(tmp, exist_ok=True)
failures = 0
src = os.path.join(here, "test_rt.c")
WARN = ["-std=c11", "-Wall", "-Wextra", "-Werror"]
OVERFLOW = "panic: stack overflow (infinite recursion?)\n"


def bad(name, what):
    global failures
    failures += 1
    print(f"FAILED {name}: {what}")


def compile(name, cmd):
    r = subprocess.run(cmd, stderr=subprocess.PIPE, text=True)
    if r.returncode:
        bad(name, "does not compile\n" + " ".join(cmd) + "\n" + r.stderr[:1500])
    return r.returncode == 0


def run(cmd, stdin=b"", env=None, timeout=300, **kw):
    e = dict(os.environ, WR_TEST_ENV="h\u00e9", ASAN_OPTIONS="detect_leaks=1:allocator_may_return_null=1")
    if "wine" in cmd[0]:
        e.update(WINEDEBUG="-all", LANG="C.UTF-8")
        e.pop("TMPDIR", None)  # makes wine 9 crash before it starts the program
    e.update(env or {})
    kw.update(input=stdin, env=e, timeout=timeout)
    if "wine" not in cmd[0]:
        return subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **kw)
    # Files, because the services that wine starts with the first program get its outputs, too, and keep a pipe open.
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        r = subprocess.run(cmd, stdout=out, stderr=err, **kw)
        out.seek(0)
        err.seek(0)
        r.stdout = out.read()
        # Rarely one of wine's own service processes crashes and says so here. A fault in the program under
        # test would end it, which the exit status shows.
        r.stderr = re.sub(rb"(?m)^wine: Unhandled page fault .*\n", b"", err.read())
    return r


def check_program(name, cmd, kind, debug=False, asan=False, layer=False):
    """kind: posix, wasm or windows. layer: on kilat_win.h"""
    t0 = time.time()
    before = failures
    d = os.path.join(tmp, "files")
    shutil.rmtree(d, ignore_errors=True)
    os.mkdir(d)
    r = run(cmd, env={"WR_TEST_TMP": d if kind != "windows" else "Z:" + d})
    if r.returncode or not r.stdout.endswith(b" 0 failed\n") or r.stderr.strip(b"\r\n"):
        bad(name, f"exit {r.returncode}\n{r.stdout.decode(errors='replace')}\n{r.stderr.decode(errors='replace')}")
        return
    summary = r.stdout.decode().strip().split("\n")[-1]

    def expect(args, code=0, out=None, err=None, stdin=b"", contains=False, **kw):
        r = run(cmd + args, stdin, **kw)
        o, e = r.stdout.decode(errors="replace"), r.stderr.decode(errors="replace")
        ok = r.returncode == code and (out is None or o == out) and (err is None or (err in e if contains else e == err))
        if not ok:
            bad(f"{name} {args}", f"exit {r.returncode}, want {code}\n--- stdout\n{o[-600:]}\n--- stderr\n{e[-1500:]}")

    expect(["args", "a b", "h\u00e9", "\U0001F600", "", "--x=1", 'q"\\'], out="a b|h\u00e9|\U0001F600||--x=1|q\"\\|", err="")
    if kind == "posix":
        expect(["args", b"\xff"], out="\ufffd|")
    expect(["write"], out="-5 18446744073709551615 1.5 0.1\n", err="err 0.257")
    big = "\u00e9" * 100000
    lines = f"one\r\n\n  two  \r\n{big}\nx\ry\nlast"
    expect(["lines"], stdin=lines.encode(), out=f"3:one\n0:\n7:  two  \n100000:{big}\n3:x\ry\n4:last\n", err="")
    expect(["lines"], stdin=b"", out="")
    expect(["lines"], stdin=b"\n", out="0:\n")
    expect(["lines"], stdin=b"a\xffb\n\r\n", out="3:a\ufffdb\n0:\n")
    expect(["many"], out="".join("x" * n + "\n" for n in range(0, 70000, 977)))
    expect(["panic"], 101, "before", "panic: some text\n  at dir/one.wr:42\n")
    expect(["panic0"], 101, "", "panic: no place\n")
    expect(["index"], 101, "", "panic: index out of range: index -7, length 3\n  at zero.wr:1\n")
    expect(["strindex"], 101, "", "panic: index out of range: index 100, length 8\n  at dir/one.wr:7\n")
    expect(["ord"], 101, "", "panic: ord() expects one character\n  at dir/one.wr:8\n")
    expect(["chr"], 101, "", "panic: invalid code point: 55296\n  at dir/one.wr:9\n")
    expect(["sep"], 101, "", "panic: empty separator\n")
    expect(["oom"], 101, "", "panic: out of memory\n", contains=asan)
    if kind == "wasm":
        expect(["oom2"], 101, "", "panic: out of memory\n")
    expect(["exit", "3"], 3, "bye\n", "")
    expect(["exit", "0"], 0, "bye\n", "")
    expect(["deep", "2000"], 0, "depth 2000\n", "")
    if kind == "posix" and not asan:
        expect(["deep", "600000"], 0, "depth 600000\n", "")
    if debug:
        expect(["leak"], 0 if not asan else 1, "", "leak: 2 objects still alive (reference cycle? use `weak`)\n", contains=True)
    if kind != "windows" or layer:  # wine 9 leaves no room for what the C library does first
        expect(["deep", "2000000000"], 101, "depth ", OVERFLOW, contains=asan)
    if kind == "windows":
        expect(["deep", "2000000000", "as Windows"], 101, "depth ", OVERFLOW)
    if kind == "posix":
        with open("/dev/full", "w") as full:
            r = subprocess.run(cmd + ["many"], stdout=full, stderr=subprocess.PIPE)
        if r.returncode != 1 or b"cannot write" not in r.stderr:
            bad(name, f"/dev/full: exit {r.returncode} {r.stderr!r}")
    if kind in ("posix", "wasm"):
        r = subprocess.run(["bash", "-c", '"$@" many | head -c 10', "x"] + cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        if len(r.stdout) != 10 or r.stderr:
            bad(name, f"closed pipe: {r.stdout!r} {r.stderr!r}")
        # a terminal shows every line at once
        master, slave = pty.openpty()
        p = subprocess.Popen(cmd + ["tty"], stdout=slave)
        os.close(slave)
        first = os.read(master, 100)
        t1 = time.time()
        second = os.read(master, 100)
        if first != b"first\r\n" or second != b"second\r\n" or time.time() - t1 < 0.2:
            bad(name, f"terminal: {first!r} {second!r}")
        p.wait()
        os.close(master)
    print(f"{'ok    ' if failures == before else 'FAILED'} {name}: {summary} ({time.time() - t0:.1f} s)")


compilers = [c for c in ("gcc", "clang") if shutil.which(c)] or ["cc"]
if opt.quick:
    compilers = compilers[:1]
SAN = ["-g", "-O1", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined", "-fno-omit-frame-pointer"]
UB = ["-g", "-O2", "-fsanitize=undefined", "-fno-sanitize-recover=undefined"]
configs = [
    ("asan", SAN + ["-DWR_LIBC_MALLOC", "-DWR_DEBUG"], True, True),
    ("O2", ["-O2"], False, False),
    ("O0 debug", ["-O0", "-DWR_DEBUG"], True, False),
    ("O2 fwrapv lto-like", ["-O3", "-fwrapv", "-DWR_TEST_FMOD"], False, False),
    ("ubsan debug", UB + ["-DWR_DEBUG"], True, False),
    ("ubsan, simulated wasm heap", UB + ["-DWR_DEBUG", "-DWR_TEST_HEAP"], True, False),
]
for cc in compilers:
    for label, flags, debug, asan in configs:
        exe = os.path.join(tmp, f"test_{cc}_{label.split(',')[0].replace(' ', '_')}")
        if compile(f"{cc} {label}", [cc, *WARN, *flags, src, "-o", exe, "-lm"]):
            check_program(f"{cc} {label}", [exe], "posix", debug, asan)

# The first start of wine creates files and prints about it.
if shutil.which("wine"):
    subprocess.run(["wine", "cmd", "/c", "exit"], env={k: v for k, v in os.environ.items() if k != "TMPDIR"},
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

# Programs made without a C compiler run on kilat_sys.h instead of libc.
LAYER = ["-O2", "-fwrapv", "-msse4.1", "-fno-pie", "-fno-stack-protector", "-fcf-protection=none", "-U_FORTIFY_SOURCE",
         "-static", "-nostdlib", "-include", os.path.join(here, "..", "kilat_sys.h")]
has_layer = sys.platform == "linux" and platform.machine() == "x86_64"

# Those for Windows run on kilat_win.h. The same C compiler makes them, and elf2pe.py puts a program for Windows around
# what comes out.
has_windows = has_layer and shutil.which("wine")
WINDOWS = ["-std=gnu11", "-O2", "-fwrapv", "-msse4.1", "-fno-pie", "-fno-stack-protector", "-fcf-protection=none",
           "-U_FORTIFY_SOURCE", "-fstack-clash-protection", "-mno-red-zone", "-fshort-wchar", "-Wno-format", "-static",
           "-nostdlib", "-nostdinc", "-DWRK_WINDOWS", "-D_WIN32", "-U__linux__", "-U__linux", "-Ulinux",
           "-U__gnu_linux__", "-U__unix__", "-U__unix", "-Uunix", "-I", os.path.join(here, "..", "windows"),
           "-ffunction-sections", "-Wl,--gc-sections", "-Wl,-u,wrk_import_names,-u,wrk_import_table",
           "-Wl,-z,noseparate-code", "-Wl,-z,norelro"]
WIN_LAYER = ["-include", os.path.join(here, "..", "kilat_win.h")]


def compile_windows(name, cc, flags, source, exe):
    r = subprocess.run([cc, "-print-resource-dir"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    if r.returncode == 0:  # clang
        headers = os.path.join(r.stdout.strip(), "include")
    else:
        headers = subprocess.run([cc, "-print-file-name=include"], stdout=subprocess.PIPE, text=True).stdout.strip()
    base = ["-no-pie", "-Wl,-Ttext-segment=0x401000"]
    if r.returncode == 0 and shutil.which("ld.lld"):
        base = ["-fuse-ld=lld", "-Wl,--image-base=0x401000"]
    if not compile(name, [cc, *flags, *WINDOWS, *base, "-isystem", headers, source, "-o", exe + ".elf"]):
        return False
    with open(exe + ".elf", "rb") as f:
        image = elf2pe.convert(f.read())
    with open(exe, "wb") as f:
        f.write(image)
    return True


for cc in compilers if has_layer else []:
    name = f"{cc} without libc"
    exe = os.path.join(tmp, f"test_{cc}_layer")
    if compile(name, [cc, *WARN, *LAYER, src, "-o", exe]):
        check_program(name, [exe], "posix")
    # The same calls have to give the same results as with libc.
    name = f"{cc} functions of libc"
    outputs = []
    for label, flags in [("libc", ["-O1"]), ("own", LAYER)]:
        exe = os.path.join(tmp, f"sys_{cc}_{label}")
        d = os.path.join(tmp, "sys", label)
        shutil.rmtree(d, ignore_errors=True)
        os.makedirs(d)
        if compile(name, [cc, "-std=gnu11", "-w", *flags, os.path.join(here, "test_sys.c"), "-o", exe]):
            r = run([exe, "one", "two words"], cwd=d)
            outputs.append((r.returncode, (r.stdout + r.stderr).decode(errors="replace").splitlines()))
    if len(outputs) == 2:
        (code, libc), (own_code, own) = outputs
        differ = [f"{x!r}, but {y!r}" for x, y in itertools.zip_longest(libc, own) if x != y]
        if code != 5 or own_code != 5 or differ or any("WRONG" in line for line in own):
            bad(name, f"exit {code}, {own_code}\n" + "\n".join(differ[:20]))
        else:
            print(f"ok     {name}: {len(own)} results")
    if not has_windows:
        continue
    name = f"{cc} for Windows (wine)"
    exe = os.path.join(tmp, f"test_{cc}_layer.exe")
    if compile_windows(name, cc, WARN + WIN_LAYER, src, exe):
        check_program(name, ["wine", exe], "windows", layer=True)
    name = f"{cc} functions of libc for Windows (wine)"
    exe = os.path.join(tmp, f"sys_{cc}.exe")
    if compile_windows(name, cc, ["-std=gnu11", "-w"] + WIN_LAYER, os.path.join(here, "test_sys.c"), exe):
        r = run(["wine", exe, "one", "two words"])
        lines = (r.stdout + r.stderr).decode(errors="replace").splitlines()
        same = outputs[0][1][:outputs[0][1].index("system:  0")] if outputs else []
        differ = [f"{x!r}, but {y!r}" for x, y in zip(same, lines) if x != y]
        if r.returncode != 5 or len(lines) <= len(same) or differ or any("WRONG" in line for line in lines):
            bad(name, f"exit {r.returncode}\n" + "\n".join(differ[:20] or lines[-20:]))
        else:
            print(f"ok     {name}: {len(lines)} results")

# The containers of programs made without a C compiler against those of generated C code. (wear_obj.h compares
# unsigned numbers with 0 for some types, which -Wextra does not like.)
CHECKS = ["-O1", "-DWRK_CHECKED", "-DWR_DEBUG", "-DWR_LIBC_MALLOC",
          "-Wl,--wrap=malloc,--wrap=calloc,--wrap=realloc,--wrap=free"]
for cc in compilers:
    variants = [("asan", SAN + ["-DWR_LIBC_MALLOC", "-DWR_DEBUG"]), ("O2", ["-O2"]), ("O3 fwrapv", ["-O3", "-fwrapv"]),
                ("ubsan debug", UB + ["-O1", "-DWR_DEBUG"])]
    if has_layer:
        variants += [("checked", CHECKS), ("without libc", LAYER)]
    if has_windows:
        variants += [("for Windows (wine)", None)]
    for label, flags in variants:
        t0 = time.time()
        name = f"{cc} kilat {label}"
        exe = os.path.join(tmp, f"kilat_{cc}_{label.replace(' ', '_')}")
        source, warn = os.path.join(here, "test_kilat.c"), WARN + ["-Wno-type-limits"]
        if flags:
            done = compile(name, [cc, *warn, *flags, source, "-o", exe, "-lm"])
        else:
            done = compile_windows(name, cc, warn, source, exe)
        if done:
            r = run([exe] if flags else ["wine", exe], env={"WR_TEST_TMP": tmp if flags else "Z:" + tmp})
            if r.returncode or not r.stdout.endswith(b" 0 failed\n") or r.stderr:
                e = r.stderr.decode(errors="replace")[:3000]
                bad(name, f"exit {r.returncode}\n{r.stdout.decode(errors='replace')}\n{e}")
            else:
                print(f"ok     {name}: {r.stdout.decode().strip()} ({time.time() - t0:.1f} s)")

WASM = ["clang", "--target=wasm32", "-DWR_WASM", "-nostdlib", "-ffreestanding", *WARN, "-Wl,--no-entry",
        "-Wl,--stack-first", "-Wl,-z,stack-size=1048576", "-Wl,--export-memory", "-Wl,--export=__stack_pointer"]
engines = [e for e in ("node", "bun", "deno") if shutil.which(e)]
if not opt.quick and shutil.which("clang") and engines:
    for label, flags, debug in [("O2 bulk-memory", ["-O2", "-mbulk-memory"], False), ("O3 simd", ["-O3", "-mbulk-memory", "-msimd128"], False),
                                ("Os debug", ["-Os", "-DWR_DEBUG"], True), ("O0", ["-O0"], False)]:
        out = os.path.join(tmp, "test.wasm")
        if compile(f"wasm {label}", WASM + flags + [src, "-o", out]):
            for engine in engines:
                prefix = [engine] + (["run", "-A"] if engine == "deno" else []) + [os.path.join(here, "node_harness.mjs"), out]
                check_program(f"wasm {label} {engine}", prefix, "wasm", debug)

if not opt.quick and shutil.which("clang") and shutil.which("node"):
    out = os.path.join(tmp, "glue_test.wasm")
    if compile("glue", WASM + ["-O2", "-mbulk-memory", os.path.join(here, "glue_test.c"), "-o", out]):
        r = run(["node", "--expose-gc", os.path.join(here, "glue_test.mjs"), out])
        if r.returncode:
            bad("glue", (r.stdout + r.stderr).decode(errors="replace"))
        else:
            print("ok     wasm loader with imports, exports, callbacks")

mingw = shutil.which("x86_64-w64-mingw32-gcc")
if mingw and shutil.which("wine"):
    for label, flags, debug in [("O2", ["-O2"], False), ("debug", ["-O1", "-DWR_DEBUG", "-DWR_LIBC_MALLOC"], True)]:
        exe = os.path.join(tmp, f"test_{label}.exe")
        if compile(f"mingw {label}", [mingw, *WARN, *flags, src, "-o", exe, "-lm", "-Wl,--stack,67108864"]):
            check_program(f"mingw {label} (wine)", ["wine", exe], "windows", debug)

if opt.zig:
    zig = opt.zig.split() + ["cc"]
    for target in ("x86_64-windows-gnu", "aarch64-windows-gnu", "x86_64-macos", "aarch64-macos", "aarch64-linux-musl",
                   "x86_64-linux-musl", "x86-linux-musl"):
        exe = os.path.join(tmp, f"test-{target}" + (".exe" if "windows" in target else ""))
        extra = ["-Wl,--stack,67108864"] if "windows" in target else []
        if not compile(target, zig + ["-target", target, *WARN, "-O2", src, "-o", exe, "-lm", *extra]):
            continue
        if target == "x86_64-windows-gnu" and shutil.which("wine"):
            check_program(target + " (wine)", ["wine", exe], "windows")
        elif target in ("x86_64-linux-musl", "x86-linux-musl"):
            check_program(target, [exe], "posix")
        else:
            print(f"ok     {target}: compiles")
if not opt.keep:
    shutil.rmtree(tmp, ignore_errors=True)
print("all passed" if not failures else f"{failures} failures")
sys.exit(1 if failures else 0)
