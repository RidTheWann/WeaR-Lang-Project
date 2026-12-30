# WeaR 2 language specification

WeaR is a statically typed, compiled language that reads like Python. Types are inferred, functions
are specialised for the types they are called with, and memory is released deterministically
without a garbage collector. One semantic core serves every human-language dialect and every target
(native, WebAssembly, JavaScript).

This document is normative. When an implementation and this text disagree, one of them has a bug.

## 1. Source text

* UTF-8. A leading byte order mark is ignored. Line ends: `\n` or `\r\n`.
* Comments: `#` or `//` to the end of the line, `/* ... */` (may span lines, does not nest).
  `//` is always a comment, never a division. When a `//` comment follows code on the same line and
  its text is only a number (`x = 7 // 2`), the lexer warns: use `div`.
* Identifiers: a letter (any script) or `_`, then letters, digits, `_`.
* Numbers: `42`, `1_000_000`, `0xFF`, `0b1010`, `0o17`, `3.14`, `1e9`, `2.5e-3`, `.5`. `1.` is not a number.
* Strings: `"..."`, `'...'`, `"""..."""`, `'''...'''`; prefixes `r` (raw) and `f` (interpolated), also `rf`/`fr`.
  Escapes: `\n \t \r \0 \\ \" \' \a \b \f \v \xHH \uXXXX \UXXXXXXXX \u{H...}` and backslash-newline (joins lines).
  An unknown escape is an error. Adjacent literals are joined.
* f-strings: `f"{expr}"`, `f"{expr:spec}"`, `{{` and `}}`. `f"{x=}"` prints `x=<value>`, `!r` and `!s` choose `repr` and `str`. Expressions may contain
  string literals with either quote and nested brackets; a spec may contain `{...}` with values: `f"{x:>{width}}"`.

### 1.1 Blocks

A block follows its header in one of two forms. They can be mixed in one file.

```
if x > 0:            if (x > 0) {
    print(x)             print(x)
                     }
```

* **Indentation form**: `:` then a new line and a deeper indented block, or simple statements on the
  same line (`if x: return 1`). Every statement of a block starts in the same column. Tabs count as moving
  to the next multiple of 4. A dedent must return to a column of an enclosing block.
* **Brace form**: `{ ... }`. Indentation inside has no meaning (nested indentation blocks inside
  braces still use columns). `} else {`, `}` newline `else {` and `} lainnya jika (...) {` all work.
* A new line ends a statement, except inside `()`, `[]`, dict/set braces, after a trailing `\`, after a binary
  operator or comma that ends the line, and before a line that starts with `.name` (method chains).
  `;` also separates statements.

### 1.2 Dialects

Keywords come from data tables, one per human language, and map to canonical tokens. English and
Indonesian are always active, and may be mixed. A first line `#lang es` (or `# bahasa: es`, or the
`--lang` option) switches to English + the named dialect. Adding a language means adding a table, nothing else.

| canonical | English | Indonesian |
|---|---|---|
| def | `def` `function` `func` | `fungsi` |
| return | `return` | `kembalikan` `kembali` |
| if / elif / else | `if` / `elif` / `else` | `jika` / `tapi_jika` `jikalau` / `lainnya` |
| while / for / in | `while` / `for` / `in` | `selama` / `untuk` / `dalam` |
| break / continue / pass | `break` / `continue` / `pass` | `berhenti` / `lanjut` / `lewati` |
| and / or / not | `and` `&&` / `or` `\|\|` / `not` `!` (prefix) | `dan` / `atau` / `bukan` |
| true / false / none | `true` `True` / `false` `False` / `none` `None` `null` | `benar` / `salah` / `kosong` |
| var / const | `var` `let` / `const` | `ubah` / `tetap` |
| class / struct / enum | `class` / `struct` / `enum` | `kelas` / `struktur` / `pilihan` |
| self | `self` | `diri` |
| import / from / as | `import` / `from` / `as` | `impor` / `dari` / `sebagai` |
| try / except / finally / raise | `try` / `except` `catch` / `finally` / `raise` `throw` | `coba` / `tangkap` / `akhirnya` / `lempar` |
| match / case | `match` / `case` | `cocokkan` / `kasus` |
| lambda | `lambda` | `lambda` |
| is | `is` | `adalah` |
| del / assert / global | `del` / `assert` / `global` | `hapus` / `pastikan` / `global` |
| extern / export / extend / type / weak / fn | same words | `luar` / `ekspor` / `perluas` / `tipe` / `lemah` / `fn` |
| div | `div` | `div` |
| with / nonlocal | `with` / `nonlocal` | `dengan` / `nonlocal` |

Between two operands `bukan` means `is not`: `jika x bukan kosong:`. `else if` and `lainnya jika` equal `elif`. These are **soft** keywords, ordinary identifiers anywhere the
keyword reading does not fit: `match case type extern export extend weak struct enum global nonlocal with dengan fn div del assert
pass const ubah tetap pilihan struktur tipe luar ekspor perluas lemah hapus pastikan lewati kembali dalam dari
sebagai adalah jikalau lanjut` and `self`/`diri` outside methods. After `.` every word is a plain name.

Library names may also have localized aliases (`cetak` = `print`, `panjang` = `len`, ...; section 9). Those are
ordinary functions, not keywords.

## 2. Types

| type | meaning |
|---|---|
| `int` | 64-bit signed integer |
| `i8 i16 i32 u8 u16 u32 u64` | sized integers; `i64` = `int`, `byte` = `u8` |
| `float` | 64-bit IEEE float (`f64`); `f32` |
| `bool` | `true` / `false` |
| `str` | immutable Unicode text; length and indices count code points |
| `list[T]`, `dict[K, V]`, `set[T]` | growable collections, reference types; dict and set keep insertion order |
| `(A, B)` | tuple, immutable value |
| `T?` | optional: a `T` or `none`. `T??` is `T?` |
| `fn(A, B) -> R` | function value; `fn(A)` returns nothing |
| `class` | reference type, single inheritance, identity |
| `struct` | value type: assignment copies, no inheritance |
| `enum` | tagged union with optional payloads (immutable) |
| `weak C` | weak reference to a class instance |
| `ptr` | C pointer for FFI (native). `jsval`: JavaScript value (js, wasm) |

Aliases in annotations: `string` `teks` = `str`; `bulat` = `int`; `desimal` = `float`; `logika` = `bool`; `daftar` =
`list`; `kamus` = `dict`; `himpunan` = `set`; `i64`, `f64`, `byte`, `void`/`none` as a return type.

`T | None`, `None | T` and `Optional[T]` are `T?`; other unions are an error (define an enum). A type may stand in quotes: `next: "Node?"`.
`Callable[[A, B], R]` is `fn(A, B) -> R`. A parameter, result or variable annotated `Any`, `Callable` or `Callable[..., R]` counts as not annotated.

Dict keys and set elements must be hashable: int kinds, float, bool, str, enums, and tuples/structs of
hashable types, or a class/struct that defines `__hash__` and `__eq__`. Objects of a class without `__eq__` are hashed by identity.

### 2.1 Inference

* A variable gets the type of its first value. `x = []`, `{}` and `none` start with an open element type
  that the next uses fix (`x.append(1)`, passing it to a typed parameter, returning it). If nothing fixes it by the
  end of the function, that is an error that asks for an annotation.
* `{}` is an empty dict; `set()` an empty set; when the expected type is a set, `{}` is a set.
* Function parameters without a type make the function generic: it is compiled once for every
  combination of argument types it is called with, and is checked then. Return types are inferred when
  omitted. A recursive function whose return type cannot be found from the first `return` that is reached
  needs an annotation.
* Functions whose parameters all have types are checked even if nothing calls them. Others are only
  parsed and name-checked.
* An int **literal** adapts to the expected numeric type (`x: float = 1`, `b: u8 = 200`); out of range is an error.
* Implicit conversions, only where the expected type is known or in mixed arithmetic: `int` kinds to a wider int
  kind that can hold every value, any int to `float`/`f32`, `f32` to `float`, `T` to `T?`, subclass to base class,
  and a function whose parameter/return types match. Nothing else; there is no implicit narrowing.
* `x = 0` followed by `x += 0.5` in the same function: a variable whose first value is an int literal (or a sum
  of int literals) becomes `float` when a later assignment in its scope is a float. The same holds for lists of int literals
  that receive floats, for class fields initialised by literals inside the class, and for conditional
  expressions mixing both.
* A list literal with elements of different classes gets their nearest common base class; with `none` and `T` it is `list[T?]`; int and
  float mix to float. Otherwise mixed element types are an error.

### 2.2 Generics

`def first[T](xs: list[T]) -> T?`, `class Stack[T]:`, `struct Pair[A, B]:`, `enum Tree[T]:`. Type arguments are inferred
from the call (`Stack[int]()` is needed only when nothing else tells). Bodies are checked per instantiation.

## 3. Variables and scope

* `x = v` assigns to the visible local `x` or creates it. Such a variable belongs to the whole function, as in
  Python: it can be created in both branches of an `if` and used after. Reading it where some path did not
  assign it is a compile-time error ("`x` may not have a value here").
* `var x = v` (`let`) always creates a new variable that lives until the end of the block; it may shadow, also with
  another type. `const` likewise and cannot be assigned again.
* The variables of a `for`, a comprehension, an `except ... as` and a `case` pattern live only in that block/expression.
* Assigning a different type to a variable is an error; suggest `var` to shadow.
* Top-level variables are globals. Functions can read them. As in Python, an assignment inside a function
  creates a local unless the function says `global x`. `x += 1` on an undeclared global is an error with that
  hint. Modifying (`items.append`, `state.hp = 1`) needs no `global`. A lambda in top-level code is part of that code:
  it assigns to the top-level variables without `global`.
* Variables and functions have separate namespaces at module level (v1 allowed `var value` and `fungsi value`):
  a call uses the variable if its type is callable, otherwise the function.
* `a, b = b, a`, `(x, y), z = ...`, `a = b = 0`, and `for i, (a, b) in ...` unpack tuples; lists can be unpacked too (length checked at run time).
  One name may have a star: `first, *rest = xs`, `a, *mid, b = xs`. It gets a list of the values that are left, also when the right side is a tuple
  (its elements must have one type then). Too few values panic; for a tuple they are a compile error.
* Order of evaluation, as in Python: in `target = value` first the value, then the object and index of the target; in `target += value` first the target.
* `(n := value)` inside an expression assigns to `n` like a statement and gives the value. In a comprehension the variable belongs to the function around it, in a
  lambda to the lambda. It has a value afterwards only where the expression is certain to have run.
* Functions, classes, enums and type aliases can be used before their definition in the file.

## 4. Expressions

Precedence, lowest first: `=>`/`lambda`; `a if c else b`; `??`; `or`; `and`; `not`; comparisons (`== != < <= > >= in, not in, is,
is not`, chainable); `|`; `^`; `&`; `<< >>`; `+ -`; `* / div %`; unary `- + ~`; `**` (right associative, binds tighter than unary
minus on its left: `-2 ** 2 == -4`); postfix `() [] . ?. !`.

* `/` always gives a float (`7 / 2 == 3.5`). `div` floors (`-7 div 2 == -4`), `%` has the sign of the divisor.
  `div` and `%` by zero panic for ints; float division by zero follows IEEE.
* `**`: int to a non-negative int power is int (a negative literal exponent makes it float; a negative runtime exponent
  panics); anything with a float is float.
* `+` on two strings concatenates. If exactly one side is a `str` and the other a number or bool, the other side is converted
  (`"n = " + 5`). `str * int`, `list + list`, `list * int` work as in Python.
* `==` compares by value for numbers, strings, tuples, structs, enums, lists, dicts, sets and optionals; classes
  compare by identity unless they define `__eq__`. Comparing unrelated types is an error. `<` works on numbers, strings, bools,
  tuples, lists, and types with `__lt__`; `>`, `<=`, `>=` are derived from `__lt__` and `__eq__`.
* `x is none` / `x is not none` (also `== none`), `obj is Dog` (type test, true for subclasses), `a is b` (identity of
  references).
* `in` / `not in`: substring, list/set element, dict key, range, tuple element, or `__contains__`.
* Truth value in `if`, `while`, `and`, `or`, `not`, `if`-expressions: bool as is; numbers `!= 0`; str/list/dict/set
  not empty; optionals not none (and narrows); other types are an error. `a and b` / `a or b` give a bool, except that when both operands have the
  same non-bool type, they give one of the operands as in Python.
* `a ?? b`: `a` if it is not none, else `b`. `a?.b`, `a?.m(x)`: none if `a` is none. `a!`: value or panic.
* `not x` and `!x` are the same; postfix `!` is unwrap, when it directly follows an operand on the same line and is not followed by `=`.
* Indexing: negative indices count from the end; out of range panics. `s[i]` is a one-character `str`. Slices
  `x[a:b:c]` on str and list as in Python (copies). `xs[a:b] = ys` is not supported.
* Literals `[1, 2]`, `{"a": 1}`, `{1, 2}`, `(1, "a")`, `(1,)`; comprehensions with several `for`/`if` clauses. `[*xs, 4]` and `{*xs, 1}` insert the elements of anything
  that `for` accepts, `{**d, "y": 2}` the entries of a dict (later ones win), `(1, *t)` those of a tuple.
* Lambdas: `lambda x: x * 2`, `x => x * 2`, `(a, b) => a + b`, `() => { ... }`, `(x) => { return x }`. Parameter types come from the
  context; without context the lambda is an error unless annotated: `(x: int) => x + 1`.
* Calls: positional then `name=value` arguments; defaults are evaluated at each call.
* `def f(a, *args: int, sep=", ")`: `args` collects the other positional values in a `list[int]`; without a type the call decides it, like for every parameter.
  What follows is passed by name only, also after a bare `*`. One type for all values: there is no list of different types.
* `f(*xs)`, `f(a, *xs, b)`: the elements of a list, tuple or anything `for` accepts become positional arguments. For parameters without a star the number of
  elements is checked when the call runs (a panic); defaults fill what is missing. Built-in functions take `*xs` where they take any number of
  arguments: `print(*xs, sep=", ")`, `max(*xs)`, `zip(*rows)`. `zip(*rows)` gives lists instead of tuples, because their length is not known.
* No `**kwargs`: names of arguments are fixed when the program is compiled. A lambda, `extern` or `export` function has no `*args`.
* `"%s has %d (%.2f)" % (name, n, x)` and `"{} {:>5} {name}".format(...)` with a format written out in the program are translated to the f-string machinery;
  the result is Python's. The number of values and their types are checked by the compiler. A format that is a variable is an error: use an f-string.
* Closures capture variables, not values: a change after the capture is visible on both sides.
* Methods are values when not called: `f = obj.method` captures `obj`. Function and class names are values too (`map(str, xs)`). `Type.method` takes the object as its
  first argument: `sorted(xs, key=str.lower)`, `Animal.speak(dog)` (the version of `Animal`). `Base.__init__(self, x)` is `super().__init__(x)`.
* Questions about types: `isinstance(x, T)`, `isinstance(x, (A, B))`; `type(x) == T`, `type(x) is T`, `type(x) in (A, B)` and `type(x) == type(y)` compare the exact
  class. `type(x).__name__`, `x.__class__.__name__`, `T.__name__`, `f.__name__` are texts. Where the static type decides, the answer is known to the compiler and only
  the fitting branch is compiled (as with parameters without types); `type(x)(...)` is an error.

### 4.1 Narrowing

After `if x is not none:` (also `!= none`, `if x:`, `x and ...`, early `return`/`raise`/`continue`/`break` in the
opposite branch, `while`, `assert`) a local variable or a `self.field`/`a.b` path of type `T?` has type `T` until it, or a prefix, is assigned; field paths
also lose it at any call. `obj is Dog` narrows a local to `Dog` the same way.

## 5. Statements

`if/elif/else`, `while`, `for x in it`, `break`, `continue`, `pass`, `return`, `del d[k]` / `del xs[i]`, `assert c, "msg"` (panics
`assertion failed: msg`, kept in release builds).

`with open(path) as f:` runs its block and then calls `f.close()`, also when the block is left by `return`, `break` or an error. It works with every
object that has a method `close`; several items are separated by commas. `nonlocal x` is accepted for the sake of Python programs and does nothing:
closures share the variables of the surrounding function anyway.

`else` after a `for` or `while` loop runs when the loop was not left by `break`; `else` after `try ... except` runs when nothing was raised, and its errors are not
caught by the same `try`.

`for` iterates over: `range(end)`, `range(start, end)`, `range(start, end, step)` (compiled to a counting loop),
list, str (characters), dict (keys), set, tuple with equal element types, `enumerate(it)`, `enumerate(it, start)`, `zip(a, b, ...)`, `reversed(list|str|range)`,
`d.items()`, `d.keys()`, `d.values()` and any object with `__iter__`; an iterator is an object with
`def __next__(self) -> T?` that returns none at the end. None of the built-in forms allocates an intermediate list.
Changing a list while iterating is allowed: the loop checks the current length before every step.

`match`:

```
match shape:                     match n:
    case Circle(r): ...              case 0: ...
    case Rect(w, h) if w == h: ...   case 1 | 2: ...
    case Empty: ...                  case _: ...
```

Patterns: literals, `_`, names (bind, or name a variant without payload), variants with sub-patterns, tuples, `none`, class names with
optional binding (`case Dog(d)`), lists `[]`, `[x, 1]`, `[first, *rest]`, `[_, *_]` (one star; `rest` is a new list), dicts `{"kind": "circle", "r": r}` (these keys exist;
others may too), `p | q` with the same names on both sides, `p as name`. `(a, b)` also matches a list of two. A match over an enum, bool or optional must cover every case or have `_`; the error lists the missing
ones. Other types need no `_`; nothing happens when no case fits. Brace form: `match x { case 1 { ... } case _ { ... } }`.

## 6. Functions, classes, structs, enums

```
class Animal:
    name: str                  # required: constructor argument or assigned in __init__
    legs = 4                   # default value
    def __init__(self, name):
        self.name = name
        self.energy = 10       # fields may be introduced in __init__
    def speak(self) -> str: return "..."

class Dog(Animal):
    def speak(self): return f"{self.name}: guk"

struct Vec2:
    x: float = 0
    y: float = 0
    def __add__(self, o: Vec2): return Vec2(self.x + o.x, self.y + o.y)
    def scale(self, k: float):  # may modify self in place
        self.x *= k
        self.y *= k

enum Shape:
    Circle(r: float)
    Rect(w: float, h: float)
    Empty
    def area(self) -> float: ...
```

* Without `__init__`, a class or struct gets a constructor with one parameter per field in order (base fields first),
  using the defaults. `Dog("Rex")` calls `__init__`; there is no `new`.
* The type of a field without annotation is the type of its default or of the first value assigned in `__init__`, possibly from the
  arguments of the first constructor call.
* Every field must have a value when `__init__` ends. Fields of number, bool, str, list, dict, set and optional type
  start with 0, false, "", empty, none; others must be assigned in `__init__` before `self` is used for anything else.
* Methods may be overridden; calls dispatch on the dynamic type. An override must have the same parameter types (unannotated ones
  take the types of the base method) and a compatible return type. `super().m(...)` calls the base version.
* `@static` methods have no `self` and are called as `Type.name(...)`. Class-level constants: `const MAX = 10` in a class body.
* `legs = 4` in a class body is a field of every object, and `Dog.legs` its default; a subclass may give an inherited field another default. When the program
  changes it through the class (`Dog.count += 1`, `cls.count = 0`), or reads something there that is not a literal, and never assigns it through an object, there is
  one variable for the class, as in Python. `ClassVar[T]` asks for that.
* Special methods: `__init__ __del__ __str__ __repr__ __eq__ __lt__ __hash__ __len__ __contains__ __getitem__ __setitem__
  __iter__ __next__ __call__ __bool__ __neg__ __add__ __sub__ __mul__ __div__ (alias __truediv__) __floordiv__ __mod__ __pow__` and the
  reflected `__radd__ __rsub__ __rmul__ __rdiv__`. `a += b` uses `a = a + b`.
* `__del__` runs exactly when the last reference disappears (native and wasm). JavaScript never calls it.
* Struct parameters are copies; assigning to a struct parameter's field changes the copy. Methods that modify `self` need an assignable receiver.
* Enum variants are written `Shape.Circle(1.0)`, or `Circle(1.0)` when the name is not otherwise defined. Payload-free
  enums convert with `int(e)`; `e.name` is the variant name; `Shape.values()` lists the values of a plain enum.
* `extend T:` adds methods to any type, including built-in and generic ones (`extend list[T]:`, `extend str:`).
* Several base classes: only `ABC`, `object`, `Generic[T]` and `Protocol` may stand beside the one real base; they mean nothing,
  except that the empty methods (`def draw(self): ...`) of a class with `Protocol` are abstract. A class must name the protocol as its base to be accepted where it is asked for.

### 6.1 Decorators

The names below need no import; importing them as in Python is fine.

* `@staticmethod` = `@static`. `@classmethod` methods get the class as `cls`: `cls(...)`, `cls.other()`, `cls.count`, also for the subclass they are called with.
* `@property` methods are read without parentheses. Assigning is an error unless there is `@name.setter`.
* `@abstractmethod`: creating an object of a class that does not define all of them is an error.
* `@dataclass`: `repr` as `P(x=1, y=2)`, `==` by value, `field(default=, default_factory=, init=, repr=, compare=)`, `__post_init__`, and the options `order`, `frozen` (assigning
  to a field is an error; the object is hashable), `eq`, `repr`, `unsafe_hash`.
* `@cache`, `@lru_cache`, `@lru_cache(maxsize=n)`: the results are remembered for the life of the program (`maxsize` is ignored). Parameters must be hashable; a method also remembers its object.
* `@override`, `@final` and `@total_ordering` are accepted and mean nothing.
* Every other `@deco` stands for `f = deco(f)`. `f` needs types for its parameters. The decorator is compiled once for each use with the types of `f`, so it may be written as in Python:
  `def wrapper(*args, **kwargs)` gets the parameters of `f`, `f(*args, **kwargs)` passes them on, `f.__name__` is the name. `args` is a tuple of all of them, with the defaults filled in;
  `kwargs` is always empty. When `wrapper` has other parameters than `f`, it must name their types; they become the parameters of `f`. Decorators with arguments, stacked ones, local ones,
  imported ones, decorators for methods and classes with `__call__` work. `__init__`, class methods, methods of generic classes and methods that use `super()` cannot be decorated this way.

## 7. Errors and panics

* `raise ValueError("...")` raises an instance of a class derived from `Error` (`message: str`). `raise "text"` raises
  `Error("text")`. `try/except/else/finally` as in Python; `except A, B as e` and `except (A, B) as e`; a bare `except:` catches every error. `raise ValueError` creates the
  object, `raise` alone passes the caught error on. `raise A from b` is accepted; the cause is not kept.
* `Exception` is another name of `Error`; `OSError` and `FileNotFoundError` are other names of `IOError`.
* Built-in subclasses: `ValueError LookupError KeyError(LookupError) IndexError(LookupError) IOError PermissionError(IOError) TimeoutError(IOError) TypeError
  ArithmeticError ZeroDivisionError(ArithmeticError) OverflowError(ArithmeticError) AssertionError AttributeError StopIteration RuntimeError NotImplementedError(RuntimeError)
  ParseError(ValueError)`. User code raises them; the library raises `ValueError`, `ParseError` and `IOError`.
* An error that nobody catches prints `error: ValueError: text` to stderr and exits with status 1.
* **Panics** are programming errors: index out of range, missing dict key with `d[k]`, integer division by zero, unwrapping none, failed
  assert, integer overflow in debug builds. They print `panic: text` and `  at file.wr:12`, exit with status 101 and cannot be caught.

## 8. Modules

* `import math` binds the namespace `math`; `import a.b as c`; `from math import sqrt, pi`; `from m import *`.
* `import "lib.wr"` / `impor "lib.wr"` brings every name of that file into scope (v1 behaviour). Paths are relative to the
  importing file, then to the working directory.
* `import name` looks for `name.wr` next to the importing file, `name/mod.wr`, then the standard library.
* Top-level statements of a module run once, before the statements after the first import that reaches it. Cyclic imports are
  an error that shows the cycle. Names starting with `_` are not imported by `*`. `from __future__ import ...` does nothing.
* `export def f(...)` (parameters must have types) makes a function visible to the host: an ES module export, a wasm export, or a C
  function with a generated header.

### 8.1 Foreign functions

```
extern c def puts(s: str) -> i32                       # C symbol `puts`
extern c def cube_root(x: float) -> float = "cbrt"     # other symbol name
extern js def alert(msg: str)                          # globalThis.alert
extern js def query(sel: str) -> jsval = "(s) => document.querySelector(s)"
extern def beep(freq: float):                          # both worlds
    c "my_beep"
    js "(f) => my.beep(f)"
```

Allowed types: numbers, bool, str, `ptr` (c), `jsval` (js), and function values with such types (js). Using a function on a target it has no
implementation for is a compile error at the call.

## 9. Built-in functions and methods

`print(a, b, sep=" ", end="\n")` (also `cetak x` / `print x` without parentheses), `eprint(...)`, `input(prompt="") -> str` ("" at the end of input),
`len`, `str`, `repr`, `int(x)` (from a number: truncates; from str: raises ParseError), `int(text, base)` (2 to 36, or 0 for the prefix in the text), `float(x)`, `bool(x)`, `i32(x)` ... (wraps), `abs`, `min`, `max`
(2+ arguments or a list; `key=`), `sum`, `round(x) -> int` (ties to even), `round(x, n) -> float`, `floor`/`ceil -> int`, `pow`, `divmod`, `sorted(list, key=, reverse=)`,
`reversed(list)`, `list(iterable)`, `set(iterable)`, `dict(list of pairs)`, `range`, `enumerate`, `zip` (outside `for`: lists), `map(f, xs)`, `filter(f, xs)`, `any`, `all`, `ord`, `chr`, `hex`, `bin`, `hash`,
`type(x) -> str`, `args() -> list[str]`, `exit(code=0)`, `panic(msg)`, `read_file(path)`, `write_file(path, text)`, `append_file(path, text)`, `file_exists(path)`.

**str** (as in Python): `upper lower strip lstrip rstrip split join replace find rfind index count startswith endswith repeat reverse
isdigit isalpha isalnum isspace isupper islower title capitalize center ljust rjust zfill splitlines removeprefix removesuffix expandtabs(size=8) chars bytes to_int -> int? to_float -> float? is_empty contains`.

**list**: `append` (`push`), `pop(i=-1)`, `insert remove extend clear index count sort(key=, reverse=) reverse copy contains join(sep) map filter reduce(f, init) any all
first -> T? last -> T? find(f) -> T? sum min max slice swap reserve is_empty`. `sort` is stable.

**dict**: `get(k) -> V?`, `get(k, default)`, `keys values items pop(k) -> V?` `pop(k, default)` `setdefault update clear copy contains remove(k) -> bool is_empty`; `dict.fromkeys(keys, value=none)`.
**set**: `add remove(x) -> bool discard union intersection difference symmetric_difference issubset issuperset update clear copy contains is_empty` (`union`, `intersection` and `update` take any number of sets), operators `| & - ^`.
**numbers**: `x.abs()`, `x.to_str()`, `clamp(lo, hi)`; int: `bit_count()`.

Text form (`str(x)`, `print`): ints and bools plainly (`true`), floats as Python prints them (`1.0`, `0.1`, `1e+16`), `none`, containers as in Python with strings quoted by
`repr` (`[1, 'a']`, `{'a': 1}`, `{1, 2}`, `(1, 2)`, empty set `set()`), structs `Vec2(x=1.0, y=2.0)`, enums `Circle(r=1.0)` / `Empty` (unnamed payloads without `name=`), classes `<Dog>` unless they define
`__str__`/`__repr__` or are a `@dataclass`. `str` prefers `__str__`, `repr` and containers prefer `__repr__`, each falls back to the other.

Format specs: `[[fill]align][sign][#][0][width][,|_][.precision][type]` with align `< > ^ =`, types `d x X b o c f e g % s`, as in Python.

**Files**: `open(path, mode="r")` with mode `r`, `w`, `a` or `x` gives a `File`: `read() readline() readlines() write(text) writelines(lines) flush() close()`, `for line in f`.
Files are UTF-8 text. A file that is never closed is closed with its last reference, and by `exit`.

v1 names: `cetak panjang sama char_at baca_file tulis_file is_quote is_newline quote_char newline_char`.
Indonesian aliases: `masukan`=`input`, `teks`=`str`, `bulat`=`int`, `desimal`=`float`, `rentang`=`range`, `mutlak`=`abs`, `jumlah`=`sum`, `terkecil`=`min`, `terbesar`=`max`, `urutkan`=`sorted`, `bulatkan`=`round`, `keluar`=`exit`.

Built-in names are ordinary names in the outermost scope: user definitions shadow them.

## 10. Differences between targets

* On JavaScript `int` is exact only between -(2^53-1) and 2^53-1. A result outside that range panics with `integer overflow: use the wasm or native target for 64-bit integers`; it is never silently wrong.
* Release builds on native/wasm wrap on overflow; debug builds panic.
* `__del__` and `weak` depend on deterministic release and are exact on native/wasm; on JavaScript `__del__` never runs and a weak reference stays valid.
* Results of `sin`, `exp`, ... may differ in the last digit between math libraries.
