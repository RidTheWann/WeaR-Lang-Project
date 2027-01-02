#!/usr/bin/env python3
"""Measures how long the WeaR compiler and the Go compiler take for the same programs, and prints a Markdown table.

    python3 bench/compile.py [--runs 9] [--sizes 0,20,200,1000] [--langs wear,go] [--keep DIR]

Every program exists in both languages, line by line the same: N groups of a struct with a method and functions
with loops, lists, maps and text. Size 0 is "hello world". Measured is the wall clock time of the whole command:

    edit build   `wear build` / `go build` after a line of the program was changed
    edit run     `wear run` / `go run` after a line was changed, the run of the program included
    run again    `wear run` / `go run` of an unchanged program
    first build  the same as "edit build", but nothing was ever compiled on this machine (empty caches)

The table shows the median. The commands take turns, so that a slow moment of the machine hits both languages.
"""
import argparse, os, pathlib, shutil, statistics, subprocess, sys, tempfile, time

ROOT = pathlib.Path(__file__).resolve().parent
WEAR = os.environ.get("WEAR") or shutil.which("wear") or str(ROOT.parent / "target/release/wear")

WEAR_GROUP = '''struct Item@:
    name: str
    price: float
    qty: int

    def cost(self) -> float:
        return self.price * self.qty

def make@(n: int) -> list[Item@]:
    var out: list[Item@] = []
    for k in range(n):
        out.append(Item@(f"item{k}", k * 1.5, k % 7))
    return out

def total@(items: list[Item@]) -> float:
    var sum = 0.0
    for it in items:
        if it.qty > #:
            sum += it.cost()
        else:
            sum -= 0.5
    return sum

def count@(text: str) -> dict[str, int]:
    var seen: dict[str, int] = {}
    for word in text.split(" "):
        seen[word] = seen.get(word, 0) + 1
    return seen

def work@(a: int, b: int) -> int:
    var x = a
    var y = b
    while y != 0:
        t = x % y
        x = y
        y = t
    for k in range(10):
        if k % 2 == 0:
            x += k * @
        elif k % 3 == 0:
            x -= k
        else:
            x = x ^ k
    return x
'''

GO_GROUP = '''type Item@ struct {
	name  string
	price float64
	qty   int
}

func (s Item@) cost() float64 {
	return s.price * float64(s.qty)
}

func make@(n int) []Item@ {
	out := []Item@{}
	for k := 0; k < n; k++ {
		out = append(out, Item@{fmt.Sprintf("item%d", k), float64(k) * 1.5, k % 7})
	}
	return out
}

func total@(items []Item@) float64 {
	sum := 0.0
	for _, it := range items {
		if it.qty > # {
			sum += it.cost()
		} else {
			sum -= 0.5
		}
	}
	return sum
}

func count@(text string) map[string]int {
	seen := map[string]int{}
	for _, word := range strings.Split(text, " ") {
		seen[word]++
	}
	return seen
}

func work@(a int, b int) int {
	x := a
	y := b
	for y != 0 {
		t := x % y
		x = y
		y = t
	}
	for k := 0; k < 10; k++ {
		if k%2 == 0 {
			x += k * @
		} else if k%3 == 0 {
			x -= k
		} else {
			x = x ^ k
		}
	}
	return x
}
'''

def program(lang, size, edit):
    """The text of the program; `edit` is a number that the last line prints."""
    if lang == "wear":
        if not size: return f'print("hello world", {edit})\n'
        groups = [WEAR_GROUP.replace("@", str(i)).replace("#", str(i % 5)) for i in range(size)]
        calls = [f'sum += total{i}(make{i}({i % 9 + 1}))\nwhole += work{i}({i + 12}, {i % 11 + 3}) + len(count{i}("a b a c"))' for i in range(size)]
        return "\n".join(groups) + "\nvar sum = 0.0\nvar whole = 0\n" + "\n".join(calls) + f"\nprint(int(sum), whole, {edit})\n"
    if not size: return f'package main\n\nimport "fmt"\n\nfunc main() {{\n\tfmt.Println("hello world", {edit})\n}}\n'
    groups = [GO_GROUP.replace("@", str(i)).replace("#", str(i % 5)) for i in range(size)]
    calls = [f'\tsum += total{i}(make{i}({i % 9 + 1}))\n\twhole += work{i}({i + 12}, {i % 11 + 3}) + len(count{i}("a b a c"))' for i in range(size)]
    return ('package main\n\nimport (\n\t"fmt"\n\t"strings"\n)\n\n' + "\n".join(groups)
            + "\nfunc main() {\n\tsum := 0.0\n\twhole := 0\n" + "\n".join(calls) + f"\n\tfmt.Println(int(sum), whole, {edit})\n}}\n")

class Side:
    """One language with its own caches and its own copy of the program."""
    def __init__(self, lang, size, work):
        self.lang, self.size = lang, size
        self.dir = work / f"{lang}{size}"
        self.dir.mkdir()
        self.cache = self.dir / "cache"
        self.out = self.dir / "program"
        if lang == "wear":
            self.src = self.dir / "main.wr"
            self.env = {**os.environ, "XDG_CACHE_HOME": str(self.cache)}
            self.build, self.run = [WEAR, "build", "main.wr", "-o", str(self.out)], [WEAR, "run", "main.wr"]
        else:
            self.src = self.dir / "main.go"
            (self.dir / "go.mod").write_text("module measured\n\ngo 1.21\n")
            self.env = {**os.environ, "GOCACHE": str(self.cache), "GOFLAGS": "-mod=mod", "GOTOOLCHAIN": "local"}
            self.build, self.run = ["go", "build", "-o", str(self.out), "."], ["go", "run", "."]
        self.edit = 0
        self.times = {}

    def change(self):
        self.edit += 1
        self.src.write_text(program(self.lang, self.size, self.edit))

    def measure(self, name, cmd, shows_edit):
        begin = time.perf_counter()
        r = subprocess.run(cmd, cwd=self.dir, env=self.env, capture_output=True, text=True)
        took = time.perf_counter() - begin
        if r.returncode: raise SystemExit(f"{' '.join(cmd)} failed\n{r.stdout}{r.stderr}")
        text = r.stdout
        if not shows_edit: text = subprocess.run([str(self.out)], capture_output=True, text=True).stdout
        if text.split()[-1] != str(self.edit): raise SystemExit(f"{self.lang}: the program is not the edited one: {text}")
        self.times.setdefault(name, []).append(took * 1000)
        return " ".join(text.split()[:-1])

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--runs", type=int, default=9)
    ap.add_argument("--sizes", default="0,20,200,1000")
    ap.add_argument("--langs", default="wear,go")
    ap.add_argument("--first", type=int, default=1, help="how often to measure with empty caches (0: not at all)")
    a = ap.parse_args()
    langs = a.langs.split(",")
    steps = ["edit build", "edit run", "run again", "first build"]
    print("| program | lines | | " + " | ".join(steps) + " | program size |")
    print("|---|---:|---|" + "---:|" * (len(steps) + 1))
    with tempfile.TemporaryDirectory() as tmp:
        for size in map(int, a.sizes.split(",")):
            sides = [Side(lang, size, pathlib.Path(tmp)) for lang in langs]
            for side in sides:
                for _ in range(a.first):
                    shutil.rmtree(side.cache, ignore_errors=True)
                    side.change()
                    side.measure("first build", side.build, False)
                side.change(); side.measure("warm", side.run, True)
            for _ in range(a.runs):
                shown = set()
                for side in sides:
                    side.change()
                    shown.add(side.measure("edit build", side.build, False))
                    side.change()
                    side.measure("edit run", side.run, True)
                    side.measure("run again", side.run, True)
                if len(shown) != 1: raise SystemExit(f"the programs differ: {shown}")
            for side in sides:
                lines = side.src.read_text().count("\n")
                row = [f"{statistics.median(side.times[s]):.1f} ms" if s in side.times else "–" for s in steps]
                name = f"{size} groups" if size else "hello world"
                kb = side.out.stat().st_size / 1000
                print(f"| {name} | {lines} | {'WeaR' if side.lang == 'wear' else 'Go'} | " + " | ".join(row) + f" | {kb:.0f} kB |", flush=True)

main()
