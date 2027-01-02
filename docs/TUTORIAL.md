# Learn WeaR

WeaR is a statically typed language that reads like Python, compiles to native programs, and also runs in the browser.
Keywords can be English, Indonesian or a mix; more languages can be enabled per file.

Follow a **Try in the playground** link and press **Run**. Compare the result with the example output, then edit the code.
The browser saves each lesson separately. Use the local compiler for examples that need files or destructors.

## 1. First program

Save as `hello.wr`, then `wear run hello.wr`.

```wear
name = "Ada"
print("Hello, " + name + "!")
print(f"{name} has {len(name)} letters, pi is about {3.14159:.2f}")
```
```output
Hello, Ada!
Ada has 3 letters, pi is about 3.14
```

[Try in the playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=en-hello "First program")

## 2. Values, control flow, functions

Types are inferred and checked before the program runs. `/` always gives a float, `//` (or `div`) divides and rounds down, `#` starts a comment.

```wear
def fizzbuzz(n: int) -> str:
    if n % 15 == 0: return "FizzBuzz"
    if n % 3 == 0: return "Fizz"
    if n % 5 == 0: return "Buzz"
    return str(n)

print(", ".join([fizzbuzz(i) for i in range(1, 16)]))
print(7 / 2, 7 // 2, -7 % 3)

var total = 0
for i, x in enumerate([10, 20, 30]):
    total += i * x
print(total)
```
```output
1, 2, Fizz, 4, Buzz, Fizz, 7, 8, Fizz, Buzz, 11, Fizz, 13, 14, FizzBuzz
3.5 3 2
80
```

[Try in the playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=en-fizzbuzz "FizzBuzz")

Braces work too, so `if (x > 0) { ... }` is as good as an indented block.

## 3. Generic without ceremony

A function whose parameters have no types is compiled once for each combination of types it is called with.

```wear
def largest(items):
    var best = items[0]
    for x in items:
        if x > best: best = x
    return best

print(largest([3, 9, 4]), largest([2.5, 1.5]), largest(["pear", "fig"]))

class Stack[T]:
    items: list[T] = []
    def push(self, x: T): self.items.append(x)
    def pop(self) -> T?: return self.items.pop() if self.items else none

s = Stack[int]()
s.push(1)
s.push(2)
print(s.pop(), s.pop(), s.pop())
```
```output
9 2.5 pear
2 1 none
```

[Try in the playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=en-generics "Generic functions")

## 4. No null errors

`T?` is a value or `none`. The compiler warns where you use one without a check; `wear run --strict` refuses the program.

```wear
ages = {"Ada": 36}

def describe(name: str) -> str:
    age = ages.get(name)
    if age is none:
        return f"{name}: unknown"
    return f"{name}: {age + 1} next year"

print(describe("Ada"))
print(describe("Bob"))
print(ages.get("Bob") ?? 0)
```
```output
Ada: 37 next year
Bob: unknown
0
```

[Try in the playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=en-optionals "Optional values")

One check is enough: `if`, `while`, `assert`, `and` and an early `return` count, also for fields such as `node.next`.
A variable that starts with `None` becomes a `T?` by itself, and a list may hold objects of different subclasses.

```wear
class Shape:
    def area(self): raise NotImplementedError
class Square(Shape):
    def __init__(self, side): self.side = side
    def area(self): return self.side ** 2
class Circle(Shape):
    def __init__(self, r): self.r = r
    def area(self): return 3 * self.r ** 2

def biggest(shapes):
    best = None
    for s in shapes:
        if best is None or s.area() > best.area(): best = s
    return best

winner = biggest([Square(3), Circle(2), Square(1)])
if winner is not None: print(type(winner).__name__, winner.area())
if isinstance(winner, Circle): print("radius", winner.r)
print(biggest([]) is None)
```
```output
Circle 12
radius 2
true
```

[Try in the playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=en-shapes "Comparing shapes")

## 5. Structs, classes, enums

A `struct` is a value stored inline, a `class` is a shared object with inheritance, an `enum` can carry data.

```wear
struct Vec2:
    x: float = 0
    y: float = 0
    def __add__(self, o: Vec2): return Vec2(self.x + o.x, self.y + o.y)

enum Expr:
    Num(value: float)
    Add(left: Expr, right: Expr)
    Mul(left: Expr, right: Expr)

def eval(e: Expr) -> float:
    match e:
        case Num(v): return v
        case Add(a, b): return eval(a) + eval(b)
        case Mul(a, b): return eval(a) * eval(b)

class Animal:
    name: str
    def sound(self) -> str: return "..."

class Dog(Animal):
    def sound(self): return "woof"

print(Vec2(1, 2) + Vec2(0.5, 0.5))
print(eval(Add(Num(2), Mul(Num(3), Num(4)))))
for a in [Animal("Fish"), Dog("Rex")]:
    print(a.name, a.sound())
```
```output
Vec2(x=1.5, y=2.5)
14.0
Fish ...
Rex woof
```

[Try in the playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=en-types "Structs, classes and enums")

Leave out a case in `match` and the compiler tells you which one.

## 6. Errors

```wear
def parse_age(text: str) -> int:
    n = int(text)
    if n < 0: raise ValueError("age cannot be negative")
    return n

for text in ["42", "-1", "abc"]:
    try:
        print(parse_age(text))
    except ValueError as e:
        print("bad value:", e)
```
```output
42
bad value: age cannot be negative
bad value: invalid literal for int() with base 10: 'abc'
```

[Try in the playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=en-errors "Handling errors")

An index out of range or a missing key can be caught too, with `except IndexError` and `except KeyError`. When nobody catches it, the program stops with the file and line.

## 7. Memory

There is no garbage collector and nothing to free. The compiler releases each value right after its last use, so there are no pauses.
Two objects that point at each other need one `weak` direction: `self.prev: weak Node? = None`, or `self.prev: "weak Node?" = None` in a file that Python runs too.
An object that stores its own method, `self.actions = {"add": self.add}`, points at itself: make such a dict in the method that uses it. `wear run --debug` reports what leaks.

```wear
class File:
    name: str
    def __del__(self): print("closed", self.name)

def work():
    f = File("a.txt")
    print("using", f.name)

work()
print("after work")
```
```output
using a.txt
closed a.txt
after work
```

## 8. Coming from Python

Much of Python works as it is: generators, decorators such as `@cache` and `@dataclass`, `Enum`, `NamedTuple`, `*args`, unpacking, `:=`,
properties, several base classes, `class Settings(dict)`, `__getattr__`, `with`, `%` formatting, and `itertools`, `functools`, `collections`, `heapq`, `datetime`, `re`, `json`, `csv`, `argparse`,
`logging`, `unittest` from the library.

```wear
from contextlib import contextmanager
from dataclasses import dataclass
from enum import Enum
from functools import cache
from itertools import islice

@dataclass
class Task:
    title: str
    done: bool = False

def countdown(n):
    while n > 0:
        yield n
        n -= 1

def naturals():
    n = 0
    while True:
        yield n
        n += 1

class Status(Enum):
    OPEN = "open"
    DONE = "done"

@contextmanager
def tag(name):
    print(f"<{name}>")
    yield name.upper()
    print(f"</{name}>")

@cache
def fib(n): return n if n < 2 else fib(n - 1) + fib(n - 2)

def join(*parts, sep="-"): return sep.join(parts)

tasks = [Task("write"), Task("test", True)]
print([t.title for t in tasks if not t.done])
print(list(countdown(3)), sum(x * x for x in islice(naturals(), 5)))
print(fib(70), join("a", "b", "c"), join(*["x", "y"], sep="+"))
first, *rest = sorted({"b": 2, "a": 1}.items())
print(first, rest, "%s=%05.1f" % ("pi", 3.14159))
if (n := len(rest)) == 1: print("one more:", n)
with tag("b") as big: print(big, Status("done"), [s.value for s in Status])
```
```output
['write']
[3, 2, 1] 30
190392490709135 a-b-c x+y
('a', 1) [('b', 2)] pi=003.1
one more: 1
<b>
B Status.DONE ['open', 'done']
</b>
```

[Try in the playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=en-python "Coming from Python")

What is different:

| In Python | In WeaR |
|---|---|
| Anything can be `None` | Only `T?` can be none. Without a check the compiler warns, and the program raises the `TypeError` or `AttributeError` of Python if it is none; with `--strict` the check is a must. `node.left!` says "I know it is there". |
| A list holds anything | The same: numbers, text, `None`, lists, dicts, sets, objects and functions mix. The compiler warns, because mistakes show only when the program runs, and such values are slower. A declared `list[int]` stays one. |
| A variable can hold anything | `n = int(n)` is fine: from there on `n` is a number. `n = "a"`, then `if ok: n = 1`, then `print(n)` works too, with a warning: `n` holds values of any kind, slower and tested when the program runs. |
| `xs[99]` and `d["x"]` raise an exception | The same inside a `try` that can catch it. Elsewhere they stop the program with file and line; no other code can catch that. |
| Integers grow without limit | 64 bits. `wear run --debug` reports an overflow. |
| `True` and `None` in the output | `true` and `none`; programs may use both spellings. |
| `eval` | Not available: the program is compiled before it runs. `getattr(p, name)`, `setattr`, `hasattr`, `vars(p)` and `dir(p)` do work with names that the program makes up. |
| `pip install`, packages from PyPI | `wear add owner/repo` gets WeaR packages from git, see [PACKAGES.md](PACKAGES.md); Python's are not available. `extern` functions call C or JavaScript, see the [specification](spec/LANGUAGE.md). |

## 9. Waiting for several things at once

`async def`, `await` and the module `asyncio` work as in Python, in native programs, in Node and on web pages. While one task
waits, the others go on:

```wear
import asyncio

async def cook(dish, minutes):
    await asyncio.sleep(minutes / 200)
    print(dish, "is ready")
    return minutes

async def main():
    times = await asyncio.gather(cook("soup", 30), cook("rice", 10), cook("tea", 1))
    print("all done:", max(times), "minutes instead of", sum(times))
    try:
        await asyncio.wait_for(cook("stew", 1000), timeout=0.01)
    except TimeoutError:
        print("the stew takes too long")

asyncio.run(main())
```
```output
tea is ready
rice is ready
soup is ready
all done: 30 minutes instead of 41
the stew takes too long
```

[Try in the playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=en-async "Async tasks")

`async with`, `async for`, queues, locks, task groups and cancelling are there, too. If you forget the `await` in front of `cook(...)`,
the compiler says so. `await asyncio.fetch(url)` asks a web server; on a page it does not block anything:

```wear
import asyncio, web

async def show(where):
    answer = await asyncio.fetch("prices.json")
    where.set_text(str(answer.json()["tea"]) if answer.ok else "no prices today")

box = web.create("p", "...")
web.body().add(box)
asyncio.run(show(box))
```

## 10. Files and JSON

A dictionary with values of several types holds JSON data, and what `json.load` gives works like the dictionaries, lists and
numbers in it. `**options` collects the named arguments that a function does not know, and `**settings` hands them on.

```wear
import json

config = {"name": "demo", "size": [640, 480], "title": None, "fast": True}
with open("config.json", "w") as f:
    json.dump(config, f, indent=2)

with open("config.json") as f:
    data = json.load(f)
width, height = data["size"]
print(data["name"], width * height, data["title"] is None, data.get("color", "red"))
for key, value in data.items():
    print(f"{key:>5}: {value}")

def connect(host, port=80, **options):
    print(host, port, options)

settings = {"timeout": 3, "retries": 2}
connect("example.org", **settings)

try:
    print(data["nothing"])
except KeyError as e:
    print("missing:", e)
```
```output
demo 307200 true red
 name: demo
 size: [640, 480]
title: none
 fast: true
example.org 80 {'timeout': 3, 'retries': 2}
missing: 'nothing'
```

## 11. All the cores

A program has one thread. Heavy work is shared between processes, with the names Python has for it:

```wear
from concurrent.futures import ProcessPoolExecutor

def count_primes(start: int, stop: int) -> int:
    n = 0
    for x in range(max(start, 2), stop):
        if all(x % d != 0 for d in range(2, int(x ** 0.5) + 1)):
            n += 1
    return n

if __name__ == "__main__":
    parts = range(0, 20_000, 1000)
    with ProcessPoolExecutor() as ex:
        counts = ex.map(count_primes, parts, [p + 1000 for p in parts])
        print(sum(counts))
```
```output
2262
```

[Try in the playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=en-primes "Counting primes")

`multiprocessing` has `Pool`, `Process`, `Queue` and `Pipe`. The processes share nothing: a task gets values and returns a value, and a global that it changes
is not changed in the program. Give tasks that take milliseconds or more, not single additions. On Windows, in the browser and in Node the same program runs, on one core.
`examples/v2/parallel.wr` measures how much faster several processes are.

## 12. Everywhere

With the latest compiler, try `wear new app`, then `cd app`. Run `wear check`, `wear run` or `wear build` there.
From the parent folder, `wear check app` checks the same `app/main.wr` and its imports.

| Command | Result |
|---|---|
| `wear run app.wr` | compile and run; `wear run app.wr -v x` gives `-v x` to the program |
| `wear build app.wr` | native program |
| `wear build app.wr --target web` | one HTML file |
| `wear build app.wr --target js` | JavaScript module for Node, Deno, Bun, browsers |
| `wear build app.wr --target wasm` | WebAssembly |
| `wear new app` | a project of its own, which other programs can also use as a package |
| `wear add owner/repo` | use a package from GitHub, another git address or a folder: [PACKAGES.md](PACKAGES.md) |
| `wear test` | run the tests of the project |

Games: `examples/v2/games/breakout.wr`. Web pages: `examples/v2/web/todo.wr`. Every function of the library: [LIBRARY.md](LIBRARY.md).
Full rules: [language specification](spec/LANGUAGE.md).

## 13. Pipes

`x |> f` is `f(x)`, and `x |> f(2)` is `f(x, 2)`: the steps stand in the order in which the value passes through them. `_` puts the value in another place.

```wear
words = "the quick brown fox jumps over the lazy dog".split()

words |> filter(w => len(w) > 3) |> map(w => w.title()) |> sorted |> ", ".join |> print

def percent(part: float, whole: float) -> str:
    return f"{100 * part / whole:.0f} %"

words |> set |> len |> percent(len(words)) |> print
9 |> percent(3, _) |> print
```
```output
Brown, Jumps, Lazy, Over, Quick
89 %
33 %
```

[Try in the playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=en-pipes "Pipes")

## 14. Tests

Tests stand beside the code they are for. `wear run` and `wear build` leave them out of the program.

```wear
def slug(title: str) -> str:
    return "-".join(title.lower().split())

test "spaces become hyphens":
    assert slug("Hello big World") == "hello-big-world"

test "nothing stays nothing":
    assert slug("  ") == ""

print(slug("My first page"))
```
```output
my-first-page
```

[Try in the playground](https://ridthewann.github.io/WeaR-Lang-Project/playground/?lesson=en-tests "Tests beside the code")

`wear test` builds and runs the tests of all files below the current folder, each in a process of its own, on all cores at once:

```
✓ slug.wr  2 tests, 0.9 ms

2 passed in 15 ms
```

If one fails, it shows what the program has printed, the condition, and the values that were compared. With `split(" ")` instead of `split()` in `slug`:

```
✗ slug.wr  2 tests, 0.4 ms
  ✗ nothing stays nothing
      my-first-page
      panic: assertion failed: slug("  ") == ""
        left:  '--'
        at slug.wr:8

1 passed, 1 failed in 12 ms
```

`wear test slug.wr spaces` runs the tests of a file whose names contain a word, `wear test --target native,js` runs them on both.
Functions called `test_...` and classes of `unittest` are found, too, also in other folders such as `tests`.
