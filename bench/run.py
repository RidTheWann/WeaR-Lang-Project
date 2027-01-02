#!/usr/bin/env python3
"""Builds and times the benchmark programs and prints a Markdown table.

    python3 bench/run.py [--langs wear,quick,cpp,rust,wasm,wearjs,js,python] [--runs 5] [--cpu] [names...]

Every program does the same work with the same algorithm; the outputs are compared. Reported is the
fastest of N runs in seconds, wall clock, process start included, and the peak memory. The programs
run one after another so that they do not disturb each other.
"""
import argparse, os, pathlib, re, shutil, subprocess, sys, tempfile, time

ROOT = pathlib.Path(__file__).resolve().parent
ALL = ["nbody", "spectral", "sieve", "matmul", "trees", "dict", "strings", "particles"]
WEAR = os.environ.get("WEAR") or shutil.which("wear") or str(ROOT.parent / "target/release/wear")
LABEL = {"wear": "WeaR --release", "quick": "WeaR", "cpp": "C++ -O2", "cpp3": "C++ -O3", "rust": "Rust -O3", "wasm": "WeaR wasm", "wearjs": "WeaR JS",
         "js": "JavaScript", "python": "Python"}

def build(name, lang, out):
    src = ROOT / name / name
    exe = out / f"{name}.{lang}"
    if lang == "wear": cmd = [WEAR, "build", f"{src}.wr", "--release", "-o", str(exe)]
    elif lang == "quick": cmd = [WEAR, "build", f"{src}.wr", "-o", str(exe)]
    elif lang == "wasm": cmd = [WEAR, "build", f"{src}.wr", "--target", "wasm", "-o", f"{exe}.mjs"]
    elif lang == "wearjs": cmd = [WEAR, "build", f"{src}.wr", "--target", "js", "-o", f"{exe}.mjs"]
    elif lang == "cpp": cmd = ["clang++", "-O2", "-std=c++17", f"{src}.cpp", "-o", str(exe)]
    elif lang == "cpp3": cmd = ["clang++", "-O3", "-std=c++17", f"{src}.cpp", "-o", str(exe)]
    elif lang == "rust": cmd = ["rustc", "-C", "opt-level=3", "-A", "warnings", f"{src}.rs", "-o", str(exe)]
    elif lang == "js": return ["node", f"{src}.js"], None
    elif lang == "python": return ["python3", f"{src}.py"], None
    t = time.perf_counter()
    r = subprocess.run(cmd, capture_output=True, text=True)
    if r.returncode: raise RuntimeError(f"{' '.join(cmd)}\n{r.stdout}{r.stderr}")
    t = time.perf_counter() - t
    if lang == "wearjs": return ["node", f"{exe}.mjs"], t
    if lang == "wasm": return ["node", "--no-liftoff", f"{exe}.mjs"], t  # like `wear run --target wasm`
    return [str(exe)], t

def run(cmd, runs, cpu):
    best, peak, text = None, 0, ""
    for _ in range(runs):
        with tempfile.TemporaryFile() as f:
            t = time.perf_counter()
            pid = os.posix_spawnp(cmd[0], cmd, os.environ, file_actions=[(os.POSIX_SPAWN_DUP2, f.fileno(), 1)])
            _, status, usage = os.wait4(pid, 0)
            dt = usage.ru_utime + usage.ru_stime if cpu else time.perf_counter() - t
            f.seek(0); text = f.read().decode()
        if status: raise RuntimeError(f"{cmd} failed with status {status}")
        best = dt if best is None else min(best, dt)
        peak = max(peak, usage.ru_maxrss)
    return best, peak / 1024, text

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--langs", default="wear,quick,cpp,rust,wasm,wearjs,js,python")
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--cpu", action="store_true", help="CPU time of all threads instead of wall clock, for a busy machine")
    ap.add_argument("names", nargs="*", default=ALL)
    a = ap.parse_args()
    langs = a.langs.split(",")
    print("| program | " + " | ".join(LABEL[l] for l in langs) + " |")
    print("|---|" + "---:|" * len(langs))
    with tempfile.TemporaryDirectory() as tmp:
        for name in a.names or ALL:
            row, expect = [], None
            for lang in langs:
                try:
                    cmd, built = build(name, lang, pathlib.Path(tmp))
                    best, mem, text = run(cmd, 1 if lang == "python" else a.runs, a.cpu)
                    note = ""
                    if expect is None: expect = text
                    elif text != expect: note = " ⚠ output differs"
                    row.append(f"{best:.3f} s, {mem:.0f} MB{note}")
                    print(f"  {name} {lang}: {best:.3f} s, {mem:.0f} MB" + (f", build {built:.2f} s" if built else "") + note, file=sys.stderr)
                except (RuntimeError, OSError) as e:
                    print(f"  {name} {lang}: {e}", file=sys.stderr)
                    row.append("—")
            print(f"| {name} | " + " | ".join(row) + " |", flush=True)

main()
