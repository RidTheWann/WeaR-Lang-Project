# WeaR 2 language specification

WeaR is a statically typed, compiled language that reads like Python. Types are inferred, functions
are specialised for the types they are called with, and memory is released deterministically
without a garbage collector. One semantic core serves every human-language dialect and every target
(native, WebAssembly, JavaScript).

This document is normative. When an implementation and this text disagree, one of them has a bug.

## 1. Source text

* UTF-8. A leading byte order mark is ignored. Line ends: `\n` or `\r\n`.
* Comments: `#` to the end of the line, `/* ... */` (may span lines, does not nest).
* `//` is floor division, the same as `div`. In a file whose first `//` starts a line, follows something that is not an operand, or is followed
  by prose (`x = 1 // two words`), it starts a comment everywhere, as in WeaR 1; the compiler warns there about comments that look like the rest of
  a calculation.
* Identifiers: a letter (any script) or `_`, then letters, digits, `_`.
* Numbers: `42`, `1_000_000`, `0xFF`, `0b1010`, `0o17`, `3.14`, `1e9`, `2.5e-3`, `.5`; `2j` is a `complex`. `1.` is not a number.
* Strings: `"..."`, `'...'`, `"""..."""`, `'''...'''`; prefixes `r` (raw) and `f` (interpolated), also `rf`/`fr`.
  Escapes: `\n \t \r \0 \\ \" \' \a \b \f \v \xHH \uXXXX \UXXXXXXXX \u{H...}`, one to three octal digits (`\033`) and backslash-newline (joins lines).
  An unknown escape is an error. Adjacent literals are joined.
* Bytes: `b"..."` (also `rb`), only ASCII characters and escapes; `\xHH` is one byte. Also a pattern: `case b"GET":`.
* f-strings: `f"{expr}"`, `f"{expr:spec}"`, `{{` and `}}`. `f"{x=}"` prints `x=` and the `repr` of the value (`{x=!s}`: its `str`), `!r` and `!s` choose `repr` and `str` of the whole expression. Expressions may contain
  string literals with either quote and nested brackets; a spec may contain `{...}` with values: `f"{x:>{width}}"`.
  A class formats itself with `__format__(self, spec)`, also without a spec. With a spec a bool is the number 1 or 0 as in Python, and none raises `TypeError`.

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
  operator or comma that ends the line, and before a line that starts with `.name` (method chains) or `|>` (pipes).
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
| div | `div`, `//` | `div`, `//` |
| with / nonlocal | `with` / `nonlocal` | `dengan` / `nonlocal` |
| yield / yield from | `yield` / `yield from` | `hasilkan` / `hasilkan dari` |
| async / await | `async` / `await` | `asinkron` / `tunggu` `nantikan` |
| test | `test` | `uji` |

Between two operands `bukan` means `is not`: `jika x bukan kosong:`. `else if` and `lainnya jika` equal `elif`. These are **soft** keywords, ordinary identifiers anywhere the
keyword reading does not fit: `match case type extern export extend weak struct enum global nonlocal with dengan fn div del assert
yield hasilkan async asinkron await tunggu nantikan pass const ubah tetap pilihan struktur tipe luar ekspor perluas lemah hapus pastikan lewati kembali dalam dari
sebagai adalah jikalau lanjut test uji` and `self`/`diri` outside methods. After `.` every word is a plain name.

Library names may also have localized aliases (`cetak` = `print`, `panjang` = `len`, ...; section 9). Those are
ordinary functions, not keywords.

## 2. Types

| type | meaning |
|---|---|
| `int` | 64-bit signed integer |
| `i8 i16 i32 u8 u16 u32 u64` | sized integers; `i64` = `int`, `byte` = `u8` |
| `float` | 64-bit IEEE float (`f64`); `f32` |
| `complex` | two floats, `1 + 2j`; an int or a float fits where one is expected (8.11) |
| `bool` | `true` / `false` |
| `str` | immutable Unicode text; length and indices count code points |
| `bytes`, `bytearray` | bytes: immutable value, and a class that can be changed; elements are ints, slices are bytes again |
| `list[T]`, `dict[K, V]`, `set[T]` | growable collections, reference types; dict and set keep insertion order |
| `frozenset[T]` | set that never changes; hashable, also an element or a key |
| `(A, B)` | tuple, immutable value. `tuple[A, B]` is the same type, `()` the empty one |
| `tuple[T, ...]` | tuple whose length is known when the program runs |
| `iter[T]` | generator or other iterator over elements `T`, reference type (5.1) |
| `coroutine[T]`, `async_iter[T]` | what calls of `async def` functions give, reference types (5.2) |
| `T?` | optional: a `T` or `none`. `T??` is `T?` |
| `fn(A, B) -> R` | function value; `fn(A)` returns nothing |
| `class` | reference type, inheritance (6), identity |
| `struct` | value type: assignment copies, no inheritance |
| `enum` | tagged union with optional payloads (immutable) |
| `weak C` | weak reference to a class instance |
| `ptr` | C pointer for FFI (native). `jsval`: JavaScript value (js, wasm) |

Aliases in annotations: `string` `teks` = `str`; `bulat` = `int`; `desimal` = `float`; `logika` = `bool`; `daftar` =
`list`; `kamus` = `dict`; `himpunan` = `set`; `i64`, `f64`, `byte`, `void`/`none` as a return type.

`tuple[T, ...]` is a tuple of any length whose elements have one type; `tuple(xs)` makes one, and where it is expected `(1, 2)` is one too. It has an index, slices, `+`, `*`, an
order and a hash. `Grid = list[list[int]]` at the top of a module, `Grid: TypeAlias = ...` and `type Grid = ...` give a type another name. `x: dict[K, V] = defaultdict(...)` and `= Counter(...)` keep the special dict.
`T | None`, `None | T` and `Optional[T]` are `T?`, and so is `T` where the default is none: `def f(note: str = None)`, `x: int = None`. A type may stand in quotes: `next: "Node?"`. `Callable[[A, B], R]` is `fn(A, B) -> R`.
A function whose parameters or result only need a conversion also fits: one with a result where `fn(A)` is expected (the result is dropped), one that takes the base class, one that returns `T`
where `T?` is expected.

A union of classes, `Circle | Square` or `Union[Circle, Square]`, is a hidden common base class of them: it has the methods and fields that all of them have, `isinstance` and `match` tell them
apart, and after a test for all but one it is that one. `[Circle(1), Square(2)]` has elements of such a type.

Annotations of Python that WeaR has no type for are comments where the type can be found out: `Any`, `object`, `Callable`, `Callable[..., R]` and unions like `int | str` for a parameter, a
result, a field or a variable with a value; a parameter also takes `Iterable[T]`, `Sequence[T]`, `Mapping[K, V]`, `type[C]` and the other names of `collections.abc`, whose methods are then
looked for in the type of the argument. All uses of a field or variable agree on one type; if they do not, it is a `Json` (8.3) as long as the values are plain data, and an error for objects.
A variable declared as `x: int | str` holds a `Json` from the start, and so do the elements of `list[int | str]` and the values of `dict[str, Any]`: `isinstance` and `match` take them apart.
`T = TypeVar("T")` makes `T` a type parameter of the classes with `Generic[T]` or a base such as `Box[T]`; elsewhere it says nothing. `Literal["r", "w"]` is `str`, `Annotated[T, ...]` is `T`,
`NewType("Id", int)` is `int`, `Self` the type that the method returns, `X: Final = 3` declares `X`.
`@overload` headers and `if TYPE_CHECKING:` are read as Python means them, and `cast(T, x)` is `x`.

A class name is a value: a function that makes an object. `{"dog": Dog, "cat": Cat}` holds functions that return the common base class, and so does `dict[str, type[Animal]]`. If their
constructors have different parameters, they are values of any kind (8.3). `type[Animal]` is the type of every variable, field, parameter, element or result that holds such a class, and
`def make[T](cls: type[T]) -> T` returns an object of the class that it gets. `type` without brackets is no type.

Dict keys and set elements must be hashable: int kinds, float, bool, str, none, enums, functions, classes, and tuples/structs of
hashable types, or a class/struct that defines `__hash__` and `__eq__`. Objects of a class without `__eq__` are hashed by identity.
Keys of several types may meet in one dict or set, `{1: "a", "b": "c", (1, 2): "d"}` (8.3).

### 2.1 Inference

* A variable gets the type of its first value. `x = []`, `{}` and `none` start with an open type that another use fixes
  (`x.append(1)`, `d[k] = 1`, passing it to a typed parameter, returning it). That use may come later than others, in another
  branch, in a function that gets the value, for a field in any method, for a global in any function that is called: in
  `if w in counts: counts[w] += 1` / `else: counts[w] = 1` both branches see `dict[str, int]`. If nothing fixes the type, the variable
  stays empty: it can be printed, compared and iterated, and the body of `for x in xs: x.run()`, which never runs, may do anything.
  Other uses that need the type (`xs[0].name`) are errors that ask for an annotation.
* `{}` is an empty dict; `set()` an empty set; when the expected type is a set, `{}` is a set.
* Function parameters without a type make the function generic: it is compiled once for every
  combination of argument types it is called with, and is checked then. Return types are inferred when
  omitted. A recursive function whose return type cannot be found from the first `return` that is reached
  needs an annotation. In a recursive call, `[]`, `{}` and lambda parameters without a type have the types of the call that is
  running. A function that calls itself with ever new types (`f([x])` inside `f(x)`) is an error.
* A function that returns a value on one path and can reach its end without `return`, or has a `return` without a value, gives none there: its result is a `T?`. If the result is
  declared as a `T`, this is a warning, and the end raises `TypeError: f() must return int, not None`; `raise` or `assert false` says that it is never
  reached. The same holds for `return d.get(k)` and every other value that may be none. With `--strict` these are errors.
* A call of a function that returns nothing can stand where a value is needed (`x = log("a")`, `[show(p) for p in people]`, `return log(x)` in one branch and `return 5` in another): it is none, with a warning,
  and an error with `--strict`. In a table of functions, `{"start": start, "size": size}`, those that return nothing give none.
* Functions whose parameters all have types are checked even if nothing calls them. Others are only
  parsed and name-checked.
* An int **literal** adapts to the expected numeric type (`x: float = 1`, `b: u8 = 200`); out of range is an error.
* Implicit conversions, only where the expected type is known or in mixed arithmetic: `int` kinds to a wider int
  kind that can hold every value, any int to `float`/`f32`, `f32` to `float`, `T` to `T?`, subclass to base class,
  and a function whose parameter/return types match. Nothing else; there is no implicit narrowing. An int beyond 2**53 is not rounded
  before it is compared with a float (`n == x`, `n < x`) or divided by an int (`n / 7`), as in Python.
* `x = 0` followed by `x += 0.5` in the same function: a variable whose first value is an int literal (or a sum
  of int literals) becomes `float` when a later assignment in its scope is a float. The same holds for lists of int literals
  that receive floats, for class fields initialised by literals inside the class, and for conditional
  expressions mixing both.
* A function that gives an int on one path and a float on another gives floats: `median` returns `xs[1]` or `(xs[0] + xs[1]) / 2`. So does a variable
  whose first value is any other int (`x = n`) and that gets a float in a branch or a loop, where it cannot become another variable (3). Declared types do
  not change, and `--strict` makes both errors. A comparison changes nothing: `2.5 in xs`, `xs == [1.0, 2.0]` and `ages.get(name) == 7.5` leave the ints in `xs` and `ages` as they are.
* Ints that are made on purpose stay ints. A function, a variable, a field or a list that gets `int(text)` or `round(x)` and also `float(text)` keeps both kinds, as values of any kind (8.3): `return float(s) if "." in s else int(s)`.
  Two paths `return round(x)` and `return x` with a float `x` still give floats. Ints stay ints, too, in a dict that gets an int and a float under keys that are written out, `{"count": 3, "mean": 1.5}` or `row["rate"] = 0.5`, and in a table of functions, `{"+": add, "/": div}`. With `--strict` all of these give floats.
  What is declared with `int | float` always keeps the ints: a field in the body of a class, the elements of a list or dict in a variable or field. A parameter `x: int | float` has the type of the argument, and as the type of a result `int | float` changes nothing.
* `for t in (int, float):` with `t(text)`, and lists and dicts of such names, `{"age": int, "rate": float}`, keep the two kinds of results apart: they are values of any kind (8.3).
* `xs = [x / 2 for x in xs]` in a loop, where the caller has given a list of ints: the variable holds floats from the start, and the list of the caller stays as it is.
  `xs[i] = xs[i] / 2` changes the list of the caller, so that one has floats from the start.
* A list literal with elements of different classes gets their nearest common base class; with `none` and `T` it is `list[T?]`; int and
  float mix to float, also in `[len(s), 1.5]`. Other plain data gives a `list[Json]` (8.3); objects next to data are an error.
* A type that was inferred grows when a later value needs it, and everything that used it is checked again with the wider type:
  objects of different classes give their nearest common base class, or their union if they have none (`shapes = []` with `append(Circle(1))` and
  `append(Square(2))`, `self.state = Idle()` and later `self.state = Running()`, a function that returns either, `{"c": Circle, "s": Square}`). For a field, an element (`d[k] = v`,
  `xs.append(v)`) and an argument also `none` gives `T?`, and a float turns ints into floats; all their values are floats
  then (`100` prints as `100.0`), and so are all results of a function that returns an int here and a float there, which the compiler points out. Plain data of several
  types (`self.items.append(1)`, later `append("two")`; `return "division by zero"` next to `return a / b`) becomes a `Json` with a warning (8.3). A variable, also a parameter without a type, becomes `T?` as soon as one of its
  values may be none (`cur = goal`, then `cur = came[cur]`). Declared types never change, and with `--strict` a variable becomes `T?` only if its function compares it with none.

* Tuples: `t[i]` with a number written out has the type of that part; with any other index all parts need one type. `t[1:]`, `t + u` and
  `t * 2` give tuples, of a fixed length if the program text shows it. `tuple(xs)`, a slice with computed ends and `t * n` give a `tuple[T, ...]`.
  A fixed tuple with parts of one type turns into it where one is expected: as an argument, in `==`, as a key of `dict[tuple[T, ...], V]`, and when a function returns
  both kinds. Not the other way round: `a, b = t` checks the length when it runs. A list, set or str never turns into a tuple by itself: next to one it stays what it is (8.3),
  unless the type is declared, as in `xs: tuple[int, ...] = [1, 2]`.

### 2.2 Generics

`def first[T](xs: list[T]) -> T?`, `class Stack[T]:`, `struct Pair[A, B]:`, `enum Tree[T]:`. Type arguments are inferred
from the call (`Stack[int]()` is needed only when nothing else tells). Bodies are checked per instantiation. A class without `[T]` has one type for each field:
to use `Stack` with ints and with texts write `class Stack[T]:` and `self.items: list[T] = []`.

## 3. Variables and scope

* `x = v` assigns to the visible local `x` or creates it. Such a variable belongs to the whole function, as in
  Python: it can be created in both branches of an `if` and used after. Reading it where some path did not
  assign it gives a warning ("`x` may not have a value here"), and an `UnboundLocalError` (outside functions a `NameError`)
  when the program gets there without a value, as in Python. Where no assignment comes before the use, and with `--strict`, it
  is a compile-time error. `del x` takes the value of a variable away again and lets go of the object.
* `var x = v` (`let`) always creates a new variable that lives until the end of the block; it may shadow, also with
  another type. `const` likewise and cannot be assigned again.
* The variables of a comprehension and an `except ... as` live only in that block/expression. Each element of a comprehension has its own variables, which functions and generators made there keep:
  `[lambda: i for i in range(3)]` gives functions that return 0, 1 and 2, `[(x * i for x in range(3)) for i in range(3)]` three different generators (in Python all of them see the last `i`). The variable of a `for` can be read behind the loop, also in the `except` of a `try` around it, and the names of a `case` pattern behind the `match`,
  as in Python; they may have no value there if the loop never ran or another case matched. Where nothing reads the variable of a `for` there, every round
  has its own, too.
* `var`, `let`, `catch` and `throw` are words of the language only where a statement of that kind follows, else ordinary names: `var = 5`.
* A name may get a value of another type, as in Python: `n = input()`, then `n = int(n)`. From there on it is another variable with the same name. Where a place may see both values, as
  with `n = "a"`, `if test: n = 1`, `print(n)`, or if a function defined before reads the name, the inferred type grows (2.1), or the variable holds values of any kind (8.3, with a warning); for objects
  and other values that are no plain data the assignment is an error, whose message suggests `var` or another name. A variable declared with a type (`n: int = 1`) keeps it, a parameter may change it. With `--strict` a variable has one type.
  A parameter without a type is freer, because the call chose its type: an int parameter that gets a float somewhere is a float from the start, like `x = 0` (2.1), and `words = set(words)`
  directly in the body of the function (not in a branch or loop) gives the name a new type.
* After `if isinstance(other, int): other = Vec(other)` the name stands for a `Vec` behind the `if`: a branch that asks for the type and gives the name another one
  makes a new variable on every way.
* A `def` in a branch, a loop or a `try` belongs to the whole function or file, like a variable: `if fast: def area(r): ...`, `else: def area(r): ...`, then `area(2)`. All of them need the same parameters.
  A name may mean a function first and something else further down: `def count(xs): ...`, `print(count(a))`, `count = 3`, also a second `def count`. A second `def` is an error where nothing used the first one.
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
  lambda to the lambda. It has a value afterwards only where the expression is certain to have run. A name that only a generator
  expression gives a value to belongs to the generator.
* Functions, classes, enums and type aliases can be used before their definition in the file.
* `D = Decimal` or `F = fractions.Fraction` at the top of a file is a second name for the class, for calls, annotations, `isinstance`, `except` and base classes, if `D` gets no other value.
  In a function the name of a class is only a function value that makes objects from one kind of arguments.

## 4. Expressions

Precedence, lowest first: `=>`/`lambda`; `a if c else b`; `|>`; `??`; `or`; `and`; `not`; comparisons (`== != < <= > >= in, not in, is,
is not`, chainable); `|`; `^`; `&`; `<< >>`; `+ -`; `* / // div %`; unary `- + ~`; `**` (right associative, binds tighter than unary
minus on its left: `-2 ** 2 == -4`); postfix `() [] . ?. !`.

* `/` always gives a float (`7 / 2 == 3.5`). `//` and `div` floor (`-7 // 2 == -4`), `%` has the sign of the divisor.
  `div` and `%` by zero panic for ints; float division by zero follows IEEE.
* `**`: int to a non-negative int power is int (a negative literal exponent makes it float; a negative runtime exponent
  panics); anything with a float is float.
* In `+`, `-`, `*` and in front of `-x`, `true` counts as 1 and `false` as 0: `n += x > 3`.
* `+` on two strings concatenates. If exactly one side is a `str` and the other a number or bool, the other side is converted
  (`"n = " + 5`). `str * int`, `list + list`, `list * int` work as in Python.
* `==` compares by value for numbers, strings, tuples, structs, enums, lists, dicts, sets and optionals; classes
  compare by identity unless they define `__eq__`. `5 == obj` asks the `__eq__` of the object on the right, and so does a float, bool, text, list, tuple or dict on the left; none, and an object whose class has no `__eq__`, do not. Next to a number a bool is 1 or 0 (`true == 1`). Comparing unrelated types is an error. `<` works on numbers, strings, bools,
  tuples, lists, and types with `__lt__`; `>`, `<=`, `>=` are derived from `__lt__` and `__eq__`.
  A tuple may end with parts that have no order (`sorted(d.items())` with sets as values): the parts before decide, and
  it panics if they are equal.
* `x is none` / `x is not none` (also `== none`), `obj is Dog` (type test, true for subclasses), `a is b` (identity of
  references; false for an object and something of another type).
* `in` / `not in`: substring, list/set element, dict key, range, tuple element, or `__contains__`.
* `d.keys()` and `d.items()` work like sets: `a.keys() & b.keys()`, `|`, `-`, `^`, `==`, `<=`, `in`, `isdisjoint`; so does a variable that gets them (`old = d.keys()`). They are lists of that moment, which later changes of `d` do not
  change. `print`, `str`, `repr` and `f"{d.keys()}"` show them as `dict_keys(['a', 'b'])`.
* Sets compare with `<=`, `<`, `>=`, `>`, and with a `frozenset`. `a.union(xs, ys)`, `intersection`, `difference`, `update`, `issubset`, `issuperset` and `isdisjoint` take
  anything that can be iterated; `set().union(*groups)` works.
* Truth value in `if`, `while`, `and`, `or`, `not`, `if`-expressions: bool as is; numbers `!= 0`; str/list/dict/set
  not empty; an optional neither none nor a value that is false itself (and narrows): `if name:` is false for none and for `""`; objects ask `__bool__`, else `__len__`; functions and objects without
  either are always true, which gives a warning; other types (tuples excepted) are an error. `a and b` / `a or b` give one of the operands as in Python; with values of different
  types, also a bool and something else (`name is not none and name.strip()`, `name or False`), that is a `Json` (8.3). Only `a and b` with a bool as `b` is a bool: after `ok = name and len(name) > 2` with an empty name `ok` is false, in Python `""`.
  `ready and start()` with a function that returns nothing is false or none. The result is a bool where one is declared, where only the truth counts (`if`, `any(a and b for ...)`), and
  with a warning if the operands do not go together. In `c and a or b or d` nothing is computed twice. `a or b` with `a: T?` and `b: T` gives a `T`. After a set, dict or list the empty `[]`, `()` or `{}` in `cells or []` is an empty one of that kind. `n or 5` gives 5 for
  none and for 0, `n ?? 5` only for none. As an argument of `print` and in an f-string without a format, the
  operands and the two branches of `a if c else b` may have different types: `print(x if x is not none else "-")`.
* `a ?? b`: `a` if it is not none, else `b`. `a?.b`, `a?.m(x)`: none if `a` is none. `a!`: value or panic.
* `not x` and `!x` are the same; postfix `!` is unwrap, when it directly follows an operand on the same line and is not followed by `=`.
* Indexing: negative indices count from the end; out of range panics. `s[i]` is a one-character `str`. Slices
  `x[a:b:c]` on str, list and tuple as in Python (copies). `xs[a:b] = ys`, `xs[a:b] += ys`, `xs[::2] = ys` and `del xs[a:b]` change the list; `ys` is anything that can be iterated.
  Slices of a class of your own are not possible: there are no `slice` objects.
* A tuple `(A, B)` has a fixed length, so an index and the bounds of a slice must be literal numbers: `p[0]`, `p[1:]`. When all elements have one type, `t[i]`, `t[a:b]`, `t + (x,)`,
  `t * n`, `()` and `for x in t` also work with a length that is known only when the program runs (`tuple[T, ...]`).
* `a @ b` is `a.__matmul__(b)`.
* `x |> f` is `f(x)`, and `x |> f(a, k=b)` is `f(x, a, k=b)`. `_` puts the value in another place: `x |> f(a, _)` is `f(a, x)`, `t |> f(*_)` is `f(*t)`, `s |> _.strip()[0]` is `s.strip()[0]`.
  There is one such place, an argument by itself or the start; for anything else there are functions: `x |> (v => f(v, v + 1))`.
  The functions of the library that take a function first get the value behind it, under whatever name they were imported: `map`, `filter`, `reduce`, `takewhile`, `dropwhile`, `filterfalse` and `starmap`.
  `xs |> map(f) |> sum` is `sum(map(f, xs))`. A function of the program that has one of these names gets the value first.
  Something in parentheses is a function to be called: `x |> (v => v + 1)`, `x |> (adder(3))`. `x |> await f` is `await f(x)`. A line may begin with `|>`; it continues the one before, and an error
  names the line of the step that fails. The order of evaluation is that of the call that the pipe stands for.
* Literals `[1, 2]`, `{"a": 1}`, `{1, 2}`, `(1, "a")`, `(1,)`; comprehensions with several `for`/`if` clauses. `[*xs, 4]` and `{*xs, 1}` insert the elements of anything
  that `for` accepts, `{**d, "y": 2}` the entries of a dict (later ones win), `(1, *t)` those of a tuple.
* `(x * x for x in xs)` is a generator (5.1): it computes an element when it is asked for one. As the only argument of a call it
  needs no parentheses of its own: `sum(x * x for x in xs)`. Where a `list[T]` is expected it builds the list.
* Lambdas: `lambda x: x * 2`, `x => x * 2`, `(a, b) => a + b`, `() => { ... }`, `(x) => { return x }`. Braces after `lambda x:` are a dict or a set. Parameter types come from the
  context. In a lambda or inner function that nobody calls, also one that a decorator replaces, only the names are checked.
  The context is the type of the parameter the lambda is given to or, if that has none, the first call: `f = lambda x: x + 1` then
  `f(2)`, `ops = {"+": lambda a, b: a + b}` then `ops["+"](1, 2)`. A lambda in a variable and a local function that are
  called with values of several types are compiled once for each of them, like a `def` of the module; if a function that is passed on is called with several types, they become values of any kind (8.3). A parameter with a
  default that the context does not use (`lambda x, i=i: x + i` called with one argument) gets its value when the lambda is created.
* Calls: positional then `name=value` arguments. Defaults are evaluated once, when the `def` runs, as in Python: `def add(x, i=i)` keeps the value that `i` has there, `def now(t=time.time())` gives the same time at each call, and
  `def fib(n, memo={})` remembers. Those of a function that nobody calls are evaluated, too. A call through a base class uses the default values of the method that runs.
* `def f(a, *args: int, sep=", ")`: `args` collects the other positional values in a `list[int]`; without a type the call decides it, like for every parameter.
  It is a tuple, and may get another value: `args = args[1:]`, `args = list(args)`.
  What follows is passed by name only, also after a bare `*`. If the parameter has no type, a call may give it values of different types, `log("total", 3, 2.5)`: then it is a tuple.
* `f(*xs)`, `f(a, *xs, b)`: the elements of a list, tuple or anything `for` accepts become positional arguments. For parameters without a star the number of
  elements is checked when the call runs (a panic); defaults fill what is missing. Built-in functions take `*xs` where they take any number of
  arguments: `print(*xs, sep=", ")`, `max(*xs)`, `zip(*rows)`. `zip(*rows)` gives `tuple[T, ...]`, or fixed tuples if the rows are fixed tuples.
  `zip(*[iter(xs)] * 3)` takes three elements at a time; `zip`, `map` and `filter` as values are lists.
* `dict(a=1, b=2)` and `d.update(a=1)` make the keys from the names.
* `f(x, **d)`, `Item(**row)`: every parameter without an argument of its own gets the value of its name in the dict or in the JSON object `d`. A missing name without a default and a
  name that is no parameter raise TypeError.
* `f(*xs, **d)` with a list and a dict, or with several dicts: which parameter gets what, defaults included, is found out when the program runs. The arguments and the result are `Json` (8.3) then.
* `def f(x, **options)`: the arguments whose names are no parameters become the dict `options`, `f(1, size=2)` gives `{"size": 2}`; without any it is empty. `**options: float`
  is a `dict[str, float]`; without a type the call decides it, and values of different types make it a JSON object. `**options` comes last. `f(1, **options)` passes the names on, and
  `fn(*args, **options)` calls a function value, which has no names, so `options` must be empty then (TypeError), unless the function is a value of any kind (8.3). `extern` and `export` functions have neither `*args` nor `**options`.
* `lambda *args, sep=" ", **options: ...` is a function in front of the statement, so it cannot stand behind the `for` of a comprehension. `/` in a list of parameters is read and has no effect.
* `inc = twice(inc)` after `def inc` means the same as `@twice` above it (6.1); the lines between the two still call the undecorated function.
* `"%s has %d (%.2f)" % (name, n, x)` and `"{} {:>5} {name}".format(...)` with a format written out in the program, there or as the only value of a name (`ROW = "{:<10}{:>5}"`),
  are translated to the f-string machinery; the result is Python's. The number of values and their types are checked by the compiler. Any other text is read when the program runs, and mistakes raise Python's errors;
  its fields are names and numbers, without `.attribute` and `[index]` (ValueError).
* Closures capture variables, not values: a change after the capture is visible on both sides.
* Methods are values when not called: `f = obj.method` captures `obj`. Function and class names are values too (`map(str, xs)`);
  their parameter types and the use of default values follow from the context like those of a lambda (`reduce(max, xs)`).
  Function values are equal, for `==`, `is`, `in` and `handlers.remove(f)`, when they are the same function or the same method of the same object
  (`b.on_click == b.on_click`); a closure is equal only to itself. They can be keys of a dict and elements of a set: `calls[f] = calls.get(f, 0) + 1`; methods of
  built-in types (`str.upper`) are not found there.
  A function value has a fixed number of parameters without names. Where a program calls `ops["add"](1)` and `ops["add"](1, b=2)` of `def add(a, b=10)`, the function becomes an object with `__call__`,
  which can do both. Functions with different parameters in one table, `{"add": add, "neg": neg}`, take and give values of any kind (8.3) if nothing else fits; a wrong number of arguments is a TypeError then.
  An object whose class has `__call__` stands for a function where one is expected.
* A method named through its type takes the object as first argument, `str.lower(s)`, `sorted(xs, key=str.lower)`, and means exactly that
  method, not an override: `Animal.speak(dog)`. `Base.__init__(self, x)` in a method is `super().__init__(x)`.
* Questions about types: `isinstance(x, T)`, `isinstance(x, (A, B))`; `type(x) == T`, `type(x) is T`, `type(x) in (A, B)` and `type(x) == type(y)` compare the exact
  class. `t = type(x)` may be kept and compared later, `t == int`, `t is Dog`, `t in (int, str)`, or used as a key, but behind `if t == int:` the name `x` keeps its type. `isinstance(x, type(y))` and `isinstance(x, y.__class__)` ask about the class that `y` has when the program runs. `type(x).__name__`, `x.__class__.__name__`, `T.__name__`, `f.__name__` are texts (`Stack`, without the type arguments);
  a function value knows its name too: `for f in [bubble, quick]: print(f.__name__)`, `<lambda>` for a lambda; `__qualname__` is `Stack.push` or `outer.<locals>.inner`. `T.__doc__` and `f.__doc__` are the description or none, `f` being the name of a function. `issubclass(A, B)` takes names of classes. `callable(x)` is answered by the type of `x`. Where the static type decides, the answer is known to the compiler and only
  the fitting branch is compiled (as with parameters without types). `type(x)(...)` makes another object of the class of `x`; for an `x` that is no object of a class it is an error.
* Classes may stand in variables to ask for them later: `NUMBER = (int, float)` and `isinstance(x, NUMBER)`, a parameter `kinds` in `isinstance(x, kinds)`, dicts such as `AREA = {Circle: f, Square: g}`
  with `AREA[type(shape)]` and `AREA.get(type(shape))`, `except errors as e` (7).
* `getattr(p, "x")`, `getattr(p, "x", default)`, `setattr(p, "x", v)` and `hasattr(p, "x")` with a literal name are `p.x`, `p.x = v` and a question to the compiler.
  `hasattr(Dog, "bark")`, also with `Dog` in a variable, asks what the class itself has: methods, properties and class variables, not the fields that `__init__` makes; for an enum that is named there its members and `__members__`.
  In a method, `getattr(self, "visit_" + type(node).__name__, self.generic_visit)` chooses between the methods that begin with `visit_`, and
  `getattr(self, "do_" + word)` with any `word` takes one of the methods `do_...`. They must have the same parameters then, or all calls are `method(*args)` with one list:
  its length is checked when the program runs. `self.__dict__["x"]` is the field `x`.
* With any other name that the program makes up, `getattr(p, name)` looks through the fields and methods of the object's own class and gives a `Json` (8.3); an unknown name raises AttributeError or gives the
  default. `setattr(p, name, v)` sets a field (a value that does not fit its type raises TypeError), and `hasattr(p, name)` asks for both. `vars(p)` and `p.__dict__` are a new `dict[str, Json]` with the fields: changing it does not change
  the object. `dir(p)` lists the names of the fields and methods that the program declares, without the `__...__` ones.
* A class that writes `setattr(self, name, v)`, `self.__dict__[name] = v` or `self.__dict__.update(options)` in one of its methods can have attributes that no line of the program names; `x.color` of such an object
  is looked up when the program runs. In other classes `setattr` with an unknown name raises AttributeError.

### 4.1 Evaluation order

Left to right, as in Python: operands, arguments, elements. In `place = value` the value comes first, then the parts of the place from
left to right, then the assignment; with several targets the values come first, too. `place += value` reads the old value before
it evaluates `value`, and so does `s = s + value`. If `value` replaces the struct that the place is a part of, the new struct changes;
`xs[-1].n += f()` changes the element that was last before the call. `xs += ys` on lists, `|=` on dicts and `|= &= -= ^=` on sets change the object itself, so other names for it see the change.
`print` makes the texts after all arguments have been evaluated (`print(xs, xs.pop())` shows the shorter list), an
f-string and `+` one after the other.

### 4.2 Narrowing

After `if x is not none:` (also `!= none`, `if x:`, `x and ...`, early `return`/`raise`/`continue`/`break` in the
opposite branch, `while`, `assert`) a local variable or a `self.field`/`a.b` path of type `T?` has type `T` until it, or a prefix, is assigned a value that may be none.
`isinstance(obj, Dog)`, also written `obj is Dog`, narrows it to `Dog` the same way. For a class with type parameters, `isinstance(obj, Box)` is true for a `Box` of anything; to use the object as a `Box`
then, the program must have only one of them, or the test names it: `isinstance(obj, Box[int])`.

Where only a `T` makes sense (`x.name`, `x[0]`, `x + 1`, `x < y`, `for a in x`, `a, b = x`, `len(x)`, an argument, a variable or a result that is declared as a `T`),
a `T?` that nothing has tested is a warning, "`x` may be none here". The program looks at run time and, if it is none, raises what Python raises:
`AttributeError: 'NoneType' object has no attribute 'name'` or a `TypeError`. Behind such a use `x` is a `T`, so that there is one warning for a place.
`wear run` and `wear build` show the first one of a file and the lines of the others, `wear check` and editors show all. With `--strict` they are errors, as is
always the use of a value that can only be none. `x!` says that it is there, and stops the program if it is not.
An element (`board[r][c]`, `best[i - 1]`, `d["k"]`: the index is made of literals, variables, `+` and `-`) is narrowed too, until a variable in it
is assigned. A part of a tuple (`p[1]`) is narrowed like the variable.

Something else may change a field, a property, an element, a global or a variable that a nested function assigns: a call, an assignment
to the same field of another object, the next round of a loop. The type is `T?` again then, so `self.x is none` tests it anew and `print(self.x)` may
print none. But where only a `T` makes sense, the program relies on the first test and looks again at run time:

```
if self.name is not none:
    self.log("renaming")          # could set self.name to none
    print(self.name.upper())      # fine; panics with "value is none" if it did
```

A field whose name is assigned nowhere outside `__init__` stays narrowed. A base class of which the program never makes an object
counts as abstract: `class Node: pass` with the subclasses `Num` and `Add` is an `Add` once it is no `Num`, also in `match`.

## 5. Statements

`if/elif/else`, `while`, `for x in it`, `break`, `continue`, `pass`, `return`, `del d[k]` / `del xs[i]` / `del xs[a:b]` / `del x`, `assert c, "msg"` (stops with
`assertion failed: msg`, kept in release builds; see section 7).

`with open(path) as f:` runs its block and then calls `f.close()`, also when the block is left by `return`, `break` or an error. It works with every
object that has a method `close`, and with Python's protocol: `__enter__(self)` gives the value for `as`; `__exit__(self, kind, error, trace)` runs at the
end, also when the generator around it is closed (`kind is GeneratorExit`, no error object). If the block raised an error, `error` is that error, `kind` its class (`kind is ValueError`, `issubclass(kind, LookupError)`, `kind.__name__`; as a plain
value the name of the class) and `trace` always none; otherwise all three are none. `__exit__(self, *args)` has them as `args[0]`, `args[1]`, `args[2]`, `kind, error, trace = args` or `*args`. If `__exit__` returns true, the error is dealt with and the program goes on behind the block; at its end without a `return` the answer is false. The variables
assigned in the block may then have no value; if every `return` in `__exit__` gives `False` or nothing, they do. Several items are separated by commas and may stand in brackets; `as` also takes `(a, b)` and `self.x`.
`@contextmanager` (6.1) and `suppress(ValueError, ...)`, `closing(x)`, `nullcontext(x)` from `contextlib` work as in Python. A panic (section 7) does not run `__exit__`.

A function inside another one sees the variables of the outer one. `x = 1` in it makes a variable of its own, as in Python, unless there is a `nonlocal x`. If nothing
reads that new variable, a warning says so. Where the function reads the outer variable first (`count += 1`, `best = max(best, n)`), Python stops with an error; here
it means the outer variable, also without `nonlocal`. A lambda with a block (`x => { total = total + x }`) always changes the variables around it. A local function may call one that is defined after it, provided that no
statement between the two uses a function of that block.

`else` after a `for` or `while` loop runs when the loop was not left by `break`; `else` after `try ... except` runs when nothing was raised, and its errors are not
caught by the same `try`.

`for` iterates over: `range(end)`, `range(start, end)`, `range(start, end, step)` (compiled to a counting loop),
list, str (characters), dict (keys), set, tuple (with elements of different types the body is compiled for each of them), `enumerate(it)`, `enumerate(it, start)`, `zip(a, b, ...)`, `reversed(list|str|range)`,
`d.items()`, `d.keys()`, `d.values()` generators, and any object with `__iter__`; an iterator is an object with
`def __next__(self) -> T?` that returns none at the end. The way of Python works too: `__next__` returns a `T` and does
`raise StopIteration` at the end. A class with only `__getitem__` gives the elements 0, 1, 2, ... up to the first `IndexError`, and `reversed` uses `__reversed__` if there is one, else `__len__` and `__getitem__`. A `__next__` without none and `StopIteration` never ends. None of the built-in forms allocates an intermediate list.
As a value `range(...)` is the list of its numbers: `r = range(3)` and then `print(r)` shows `[0, 1, 2]`; only `print(range(3))` itself shows `range(0, 3)`.
Changing a list while iterating is allowed: the loop checks the current length before every step.
Adding or removing entries of a dict or set in a loop over it panics before the next round, as in Python; new values
for existing keys are fine. `zip` takes the elements from left to right, each before the next iterator runs.

### 5.1 Generators

A function or method whose body contains `yield` is a generator: calling it only makes an `iter[T]`; the body runs when a
`for`, `next` or a function that takes elements asks for one, up to the next `yield`.

```
def fib():                              def walk(t: Tree?) -> iter[int]:
    a, b = 0, 1                             if t is not none:
    while true:                                 yield from walk(t.left)
        yield a                                 yield t.value
        a, b = b, a + b                         yield from walk(t.right)
```

* `yield x` hands out one element, `yield from it` all elements of anything a `for` can walk over. `return` ends it. All elements have one type, which is inferred, or
  given as `-> iter[T]`; the first `yield` counts, with int and float as in 2.1. A recursive generator needs the annotation.
* `from typing import Iterator, Iterable, Generator` (also `collections.abc`) gives `Iterator[T]`, `Generator[T]` and
  `Generator[T, None, None]` as other names of `iter[T]`. A bare `iter`, `Iterator` or `Generator` leaves the element to be
  inferred. A parameter `xs: Iterable[T]` takes everything that can be iterated, as if it had no type. As the type of a field, a variable or the
  result of a function without `yield`, `Iterable[T]` says nothing either: the value may be a list.
* `iter(x)` makes an iterator over anything a `for` accepts; of an object with `__iter__` it is what that method returns. `next(it)` gives the next element, or raises `StopIteration` at the
  end; `next(it, default)` gives the default. A yielded none is an element, not the end. A list is not an iterator: `next(xs)` is an error,
  but `next(filter(f, xs))`, also with `map`, `zip`, `enumerate` and `reversed`, works and goes only as far as needed. If the file calls `next(pairs)`, `pairs = zip(a, b)` keeps an iterator
  instead of a list, and so does a field `self.pairs`.
* `for` over an iterator goes on where it stands; a finished one gives nothing. `x in it` asks for elements until it finds `x`.
* An error raised in the body reaches whoever asked for the element, and ends the generator.
* A generator that is left half way frees its variables with its last reference. Its `finally` blocks and `with` files run
  when the loop that made it ends (`for x in gen()`, also in `yield from`), on `it.close()`, and otherwise with its
  last reference; the last case not on JavaScript (section 10). An error raised there cannot reach anybody and
  is written to stderr, except by `close()` and the end of a loop, which raise it. `yield` inside `finally` is an error.
  No `except` sees that the generator is left: Python raises `GeneratorExit` there, which a bare `except:` around the `yield` catches. Only `except GeneratorExit` in a generator that gets values
  works, and only for `close()`.
* A generator can get values, too: `x = yield v` waits for what `g.send(x)` brings, `g.throw(e)` raises an error at the `yield`, and `r = yield from g()` gives what `g` returned, which is also the
  `value` of the `StopIteration` at its end. Such a generator is an object of its own class; where an `iter[T]` is needed, only its elements count. `Generator[Y, S, R]` names the three types; without
  it they are inferred. As the type of a variable, a field, a parameter or the elements of a list it says nothing: the generator itself tells them.
  * `next(g)` sends nothing. If the function tests the value (`(yield x) or 1`, `while (v := (yield x)) is not none`), or only prints it, it gets none there. If it needs one, as in `total += yield`, the `yield` raises a TypeError.
  * `yield` can stand in any expression that is evaluated once, not in one half of `a and b` or in a comprehension.
  * All generators that a `try` asks for values have to return the same type if its `except StopIteration as e` uses `e.value`.
* Functions of the library that take a list or an iterable also take a generator and do not store its elements if the task does not
  need it: `sum min max any all in` run in constant memory, `any all in next` stop as soon as the answer is known. `xs.extend(g)`, `xs += g`,
  `s.update(g)` and `d.update(g)` add each element before they ask for the next one. `map`, `filter`, `enumerate` and `zip` of a generator, or of an object of a class
  with `__iter__`, are generators; of other things they are lists. In `for x in map(f, xs)`, `any(map(f, xs))`, `x in map(f, xs)`, `next(filter(f, xs))` and the like `f` is called for
  one element at a time in any case.
* Where a generator and a list meet, as in `return gen() if live else [1, 2]`, `[[7], gen()]` or two classes whose method `rows` has a `yield` in one and returns a list in the other, the values are of type `Json` (8.3), and the generator stays one: a loop over it goes step by step.
* A generator is compiled to a class whose fields are the variables that live across a `yield`. In a `for` that makes it itself
  it needs no memory allocation and costs about as much as the loop written by hand.
* The functions of `itertools` (8.10) give generators, as in Python.

### 5.2 Coroutines

The call of an `async def` function only makes a `coroutine[T]`, where `T` is the type of its result. `await c` runs it and is
the result; while `c` waits, other tasks run. `asyncio` (8.14) starts the first coroutine and lets several run side by side.

```
import asyncio

async def price(name: str, delay: float):
    await asyncio.sleep(delay)
    return len(name) * 10

async def main():
    tea = await price("tea", 0.1)
    print(tea, await asyncio.gather(price("rice", 0.2), price("soup", 0.1)))

asyncio.run(main())
```

* `await` is an expression with the precedence it has in Python and may stand anywhere in the body of an `async def`: in arguments, conditions, f-strings,
  list, set and dict comprehensions. The order of evaluation stays left to right. It takes coroutines, tasks, futures and objects whose `__await__` returns
  that of one of these: `def __await__(self): return self.load().__await__()`. In other functions, lambdas and generator expressions it is an error.
* `async for x in it` walks over an asynchronous generator or an object with `__aiter__` and `async def __anext__` (which ends with `raise StopAsyncIteration`), also in comprehensions.
  `async with` calls `async def __aenter__` and `__aexit__`. `@asynccontextmanager`, `aclosing(x)`, `aiter(x)` and `anext(x)` exist.
* An `async def` with `yield` is an asynchronous generator, `async_iter[T]`. When nobody needs it any more before its end, `asyncio` closes it a little later, as in Python, and at the latest when `run` ends
  (on JavaScript mostly there, see 10); `await g.aclose()` closes it at once. It finds a `GeneratorExit` at its `yield`, which `except Exception` lets pass. Two tasks that ask the same generator for
  an element at the same time get a `RuntimeError`. It cannot be sent values (`asend`, `athrow`).
* Errors go through `await` to the caller like through a call. A cancelled task finds `asyncio.CancelledError` at its `await`; its `finally` blocks run and may await something. `except Exception` lets it pass.
* The result type is inferred as for other functions, or given: `async def f() -> int` gives an `int` to those who await it. `Coroutine[Any, Any, T]` and `Awaitable[T]` are `coroutine[T]`,
  `AsyncIterator[T]`, `AsyncIterable[T]` and `AsyncGenerator[T, None]` are `async_iter[T]`; as the type of a parameter they also accept everything else that can be awaited or walked over.
* A coroutine that is neither awaited nor given to anybody gets the warning `this coroutine never runs`, and so does an `async` function that is passed on as a callback without a result. A
  coroutine used as if it was its result is an error whose help says `await`. One that is printed or made a text gets a warning. Awaiting one twice raises `RuntimeError`.
* Decorators (6.1) work on `async def` functions; `wrapper` is `async` or returns the coroutine. Methods, static methods, class methods, properties and functions inside other functions can be `async`.
* Like a generator, a coroutine is compiled to a class that remembers where it stopped. Programs without `async` contain nothing of all this.

`match`:

```
match shape:                     match n:
    case Circle(r): ...              case 0: ...
    case Rect(w, h) if w == h: ...   case 1 | 2: ...
    case Empty: ...                  case _: ...
```

Patterns: literals, `_`, names (bind, or name a variant without payload), variants with sub-patterns, tuples, `none`, class names with
optional binding (`case Dog(d)`), lists `[]`, `[x, 1]`, `[first, *rest]`, `[_, *_]` (one star; `rest` is a new list), dicts `{"kind": "circle", "r": r}` (these keys exist;
others may too; `**rest` at the end is a new dict with them), `p | q` with the same names on both sides, `p as name`. `(a, b)` also matches a list of two and may stand without parentheses: `case 0, *rest:`. Data classes, NamedTuples and classes with `__match_args__ = ("x", "y")`
match by position and by name: `case Point(0, y)`, `case Point(x=0)`. A name with dots that is no class or variant is a value: `case Config.LIMIT:`, `case math.pi:`, `case self.limit:`. `case True:` takes only `True`, not the 1 in a `Json`. `case str(s)`, `case int() | float()`, `case dict()` ask for a basic type. They, `case None` and patterns for lists and dicts also sort the values
of a `Json` (8.3). In a function without a type for the parameter, cases that the type of a call cannot match are left out: `def show(x): match x: case str(): ... case [a, *_]: ...`. A match over an `enum` must cover every case or have `_`; the error lists the missing
ones. For an `Enum` class, a bool or an optional that is a warning, and an error with `--strict`. Other types need no `_`; nothing happens when no case fits. Brace form: `match x { case 1 { ... } case _ { ... } }`.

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
* The names of a class body may be used further down in it: `SIZE = LIMIT * 2`, `def f(self, n=SIZE)`. In `width = width + 1` the second `width` is the one outside of
  the class. The values there and the default values of the methods are computed once, where the class is defined, in the order of the text as in Python (`size = limit * 2`, `_ids = itertools.count()`), and every object starts with it; only a list, dict or set behind a type
  (`items: list[int] = []`) and a value that uses something defined further down are made for every object, so `next = Node()` in the body of `Node` is an error. `__slots__` is accepted and means nothing.
  Statements such as `if`, `for` or `print(...)` cannot stand there.
* The type of a field without annotation is the type of its default or of the first value assigned in `__init__`, possibly from the
  arguments of the first constructor call. `sound = "woof"` in a subclass gives an inherited field another default there.
* Every field must have a value when `__init__` ends. Fields of number, bool, str, list, dict, set and optional type
  start with 0, false, "", empty, none. If `self` is used as a whole before the others are assigned (`self.state = self.idle`), reading one of them too early raises AttributeError; with `--strict` this is an error.
* An attribute may get its first value later, as in Python: in another method (`self.start = time.time()` in `__enter__`) or in code outside the class (`node.seen = True`).
  It is a field of the class like the others, with one type. Reading it before raises `AttributeError: 'Timer' object has no attribute 'start'`, `hasattr(self, "start")`
  tells whether it has a value, and `getattr(self, "start", 0)` gives the other value then. If the program also assigns none to it, reading it before gives none and `hasattr`
  is false for none. A name that nothing reads and that is almost the name of another field is a typing mistake and an error. Structs, frozen classes and classes of the library
  get no new fields, and with `--strict` no class does.
* `__init__` may leave fields to methods that it calls, as in `self.reset()`. A method called before all fields have a value may only read those that have one.
* Methods may be overridden; calls dispatch on the dynamic type. An override must have the same parameter types (unannotated ones
  take the types of the base method) and a compatible return type. It may have other default values and more parameters with defaults: a call uses the defaults of the method that runs, and
  arguments that it does not take raise a `TypeError`. Results that are not declared grow to a common type (2.1), so
  `Rect.area` returning an int gives a float when `Circle.area` does. `super().m(...)` calls the base version.
* A method that every subclass has with the same number of parameters can be called on the base class without a declaration there
  (`class Shape: pass`, `for s in shapes: s.area()`), and a field that every subclass has can be read. The methods behind operators, loops, calls and `with` count too:
  `sorted(shapes)`, `len(self)` and `self[i]` in a mixin. On an object of the base class
  itself that panics with `NotImplementedError`. A method of the base class with nothing but `pass`, `...` or a text in it gives none, as in Python, when an object without an override may run it.
  An object of a class without `__bool__` and `__len__` counts as true, also when subclasses have them.
* `shapes[2].side = 5` where only one subclass of the element type has `side` gets a warning, and the running program raises an `AttributeError` for other objects;
  from there on the variable has the type of the subclass. When several subclasses have the member but not all, it is an error: test with `isinstance` first.
* A class, an enum or an import inside a function belongs to the whole file. Such a class cannot use the variables of the function.
* A class or an enum inside a class (`class Stack:` with `class _Node:`) is `Stack._Node`, in the class also `self._Node` and `cls._Node`, and for its siblings in the class body the short name.
  A subclass cannot replace it by another class of that name if the base class uses it through `self` or `cls`.
* `f.calls = 0` next to `def f` keeps a value with the function, and `f.calls += 1` inside it changes it. Only the name in the `def` knows it. What a decorator gives its `wrapper` (`wrapper.calls = 0`) is read
  as `add.calls` where `@counted` stands above the function `add` of a module; methods and functions inside others have no such attributes.
* `a == b` with objects of a base class calls the `__eq__` of the class they have, also that of a data class.
* `@static` methods have no `self` and are called as `Type.name(...)`, or through an object, where the class of the object decides. Class-level constants: `const MAX = 10` in a class body.
* `legs = 4` in a class body is a field of every object, and `Dog.legs` its default; a subclass may give an inherited field another default. When the program
  changes it through the class (`Dog.count += 1`, `cls.count = 0`), or reads something there that is not a literal, and never assigns it through an object, there is
  one variable for the class, as in Python. `ClassVar[T]` asks for that. `Dog.sound = "wuf"` outside of the body makes such a variable, too. `items = []`, `table = {}` or `seen = set()` without a type is one list, dict or set for all objects too,
  until an object gets its own (`self.items = []`). A class with a type parameter makes a new one for every object. `self.legs`, `type(self).legs` and `cls.legs` give the value of the class that the object has,
  also where a subclass says `legs = 2`, and `type(self).count += 1` changes the variable of that class, which has its own from then on. A property of a subclass may stand for an attribute of the base class and the other way round.
* A class in a variable (`for c in [Square, Tri]`, `kinds["s"]`, `kind: type[Shape]`) makes objects, `c.__name__` is its name, and `c.sides`, `c.make()` read its attributes and call its class methods and static methods.
  `c.sides = 3` changes the variable of the class that `c` stands for, if the bodies of the classes name it: `for c in (Square, Tri): c.sides = 0`, `def setup(cls, n): cls.sides = n`, `kinds["s"].sides += 1`. An ordinary method is called with the name of the class, `Shape.area(obj)` (4), not as `c.area(obj)`.
* Special methods: `__init__ __del__ __str__ __repr__ __eq__ __lt__ __hash__ __len__ __contains__ __getitem__ __setitem__
  __iter__ __next__ __call__ __bool__ __neg__ __abs__ __add__ __sub__ __mul__ __div__ (alias __truediv__) __floordiv__ __mod__ __pow__` and the
  reflected `__radd__ __rsub__ __rmul__ __rdiv__`. `a += b` is `a = a.__iadd__(b)` if the class has that method (`__isub__`, `__imul__`, ... likewise),
  else `a = a + b`.
* `return NotImplemented` in the method of an operator says that it does not know the other operand. `==` then asks the other object, and two that both do not know are equal only if they are the same;
  `+` and the like ask the other operand if the first one does so for everything of that type; else comes Python's TypeError. An operand of a subclass with its own `__radd__` is asked first. As a value `NotImplemented` does not exist.
* `x[1:3]` of an object calls `__getitem__` with a `slice`, which has `start`, `stop`, `step` (none where nothing was written) and `indices(n)`; `isinstance(i, slice)` asks for it. `x[1, 2]` passes a tuple, `x[:, 1]` a tuple
  with a slice, and `__setitem__` and `__delitem__` get the same. `cut = slice(0, 2)` and then `xs[cut]` works for lists and strings too.
* `class Stack(list)` and `class Settings(dict)` (the base classes `UserList` and `UserDict` of `collections`) make objects that have the methods and operators of a list or a dict
  and those of the class. `super().__getitem__(k)` and `dict.__getitem__(self, k)` call the original method, `__missing__(self, key)` gives what is not there, and
  `self.__dict__ = self` makes the entries attributes. Where a `dict` or a `list` is expected, as an argument, for `**settings`, in `isinstance(x, dict)`, such an object and those of `OrderedDict`,
  `defaultdict` and `Counter` stand for the one inside: a change through it is seen by the object. Like every class without `[T]` it holds values of one type, or of several as `Json`. `str`, `int`, `set`, `tuple` ... cannot be inherited from.
* `__init_subclass__(cls, ...)` of a base class runs at the definition of every class that inherits from it; `class Csv(Exporter, kind="csv")` passes `kind`, and `cls.kind = kind` in it
  sets a variable of the new class. `__delattr__`, `__getattribute__`, `__class_getitem__` and the methods of descriptors (`__get__`, `__set__`, `__set_name__`) do not exist: defining one is an error
  that names the way to do it.
* `def __new__(cls, ...)` says which object a call of the class gives: a new one, made by `super().__new__(cls)` or `object.__new__(cls)`, or one that it has kept. It gets the arguments of the call, and `__init__` runs after it every time, as in Python.
  It must give an object of `cls`, not one of another class and not none.
* `class Db(metaclass=Single):` A metaclass, `class Single(type):`, may have only values (`_instances = {}`) and the method `__call__(cls, *args, **kwargs)`, which runs for every call of `Db` and of its subclasses; `super().__call__(*args, **kwargs)` makes the object.

```
class Config:                                   class Single(type):
    _one = None                                     _instances = {}
    def __new__(cls):                               def __call__(cls, *args, **kwargs):
        if cls._one is None:                            if cls not in cls._instances:
            cls._one = super().__new__(cls)                 cls._instances[cls] = super().__call__(*args, **kwargs)
        return cls._one                                 return cls._instances[cls]
```

* The constructor, `update()` and `setdefault()` of a class below `UserDict` go through its `__setitem__`, `get()` and `in` through `__getitem__` and `__contains__`; those of `class Settings(dict)` do not, as in Python.
* `__getattr__(self, name)` is called for `x.name` when the class has no such field or method, `__setattr__(self, name, value)` for every `x.name = value`, in `__init__` and the constructor of a data class too;
  `super().__setattr__(name, value)`, `object.__setattr__(self, name, value)` and `self.__dict__[name] = value` in it set the field. The class of the object decides, also where the variable has the type of a base class of the same file. Both are compiled once for every name in the program:
  `name == "size"`, `name.startswith("_")` and `name in FIELDS` are known then, and `return getattr(self._target, name)` hands every attribute on with its own type and every method with
  its parameters. `hasattr(x, "name")` and `getattr(x, "name", default)` ask `__getattr__`. `setattr(x, name, value)` and `getattr(x, name)` with a name that the program computes ask them, too; values are `Json` then. A name that `self._target` does not have raises an `AttributeError`
  where `hasattr`, a default or an `except` waits for it, elsewhere it is an error of the compiler. Whether a field has been set before cannot be found out: `hasattr(self, name)` in `__setattr__` is an error.
* `__rmul__ = __mul__` in a class body gives a method of the same class a second name, and `__repr__ = lambda self: ...` or `area = lambda self, k=2: ...` is a method.
* `int(x)` and `float(x)` call `__int__` and `__float__`; `xs[x]` and `range(x)` call `__index__`. A static method `__from__(value)` lets a type accept values of other types wherever it is
  expected: they are converted with it.
* `__del__` runs exactly when the last reference disappears (native and wasm). JavaScript never calls it.
  At the end of the program, globals that reach a class with `__del__` are released first, the newest first; using one of
  them in a later `__del__` panics.
* Struct parameters are copies; assigning to a struct parameter's field changes the copy. Methods that modify `self` need an assignable receiver.
  When the variable or field it is stored in is assigned meanwhile, `self` is the new value. On an element of a list or dict that the
  method itself makes longer or shorter, changes to `self` are stored when it returns, and dropped if the element was removed.
* Enum variants are written `Shape.Circle(1.0)`, or `Circle(1.0)` when the name is not otherwise defined. Payload-free
  enums convert with `int(e)`; `e.name` is the variant name; `Shape.values()`, or only the name of the enum (`for c in Color`, `len(Color)`, `x in Color`),
  lists the values of a plain enum. `is` and `==` are the same for them.
* Python's `class Color(Enum):` with members `RED = 1` is such an enum with a `value`: `Color.RED.value`, `Color(1)` (`ValueError` if there is none), `Color["RED"]` (`KeyError`).
  `str` gives `Color.RED`, `repr` gives `<Color.RED: 1>`. `auto()` counts on. All values have one type. The members of `IntEnum` stand for their number wherever one is needed, `print` shows the number;
  `StrEnum`, `class C(str, Enum)` and `class C(int, Enum)` work alike. `@unique` means nothing. A member may use earlier ones; one with the value of an earlier member is another name of it.
  Methods, properties and `_missing_` are allowed. `__init__(self, mass, radius)` may only name the parts of the value: `self.mass = mass`. An enum without members may be a base.
  `Enum("Color", "RED GREEN")` does not exist. A `dict` with `StrEnum` or `IntEnum` keys is read with members, not with plain values.
* `class Perm(Flag):` with `READ = auto()` gives `|`, `&`, `^`, `~`, `in`, iteration over the members that are set, `Perm(3)` and `Perm["READ"]`; `IntFlag` also stands for its number.
* `class Point(NamedTuple):` is a frozen `struct` that also unpacks (`x, y = p`), takes an index (`p[0]`), a slice and `len`, has an order, equals the plain tuple, also as a key, and has `_replace`, `_asdict`, `_make`, `_fields`.
  `Point = namedtuple("Point", "x y", defaults=[0])` is a generic one: the types of the fields follow from each call. The names must be written out. A list, set or dict as default belongs to all tuples, as in Python. No class can inherit from a NamedTuple,
  but `class Point(namedtuple("Point", "x y")):` adds methods.
* `extend T:` adds methods to any type, including built-in and generic ones (`extend list[T]:`, `extend str:`).
* `class D(A, B)` has several base classes. Names are looked up in Python's order (C3; an order that does not exist is an error), and `super()` goes on in that order: in a method of
  `A` it means `B` when the object is a `D`. The fields and methods of all of them belong to `D`, and a `D` fits wherever an `A` or a `B` is expected: in `list[B]`, as an argument, in `isinstance`
  and `match`. `ABC`, `object`, `Generic[T]` and `Protocol` may stand among them. A class that is only meant as a part of others may use what they have; its methods are checked there,
  and `if hasattr(super(), "save"):` asks whether another class follows that has the method.
  `def __init__(self, a, **kw): super().__init__(**kw)` works, with arguments of any types, and what is left over at the end is an error. A new object must run the
  `__init__` of every base class whose fields need a value. Two base classes may not have a method of the same name with other parameters unless `D` has its own.
  A class with a method that `Exception` has, too (`__init__`, `__str__`), stands before the exception class: `class NotFound(Tagged, AppError)`. Enums, structs and named tuples have no other base class.
  A field or a method of an object whose static type is a further base class costs a test of its class; everything else is as fast as with one base class.
* `D.__mro__`, `D.mro()` and `D.__bases__` list the classes, for `[c.__name__ for c in D.__mro__]` or to print them. They cannot be called or compared, and `type(x).__mro__` does not exist.
* `ABC`, `object`, `Generic[T]` and `Protocol` beside a base class mean nothing,
  except that the empty methods (`def draw(self): ...`) of a class with `Protocol` are abstract. A class of the same file that has all methods of the protocol
  gets it as its base if it has no other one. A parameter with a protocol as its type accepts every class with these methods. An attribute (`name: str`) in a protocol may be a field, a class attribute or a property of the class; where
  objects are stored, as in `list[Stage]`, a `float` of the protocol has to be a `float` in the class.

### 6.1 Decorators

The names below need no import; importing them as in Python is fine.

* `@staticmethod` = `@static`. `@classmethod` methods get the class as `cls`: `cls(...)`, `cls.other()`, `cls.count`, also for the subclass they are called with.
* `@property` methods are read without parentheses. Assigning is an error unless there is `@name.setter`.
* `@abstractmethod`: creating an object of a class that does not define all of them is an error.
* `@dataclass`: `repr` as `P(x=1, y=2)`, `==` by value, `field(default=, default_factory=, init=, repr=, compare=, hash=, kw_only=)`, `__post_init__` (which may add fields), and the options `order`, `frozen` (assigning
  to a field is an error; the object is hashable), `eq`, `repr`, `unsafe_hash`, `kw_only`; `_: KW_ONLY` too. `slots` means nothing. `object.__setattr__(self, "x", 1)` sets a field of a frozen object. A subclass may repeat a field to give it another default. Fields of a base
  class that is no data class are no parameters of the constructor.
* `dataclasses.replace(p, x=2)`, `asdict(p)`, `astuple(p)` take the fields of the class that the object has. `asdict` gives a `dict[str, T]` if all fields have the type `T`, else a `dict[str, Json]`. `fields(p)` and `fields(Point)` list the fields, each with `name` and `type`:
  `{f.name: getattr(p, f.name) for f in fields(p)}`. `is_dataclass(x)` takes an object or a class.
* `@cache`, `@lru_cache`, `@lru_cache(maxsize=n)`: the results are remembered, those of `lru_cache` for the last `maxsize` calls (128 without it, `none`: all). Parameters must be hashable; a method also remembers its object.
  `f.cache_info()`, `f.cache_clear()`, `f.cache_parameters()` and `f.__wrapped__(...)` need the name of the function or method (`Grid.best.cache_info()`); a variable with the function does not have them. A function that is called with
  arguments of different types has one cache of `maxsize` results for each; `f(1)` and `f(1, 2)` are one entry if 2 is the default value. `fast = cache(slow)` works for a function of the same file.
* `@singledispatch`: `@show.register` above `def _(x: int):`, `@show.register(int)` and `show.register(int, function)` in the same file, outside functions, choose the function by the type of the first argument, the closest class first. `show.dispatch` and `singledispatchmethod`
  do not exist.
* `@cached_property`: a property that is computed when it is read for the first time and then kept, for every object on its own. It cannot be assigned or deleted.
* `functools.partial(f, 1, end="!")` is a function that needs only the other parameters of `f`. A name that stands for it (`g = partial(f, 1, end="!")`) keeps
  their names and defaults, and `g(2, end="?")` replaces a value that was given by name. Passed on as a value it takes the ones without a default by position, or any arguments where the program calls it in several ways.
  `f` may also be a function that the compiler does not know, a parameter for example; a name given to `partial` cannot be given again then.
* `@contextmanager` (`@asynccontextmanager` for an `async def`): a function with one `yield` becomes something for `with` (`async with`). The block runs where the function waits at its `yield`, and an error of the block is raised there.
* `@override`, `@final` and `@total_ordering` are accepted and mean nothing.
* In front of a class also stands a function that is called with the class behind the definition. It may return the class, `@register`, `@registry.add("dog")`, also after `cls.legs = 4`, or something else to call, a function or an object with `__call__`:
  after `@singleton` a call `Db("a")` runs the function that `singleton` has returned, while `Db` in an annotation still is the class. It may also give the class methods and values, in statements of its own and not below an `if` or `for`:

  ```python
  def counted(cls):
      first = cls.__init__
      def init(self, *args, **kwargs):
          first(self, *args, **kwargs)
          cls.count += 1
      cls.__init__ = init
      cls.count = 0
      cls.hello = lambda self: f"{cls.__name__} {cls.count}"
      return cls
  ```

  Functions of its body, lambdas, `property(f)`, `staticmethod(f)` and `setattr(cls, "hello", f)` become methods of each class that it stands at, `first(self, ...)` calls the one
  that the class had before or has from its base class. `@tagged("red")`, a function that returns such a decorator, works too. This needs a decorator of the same module that is only used as one. It cannot define a subclass of `cls`, and `@cache` does not work there.
* Every other `@deco` stands for `f = deco(f)`. Without types for its parameters `f` has the types of its first call. The decorator is compiled once for each use with the types of `f`, so it may be written as in Python:
  `def wrapper(*args, **kwargs)` gets the parameters of `f`, `f(*args, **kwargs)` passes them on, `f.__name__` is the name. `@wraps(f)` or `update_wrapper(wrapper, f)` gives it to `wrapper`, `update_wrapper(self, f)` to an object. A wrapper that only passes
  `args` and `kwargs` on, or uses them as a key, costs no more than a call. If it looks at them (`print(args, kwargs)`, `len(args)`) and the module calls `f` with arguments by name or leaves some out, it gets them as the call gives them, and the arguments and
  the result are values of any kind (8.3). Only for an `async def`, for a method that has versions in classes above or below, for one of a generic class (these three with a warning), and for calls in another module `args` has the values of all parameters and `kwargs` is empty. A decorated function inside another one may call itself. A decorator with optional arguments, `def debug(fn=None, *, prefix="")` that gives back `deco(fn) if fn else deco` or calls itself in `lambda f: debug(f, prefix=prefix)`, is written as `@debug` and as `@debug(prefix="> ")`. A decorator that only keeps the function in a table and gives it back, `@register("sum", kind="math")`, leaves it as it is; `TABLE[name](*args, **options)` calls
  functions with different parameters, with their default values, and the program checks the number and the names when it runs. When `wrapper` has other parameters than `f`, it must name their types; they become the parameters of `f`. Decorators with arguments, stacked ones, local ones,
  imported ones, decorators for methods and classes with `__call__` work. `__init__`, class methods, methods of generic classes and methods that use `super()` cannot be decorated this way.

## 7. Errors and panics

* `raise ValueError("...")` raises an instance of a class derived from `Error` (`message: str`). `raise "text"` raises
  `Error("text")`. `try/except/else/finally` as in Python; `except A, B as e` and `except (A, B) as e`; a bare `except:` catches every error. `raise ValueError` creates the
  object. `except errors as e` takes a class or a tuple of classes from a variable or parameter. `raise` alone passes the caught error on, and `raise last` with `last: Error?` is a panic when it is none. After `raise A from b` the error has its cause in
  `e.__cause__`, an `Error?`; programs that never read it do not store it.
  `except* A as group` takes the errors that are an `A` out of an `ExceptionGroup` (or a single error, as a group of one); what no handler takes is raised again. An error raised in such a handler goes on alone, without the rest.
  `ExceptionGroup(text, errors)` has `message`, `exceptions`, `split(test)` and `subgroup(test)`, where `test` is a function.
* `Exception` and `BaseException` are other names of `Error`, `IOError` of `OSError`. `sys.exit(status)` raises `SystemExit`: `except Exception` (or `except Error`) lets it pass, as in Python,
  while `except SystemExit`, `except BaseException` and a bare `except:` catch it. Nobody has to: at the end it sets the status of the program. `KeyboardInterrupt` is caught in the same way, and so are
  the classes of a program that name `BaseException` as their base: `class Abort(BaseException)`.
* The same holds in functions that the host calls (events, timers, the frames of a game, handlers of `extern js`): an uncaught error is printed with its position and ends the program with status 1,
  `sys.exit(status)` ends it. After that no other event, timer or frame runs, also on a page.
* Built-in subclasses: `ValueError UnicodeError(ValueError) LookupError KeyError(LookupError) IndexError(LookupError) OSError TypeError
  ArithmeticError ZeroDivisionError(ArithmeticError) OverflowError(ArithmeticError) AssertionError AttributeError NameError SyntaxError StopIteration RuntimeError
  NotImplementedError(RuntimeError) EOFError` (`ParseError` is an older name of `ValueError`). User code raises them; the library raises `ValueError`, `OSError`, and `next(it)` raises `StopIteration`.
* `input()` raises `EOFError` at the end of the input.
* These exist so that programs can name them in `except` or raise them themselves; WeaR never raises them: `KeyboardInterrupt` (Ctrl-C ends the program at once, without `finally`),
  `ImportError ModuleNotFoundError(ImportError)` (a missing module is a compile error), `MemoryError`, `RecursionError(RuntimeError)`, `BufferError ReferenceError SystemError FloatingPointError
  UnboundLocalError IndentationError`, the subclasses `BlockingIOError ChildProcessError InterruptedError ProcessLookupError` of `OSError` and `ConnectionAbortedError
  ConnectionRefusedError ConnectionResetError` of `ConnectionError`, and `Warning UserWarning DeprecationWarning RuntimeWarning FutureWarning`.
* An error keeps the values it is made with, as in Python: `raise ValueError("bad")`, `raise ParseFailed("no digits", 7)`, `raise ValueError(42)`. `str(e)` is the text of one value and the tuple of several, `('no digits', 7)`;
  `repr(e)` is `ParseFailed('no digits', 7)`. That holds for classes without an `__init__` and without fields with a type, for the values given to `super().__init__("no digits", 7)`, and for a class
  whose `__init__` never calls the one above it: it keeps its own positional arguments. A field `message` of the program is a field like any other: after
  `super().__init__(f"{field}: {message}")` and `self.message = message` the text of the error is still the first one.
* `e.args` is the tuple of these values, of type `tuple[str, ...]` as long as all errors of the program have one text. Otherwise it is a tuple of `Json` (8.3) everywhere: `text, place = e.args`. The argument of a `KeyError` is the
  key, and `str(e)` and `print(e)` show its `repr`, `'pen'`. With `--strict`, `e.args` holds only texts. The `code` of a `SystemExit` is a number, or a `Json` if the program also calls `sys.exit("text")` or `sys.exit()`.
* Classes of errors are values: `raise TABLE[code]("text")`. `raise x` with a `Json` raises the error in it, and a `TypeError` if it is none.
* The system reports through `OSError(errno, text, filename)`, printed as `[Errno 2] No such file or directory: 'x'`, with the fields `errno`, `strerror` and `filename`
  (0 and `""` where Python has `None`; `errno` has the numbers of Linux everywhere, see the module `errno`). A NUL in a path is a `ValueError`. Its subclasses are `FileNotFoundError FileExistsError IsADirectoryError NotADirectoryError
  PermissionError TimeoutError ConnectionError BrokenPipeError(ConnectionError)`. The library picks the subclass that fits; `raise OSError(2, ...)` in a program stays an `OSError`.
* An error that nobody catches prints `error: ValueError: text` and the position (`  at main.wr:12`) to stderr and exits with status 1. When the library raised it (or panicked), the position is the line of the program that called the library.
* A wrong index, a missing key, an integer division by zero, a failed `assert` and `a, b = xs` with a list of another length raise `IndexError`, `KeyError`, `ZeroDivisionError`,
  `AssertionError` and `ValueError` in code that runs inside a `try` (or `with`) which can catch them or has a `finally`. So do `s.remove(x)` of a set without `x` (`KeyError`), `chr(-1)`, `1 << -1`, `xs[::0]` and
  `range(a, b, 0)` (`ValueError`), `ord("ab")` (`TypeError`) and adding to a dict or set in a loop over it (`RuntimeError`). The compiler finds the functions that are called from there. Code that no such `try` can reach pays nothing for it: there the
  same mistake is a panic.
* In the same way floats raise Python's errors only where a `try` waits for them: `0.0 ** -1` and `1 / 0.0` (`ZeroDivisionError`), `10.0 ** 400` and `math.exp(1000)` (`OverflowError`), `math.sqrt(-1)` and `math.log(0)`
  (`ValueError`), `int(x)` of nan and the infinities. Elsewhere the result is nan or an infinity.
* What the compiler refuses raises Python's error where a `try` in the same function waits for it, and is a warning there: with `except TypeError` wrong operands, `t[0] = 1` for a tuple or a `str`,
  a wrong number of arguments, an index or a loop over an int, `len(5)`, `sum(5)`, `abs("x")`, `int([1])`, a call of an int; with `except IndexError` `(1, 2)[5]`; with `except ValueError` `a, b = (1, 2, 3)`; with `except AttributeError` a missing attribute; with `except NameError` an unknown name. Creating an object of an abstract class,
  changing a frozen object (`dataclasses.FrozenInstanceError`) and assigning a property without a setter count for `except Exception` and `except:`, too.
* **Panics** are programming errors that nobody catches: these, and always unwrapping none and integer overflow in debug builds.
  They print `panic: text` and `  at file.wr:12` and exit with status 101. Neither `except` nor `finally` sees them.
* Recursion that is too deep is the panic `stack overflow (infinite recursion?)`, not a `RecursionError`. Release builds for native and wasm turn simple recursion into loops, so there
  `def f(n): return f(n + 1)` runs for ever; `--debug` shows the mistake.

## 8. Modules

* `import math` binds the namespace `math`; `import a.b` gives `a.b.f()`; `import a.b as c`; `from math import sqrt, pi`; `from m import *`.
* `import "lib.wr"` / `impor "lib.wr"` brings every name of that file into scope (v1 behaviour). Paths are relative to the
  importing file, then to the working directory.
* `import name` looks for `name.wr`, then `name/mod.wr`, next to the importing file, in the folder of the main file and in the folder of the project; then in the
  standard library, then among the packages (8.13).
* Top-level statements of a module run once, before the statements after the first import that reaches it. Cyclic imports are
  an error that shows the cycle. Names starting with `_` are not imported by `*`. `from __future__ import ...` does nothing.
* `__name__` is `"__main__"` in the main file and elsewhere the name in the first import of the module, `"a.b"` for `import a.b`: `if __name__ == "__main__": main()`.
* `__doc__` is the text at the top of the file, or `none`.
* `export def f(...)` (parameters must have types) makes a function visible to the host: an ES module export, a wasm export, or a C
  function with a generated header. A C function cannot have the name of a word of C or of a function of the C library, such as `log`.
* C and wasm libraries exchange numbers, bool and str. JavaScript also gets copies of lists, dicts (`Map`), sets, tuples, `bytes` (`Uint8Array`; any iterable of
  numbers is accepted) and structs (objects), and class instances that it can only pass back; the `.d.mts` file declares all this. Two exported functions cannot have the same name. Arguments may be left out there
  when the default values are literals; a C header has no default values.
* In `wear run file.wr -v x` everything after the file name belongs to the program, as in Python: `sys.argv[1:]` is `["-v", "x"]`. Options of `wear run`,
  `wear watch` and `wear file.wr` go before the file name: `wear run --release file.wr`. A `--` right after the file name is left out.
  The other commands take options anywhere; `wear bench file.wr -n 5 -- x` gives the program what follows the `--`.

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

### 8.2 Standard modules

`wear doc math` shows the functions of a module. Where a module has the name of a Python module, its functions behave like Python's.

| module | contents |
|---|---|
| `math` `cmath` `random` `statistics` `fractions` `decimal` | numbers, see 8.11 |
| `string` `text` `re` | character classes, `Template`; `wrap dedent table`; regular expressions |
| `hashlib` `hmac` `secrets` `uuid` | `md5 sha1 sha224 sha256 sha384 sha512 pbkdf2_hmac`; random values from the system's secure source; `UUID uuid3 uuid4 uuid5` |
| `base64` `binascii` `zlib` | Base64 (also `urlsafe_`), Base85, Base32, Base16; `hexlify unhexlify`; `crc32 adler32` (no compression) |
| `struct` `array` | numbers as bytes: `pack unpack unpack_from pack_into iter_unpack calcsize Struct`; lists of numbers of one size |
| `difflib` `textwrap` `shlex` | `SequenceMatcher get_close_matches unified_diff context_diff ndiff`; `wrap fill shorten dedent indent TextWrapper`; `split quote join` |
| `types` | `SimpleNamespace(x=1, name="a")`: an object with these attributes; `MappingProxyType` |
| `queue` `sched` | `Queue LifoQueue PriorityQueue SimpleQueue`; `scheduler` |
| `tomllib` | `loads` and `load` give a `Json`, as `json.loads` |
| `ipaddress` `colorsys` `getpass` | addresses and networks of IPv4; RGB, HSV, HLS, YIQ; `getpass getuser` |
| `graphlib` `keyword` `timeit` | `TopologicalSorter`; `kwlist iskeyword`; `timeit repeat Timer` for functions |
| `warnings` `traceback` | `warn simplefilter filterwarnings catch_warnings`; `format_exc print_exc format_exception` |
| `html` `urllib.parse` | `escape unescape`; `quote unquote urlencode parse_qs urlsplit urlparse urljoin` and the like |
| `io` | files in memory: `StringIO`, `BytesIO` |
| `contextlib` | `closing aclosing nullcontext redirect_stdout`; `suppress`, `@contextmanager` and `@asynccontextmanager` are part of the language |
| `asyncio` | tasks that wait side by side in one thread: `run sleep gather create_task wait_for`, queues, locks, `fetch`, see 8.14 |
| `collections` `heapq` `bisect` `itertools` `functools` | collections and iteration, see 8.10 |
| `copy` | `copy(x)`: a new object with the same parts; `deepcopy(x)`: copies the parts too and keeps what is shared or cyclic. A class can define `__copy__(self)` and `__deepcopy__(self, memo)`. Generators, files and locks raise `TypeError` |
| `operator` | the operators as functions: `itemgetter(0)`, `attrgetter("name")`, `methodcaller("strip")`, `add mul lt eq not_ ...` |
| `json` `csv` `encoding` | `parse`/`stringify` (also `loads`/`dumps`), CSV (also `reader writer DictReader DictWriter Sniffer` and dialects; the rows of a `DictReader` are `dict[str, str]`, or `dict[str, Json]` when the program stores other values in them), base64, hex, URL encoding, `sha256`, `crc32` |
| `os` `os.path` `pathlib` `shutil` `glob` `fnmatch` `tempfile` | files and folders, see 8.4 |
| `sys` `platform` `errno` `subprocess` | the process, the system, other programs, see 8.5 |
| `multiprocessing` `concurrent.futures` `queue` `threading` | work on several cores, see 8.12 |
| `time` `datetime` `calendar` | clocks, dates, months as text, see 8.6 |
| `argparse` `getopt` `configparser` `logging` `pprint` | command lines, INI files, log messages, large values in lines |
| `testing` `unittest` `typing` | assertions and test suites; names that Python programs import, without effect |
| `http` | a small HTTP server (native, js and wasm in Node) |
| `game` | window, drawing, keys, mouse, sound (native, web) |
| `web` | elements, events, timers, `fetch`, `localStorage` (js, web) |

Where `game`, `web` and `http` differ between the hosts:

* On a page, `input` opens a dialog. It shows the question with what was printed since the last one, because the page is not drawn meanwhile.
* Keys of `game` are places on a US keyboard, with the same names everywhere: `"w"` and `"W"` are one key, so are `"="` and `"+"`. A name without a key raises `ValueError`.
* The pixels of a `game.Image` are released with its last reference in native programs, and some time later, by the garbage collector of the browser, on a page.
* `game.text` of native programs knows ASCII only and has its own letters; a page uses a font of the browser.
* A browser plays no sound before the first click or key on the page. Sounds from before that are lost, except those of the last tenth of a second.
* `web.load` gives `none` and `web.save` does nothing where the browser keeps no data (a frame with `sandbox`, no room left).
* Without a page, that is in Node, `game.window` and the functions of `web` for elements raise an error that says so.
* `http.serve` waits until the program is stopped, and raises `OSError` when it cannot listen. In Node it blocks the timers and other callbacks of the program as well. Native programs refuse
  a request body of unknown length (`transfer-encoding: chunked`) with status 411, Node takes it.

Where these modules differ from Python:

* `hashlib`, `base64`, ... take `bytes` or `bytearray`, never text: write `text.encode()`. The type of `hashlib.sha256()` is `hashlib.Hash`.
* `Template.substitute(name=value)` works like in Python although there is no `**kwargs`; the values, also those of a dict literal, may have several types. The
  same holds for the dict or the list of pairs of `urlencode`. A bool becomes `true`.
* `parse_qs` and the functions that split URLs take text only. The results can be unpacked and indexed; `hostname`, `port`, `username`, `password` may be none.
* `UUID` has no `int` (it needs 128 bits), and there is no `uuid1`. `html.unescape` knows all names of HTML 5.
* The format of `struct.unpack` and the type code of `array` say of which types the values are, so they stand in the program: in the call, in a name that gets one value (`HEADER = "<IH"`, `POINT = struct.Struct("<2d")`),
  or as `f"<{n}I"` and `"<" + "H" * n` with codes of one type. `calcsize` and `pack` take any format. A `"Q"` from 2**63 raises `OverflowError`. `array("i", b"...")` reads bytes, there is no `fromfile` and `buffer_info`.
* `SimpleNamespace` takes names with values, or gets its attributes in the lines directly after `n = SimpleNamespace()`; later ones and `**options` are not possible.
* A queue never waits, for there are no threads: `get()` of an empty and `put(x)` to a full one raise `Empty` and `Full` at once.
* `tomllib` gives dates and times as texts (`str(datetime)`). `ipaddress` has no IPv6. `getpass` shows the input on Windows. There is no class `shlex`.
* `re` has the syntax of Python (3.13), also named groups, look-around, `(?(1)a|b)`, `a++`, `(?>...)` and `(?i:...)`, and its error messages. Flags are ints. `finditer` gives a list. With several groups
  `findall` gives tuples, if the pattern is written in the call or in `NAME = ...`. A group without a part in the match is none in `m.groups()` and `m.groupdict()`, `""` in `re.split`, and `""` in `m[1]` and `m.group(1)`
  unless the function compares it with none (`m[1] is None`; `unit = m[1]` and then `if unit is None`) or shows it directly (`print(m[1])`, `f"{m[1]}"`): there it is none. Patterns are texts, not `bytes`; `{m,n}` counts to 1000 at most,
  and `\N{...}` does not exist.
* `csv` ends lines with `\n` unless `lineterminator` says otherwise. A dialect is a class derived from `csv.Dialect`, an object or a name. `DictReader` ignores fields without a name, and `QUOTE_NONNUMERIC` does not make numbers when it reads.
* `traceback` knows the line of the last `raise`, not the calls that led to it. `format_exc` and `print_exc` belong inside `except`. `warnings` do not say where they come from; `category` of a recorded one is a name.
* `timeit` takes functions, not program texts. The nodes in `e.args[1]` of a `graphlib.CycleError` are texts.
* `secrets` and `uuid4` raise `OSError` if the host has no secure source. On JavaScript `randbits(k)` and `randbelow(n)` are limited to the 53 bits of an int.

### 8.3 JSON

`json.loads(text)` gives a `Json`. Its kind is only known when the program runs, and it behaves as the value inside does: `j["name"]`, `j[0]`, `j[1:]`,
`j.get(name, default)`, `for x in j`, `x in j`, `len(j)`, `j["n"] += 1`, `j["name"].upper()`, `j["tags"].append("x")`, `f"{j['price']:.2f}"`, `j["flags"] & 4`, comparison, use as a key.

* Where a `str`, `int`, `float`, `bool` or an optional one of these is needed a `Json` can stand: `name: str = j["name"]`, `math.sqrt(j["x"])`, `", ".join(j["tags"])`. The value
  is checked: another kind raises TypeError, and only a `T?` accepts null. An `int` fits a `float`, and a `float` without a fraction an `int`.
* An operator with a `str` or `float` on the other side gives that type, otherwise a `Json`; where objects with operators stand among the values (`"a" + row["owner"]` and its `__radd__`) always a `Json`. `total = 0` with `total += j["n"]` later is a `Json`, too, so that a float can be added.
* A list or dict inside does not turn into a `list[str]` by itself, for changes to the copy would be lost: write `list(j["tags"])`, `dict(j["sizes"])`, `set(...)`, `sorted(...)`.
  Functions of the library take a `list[Json]` for a `list[str]`, as they do not change it: `", ".join([r["name"] for r in rows])`.
* `Item(**j)` hands the names of an object on as arguments (6).
* `int(j)`, `float(j)`, `str(j)`, `bool(j)` convert as in Python; `as_int()`, `as_str()`, `as_list()` ... check the kind and raise ValueError. A missing name raises KeyError, a wrong index IndexError, and what the
  kind of the value does not have a TypeError or AttributeError with Python's text (`'int' object is not subscriptable`, `'int' object has no attribute 'upper'`).
* `del j["name"]`, `j is None`, `j["on"] is True`, `isinstance(j, dict)`, `type(j).__name__` and `match` (5) look at the kind of the value. A `Json` counts as true if the value inside does.

`loads` raises `JSONDecodeError` with Python's text and `msg`, `pos`, `lineno`, `colno`, and reads `NaN` and `Infinity`; `parse` says what it expected and takes only what the JSON standard allows.
`dumps` has `indent` (a number or a text), `sort_keys`, `separators` and `ensure_ascii`. `default=function` and `cls=Encoder` (a class derived from `JSONEncoder` with a method `default`) are asked for values that JSON does not know. They see the values that stand in the call, in lists
and dicts with elements of one type and in `asdict(x)`; everywhere else give the class a method `to_json`. `JSONDecoder` and `object_hook` do not exist.

Where a `Json` is expected every value is accepted: numbers, bool, str, none, lists, tuples, sets, dicts, objects and functions.

```
import json
person = {"name": "Budi", "age": 20, "tags": ["a", "b"]}     # dict[str, Json]
print(json.dumps(person))
```

**Values of several types.** No import is needed for `row = {"name": "Ann", "age": 30}` or `[1, "two", none]`: where int, float, bool, str, none, lists, tuples, sets, dicts, objects and functions
meet in one list, dict, field or function result whose type is not declared, the type is `Json`, in the example `dict[str, Json]`. The compiler warns once per file, because mistakes with such
values show only when the program runs; a module that imports `json`, `csv`, `logging`, `pprint` or `unittest`, or has annotations such as `dict[str, Any]`, gets no warning. The rest of the
program keeps its types and its speed.

* A declared type stays as it is: with `xs: list[int] = []`, `xs.append("x")` is an error. `wear run --strict` treats all of this as errors.
* **Objects** among data, `{"id": 1, "owner": player}`, stay the same objects: `row["owner"].hp -= 1` changes `player`. Fields, methods, operators, `len`, `in`, `for`, indexing
  and `isinstance` work on them; which class it is, is found out when the program runs. Objects of classes with a common base in one list do not need this: the list has the type of the base.
  `json.dumps` writes objects with `to_json(self)`, and asks `default=` for others.
* **Functions** among data, `{"title": "Main", "action": start}`, and functions with different parameters in one table, `{"add": add, "neg": neg}`, can be called with positional and named arguments, `*xs` and `**d`.
  A call that does not fit raises TypeError with Python's text. Functions of the library and functions behind a variable take no names in such a call.
* **Sets, and dicts with other keys than texts**, `{1: "a", "b": 2.5}`, `{1, "x"}`, keep their kind and have their operators: `row["perms"] & need`, `row["ids"] |= {3}`; a set is written by `dumps` only through `default=`.
  A `{}` inside takes any keys if the program stores some there: `state = {"n": 1, "seen": {}}`, then `state["seen"][3] = "x"`.
* A variable whose first value is a text or a number and that later gets a value out of a `Json`, `port = 80`, then `port = config["port"]`, is a `Json`, too.
* A variable that is a number on one way and a text on the other, `x = 1`, then `if ok: x = "a"`, then `print(x)`, holds such values, too. With `x: int = 1` that is an error.
* `if k not in row: return "?"` with `return row[k]` behind it returns a `Json`, and so are the elements of `names = ["x"]` with `names.append(row[k])` and a field that begins as `self.name = ""`.
* `row + 2` with `row = [1, "a"]` is an error of the compiler, `row[1] + 2` a TypeError with Python's text when the program runs.
* `parts = line.split()` with `parts[1] = int(parts[1])` behind it makes `parts` a `list[Json]`; so for other lists and dicts that the library has just made, `m.groupdict()`, `xs.copy()`, `sorted(xs)`.
* Methods without `->` that give an int in one class and a str in another return `Json`. So does `a or b` with an int and a str. `d = {"name": "Ann"}` with `d["age"] = 30` behind it is a `dict[str, Json]`.
* `d.get(k, default)` with a default of another type leaves the type of the dict alone: `ages.get(name, "unknown")` is a `Json`, `dist.get(node, float("inf"))` a float.
* A function that gets `{"user": "ana"}` in one call and `{"user": "bo", "price": 2.5}` in another gets a `dict[str, Json]` in both when it hands the dict on to a function value; the same for `**options`.
* A named tuple in such a value keeps its names and methods, `row["size"].w`, without `_replace` and `_asdict`.
* A tuple in such a value stays a tuple (`isinstance(v, tuple)`, `case tuple(t)`; `case (a, b)` takes lists and tuples, as in Python; `kind()` is `"tuple"`; `dumps` writes an array), and `{"add": add, "div": div}` with functions that return different types has functions that return `Json`.
* A list, set or dict that is put into such a value stays the same object if the program changes it later, under its name, `rec = {"id": 1, "tags": tags}`, then `tags.append("x")`, or through the value, `rec["tags"].append("x")`,
  also in another function; `tags` is a `list[Json]` then. The same for `d["a"] = d["b"] = [3]`, for the argument of a function and for a field, `self.meta = {"items": self.items}`,
  and for a parameter that a function returns next to something else: `if frozen: return tuple(xs)` with `return xs` behind it gives the list of the caller.
  If its type is declared, the value has a copy, and the compiler warns where it sees that this makes a difference.
* `copy.copy` and `copy.deepcopy` copy sets, objects and dicts of any keys inside, too. A value that contains itself is written as `[...]` or `{...}`, and `dumps` raises ValueError for it.

### 8.4 Files and folders

These modules work on every target; on JavaScript and WebAssembly through Node. A browser has no files: there every function that needs them raises
`OSError: [Errno 95] Not supported here, this needs a native program or Node`, while `exists`, `is_file` and the like say false. Everything that only works with the text of a path works
in a browser too. Every function takes a `str` or a `Path`, results have `/` between the names, also on Windows (`os.sep` is `"/"` there too, a folder opened as a file is an `IsADirectoryError`, `os.environ` ignores case), and `listdir`, `glob`, `iterdir` and `walk` give sorted names.

* **`pathlib`**: `PurePath` and `Path` with `/`, `name stem suffix suffixes parent parents parts anchor`, `joinpath with_name with_stem with_suffix relative_to is_relative_to match full_match as_uri`;
  `Path` also has `exists is_file is_dir is_symlink stat samefile absolute resolve expanduser cwd home`, `open read_text write_text read_bytes write_bytes`,
  `touch mkdir rmdir unlink rename replace chmod symlink_to readlink`, `iterdir glob rglob walk`. `repr` says `PosixPath('a')`, as in Python.
* **`os`**: `listdir scandir walk mkdir makedirs rmdir removedirs remove rename replace stat access chmod utime symlink readlink getcwd chdir`, `environ getenv putenv`, `system getpid cpu_count urandom get_exec_path`.
  WeaR's own `read write append args env` are there as well. The result of `stat` has the fields, without an index.
* **`os.path`**: `join split splitext basename dirname normpath abspath realpath relpath commonprefix commonpath expanduser expandvars isabs`, `exists isfile isdir islink getsize getmtime samefile`,
  and `ext`, `stem`, `normalize` of WeaR. `expanduser` knows `~`, not `~name`. `realpath(path, strict=True)` and `Path.resolve(strict=True)` raise for a part that does not exist.
* **`shutil`**: `copy copy2 copyfile copyfileobj copytree copymode copystat ignore_patterns rmtree move which get_terminal_size`. `which` gives `str?`.
* **`glob`** and **`fnmatch`**: `glob(pattern, root_dir, recursive, include_hidden)`, `iglob`, `escape`; `fnmatch fnmatchcase filter translate`.
* **`tempfile`**: `TemporaryDirectory` and `NamedTemporaryFile` for `with`, `mkdtemp mkstemp gettempdir`; `os` has `open fdopen read write close` for the number that `mkstemp` gives. `NamedTemporaryFile()` is a file of text unless its mode has a `b`; Python's default is `"w+b"`.

### 8.5 The process and other programs

* **`sys`**: `argv` (`argv[0]` is the program), `exit`, `platform` (`"linux"`, `"darwin"`, `"win32"` or `"browser"`), `stdin` (`read(size) readline(size) readlines`,
  `for line in sys.stdin`; `\r\n` is read as `\n`), `stdout` and `stderr` (`write writelines flush`; `sys.stdout = out` sends the output of `print` to any object with `write`, until `sys.stdout = sys.__stdout__`), `maxsize`, `version_info` (3.13, the Python whose rules WeaR follows). `sys.exit` raises `SystemExit` (section 7), so `finally` blocks and
  `with` run; `e.code` is an int, 1 when the status was a text. The built-in `exit` and `os._exit` end the program at once.
* **`platform`**: `system machine node release version python_version uname`. **`errno`**: the usual constants and `errorcode`.
* **`subprocess`**: `run check_output call check_call getoutput getstatusoutput` with `CompletedProcess`, `CalledProcessError` and `TimeoutExpired`. A list or tuple of texts goes to the program as it is (write `str(path)` for
  a `Path` among them); a line for the shell needs `shell=True`. A file without `#!` is run by `sh`. `run` takes `input capture_output check cwd env timeout stdin stdout stderr` with `PIPE`, `DEVNULL`, `STDOUT` or an open file.
  Differences from Python: output is always text, `text=True` changes nothing and `.decode()` gives the text itself; `stdout` is `""`, not `None`, when it was not captured; there is no `Popen`. On Windows a program that is a
  `.bat` file needs `shell=True`. In a browser `run` raises `OSError`.

### 8.6 Dates and times

`time` has Python's functions: `time time_ns perf_counter monotonic process_time sleep localtime gmtime mktime strftime strptime asctime ctime` and
`struct_time`. On JavaScript `time_ns()` is too large for an `int`.

`datetime` has `date time datetime timedelta timezone UTC` with all operators and format codes of Python. A time zone is a fixed offset
(`timezone(timedelta(hours=7))`, `timezone.utc`); there is no `zoneinfo`, no class derived from `tzinfo`, and no `fold`.
A `datetime` is not a kind of `date`: `isinstance(x, date)` is false for it. On JavaScript the local zone may be called `GMT+7` instead of `WIB`.

`calendar` has `isleap leapdays weekday monthrange monthcalendar timegm`, the names of days and months, `month prmonth calendar prcal` and the classes
`Calendar` and `TextCalendar`. Days of the week are plain numbers; there is no `HTMLCalendar`.

### 8.7 Command lines

`argparse` works as in Python, with the same help, messages and exit status 2. The result has fields with fixed types:

```
import argparse
parser = argparse.ArgumentParser(description="Copies a file.")
parser.add_argument("source")                                      # str
parser.add_argument("-n", "--times", type=int, default=1)          # int
parser.add_argument("--out")                                       # str?: none if it is not given
parser.add_argument("--tag", action="append")                      # list[str]?
args = parser.parse_args()
print(args.source.upper(), args.times + 1)
```

The compiler reads the calls of `add_argument` for this, so the names must be literals. Parsers may be stored in variables and fields and given to
functions; those that can meet, also a parser and its subcommands, share one class for their results. A field that only some subcommands have is
an error when it is read after another command, as in Python; `hasattr`, `getattr`, `vars` and `in` tell what is there. The type of the result is
`argparse.Namespace` in annotations. `argparse.Namespace(source="a", times=2)` makes one by hand, for example for a test.
If some functions of `set_defaults(func=...)` return a value and others do not, `args.func(args)` gives an optional. Left out: classes derived from `Action`,
`parse_args(namespace=...)`, `get_default`, and `argument_default` with another value than `SUPPRESS`. The help uses `COLUMNS` or 80 columns.

### 8.8 Settings, log messages, large values

`configparser` has `ConfigParser` and `RawConfigParser` with `read read_string read_dict read_file sections options items get getint getfloat getboolean
has_section has_option set add_section remove_section remove_option write`, `config["section"]["key"]`, `fallback=`, both interpolations and Python's errors.
An option without a value reads as an empty text.

`logging` has `basicConfig getLogger debug info warning error critical exception log disable`, `Logger Handler StreamHandler FileHandler NullHandler
Formatter Filter LogRecord` and the levels; `getattr(logging, name)` takes only names of levels. Handlers, formatters and filters can be derived. The arguments of a message may have different types.
`exception(...)` and `exc_info=true` belong inside `except`; the traceback names only the line that raised the error, and `%(funcName)s` is `?`.
There is no `logging.config` or `logging.handlers`.

`pprint` has `pprint pp pformat saferepr PrettyPrinter` with `width indent depth compact sort_dicts underscore_numbers`.

### 8.9 Tests

```
def add(a, b): return a + b

test "adds two numbers":
    assert add(1, 2) == 3

def test_negative():
    assert add(-1, 1) == 0
```

`wear test` runs the tests in the files and folders that are named, or in everything below the current folder: the blocks `test "name":` and the functions called
`test_...` that can be called without arguments, both at the top of a file, and the classes of `unittest`. Other words choose the tests whose name, or whose file's
name, contains all of them: `wear test shop.wr discount`. Hidden folders, `wear_modules`, `node_modules`, `target`, `build` and `dist` are left out, and links to folders are not followed.

* `test` is a keyword only in front of a text on the same line. The text is the name of the test, without values in it, and the block stands at the top of a file.
  All other commands leave the block out of the program; `wear check` and editors check it.
* Every test is a process of its own, as many at a time as there are cores. First the file runs like an imported module, so what stands behind `if __name__ == "__main__":`
  does not run, and then the test. What a test does to global variables, a panic, `exit` or a loop without an end (`--timeout`, 60 seconds) disturbs no other test.
  Programs that a test has started end with it.
* A failed `assert` shows its text, the condition, and the values of a comparison that are not written there already; for `type(x) == T` the type of `x`. What the program printed is shown for failed tests only.
* `await` can stand in a test. A function with a `yield` is a test that runs to its end, unless it has a decorator: then it is made for `with`.
* A file in another folder, like `tests/shop_test.wr`, can import what lies in the folder where `wear test` was started.
* The classes of `unittest` in a file count as one test. `wear test TestAccount.test_withdraw` runs one method.
* `--target native,js,wasm` runs the tests on each of them, `-v` shows every test with its time. The exit status is 1 if a test fails, a file that has tests cannot be compiled, or there are no tests.

#### `unittest`

```
import unittest

class TestAccount(unittest.TestCase):
    def setUp(self):
        self.account = Account(10)

    def test_withdraw(self):
        self.assertEqual(self.account.withdraw(3), 7)
        with self.assertRaises(ValueError) as cm:
            self.account.withdraw(100)
        self.assertIn("only 7", str(cm.exception))

if __name__ == "__main__":
    unittest.main()
```

Output, exit status and the options `-v -q -f -k` and names of tests are those of Python; a traceback has only the line of the test or of the `raise`.
The compiler finds the test classes of the module that calls `unittest.main()`. Differences:

* Each test has a new object, and `setUp` is its constructor: only there it gets fields, and as in `__init__` every field needs a value before
  `self.method()` is called. What `setUpClass` stores in `cls` can be read by all tests.
* `assertRaises` and `subTest` are used with `with` and the names of the errors, or as `assertRaises(ValueError, f, 1)`.
* A comparison that can never be true, like `assertIsInstance("a", int)`, is a compile error, as elsewhere. Only a parameter without a type may be compared with anything: `if node == "root":` is false where a call gives an object.
* `assert` in the module raises `AssertionError`. Every other panic (an index out of range, `x!` of none) ends the whole run.
* There are no `assertWarns`, `mock`, test discovery or async tests (`IsolatedAsyncioTestCase`); call `asyncio.run` in the test.

### 8.10 Collections and iteration

* `collections`: `Counter deque defaultdict OrderedDict ChainMap UserDict UserList` with the methods and operators of Python, and `Heap`, `PriorityQueue`. Keyword arguments become entries:
  `Counter(a=3)`, `OrderedDict(x=1, y=2)`, `c.update(a=1)`. `Counter.get(k)` gives none for a missing key, `c[k]` gives 0. The factory of a `defaultdict` is a type or a function.
  A `defaultdict` keeps its default where a parameter, a result or a field is declared as `dict[K, V]`; as an element, in `list[dict[K, V]]`, it becomes a plain dict.
  `d.update(x)`, `d | x` and `{**x}` take all of them, and `d.update(x)` also takes pairs. Taking entries from either end of a dict (`popitem`, `popitem(last=False)`) takes the same time for every size.
* `heapq`: `heappush heappop heapify heappushpop heapreplace merge nlargest nsmallest`, the last three with `key=`.
* `bisect`: `bisect_left bisect_right insort_left insort_right` with `lo`, `hi` and `key=`.
* `itertools`: all functions of Python. They give generators, so write `list(...)` to print or keep the result. The type of a tuple contains its size: `combinations permutations combinations_with_replacement`
  and `product(xs, repeat=n)` give pairs or triples when the size is the literal 2 or 3, otherwise, like `batched`, `tuple[T, ...]`. `product` takes up to 4 different lists, `zip_longest` up to 3; without `fillvalue` its
  elements are optional. `groupby` yields `(key, [elements])`; `repeat(x, n)` is a list. As in Python, wrong arguments raise at the call and `combinations`, `permutations` and `product` copy their
  input then; the other functions read it bit by bit. `flatten(lists)` is `chain.from_iterable(lists)`.
* `functools`: `reduce cmp_to_key partial cache lru_cache cached_property total_ordering wraps update_wrapper singledispatch` (the last ones: 6.1).

### 8.11 Numbers

* `math`: all functions of Python, and `clamp lerp is_prime ...`. Outside the domain of a function the result is nan or an infinity, as for `/` on floats: `math.sqrt(-1.0)` is nan, `math.log(0.0)` is
  -inf, `math.exp(1000.0)` is inf. Inside a `try` that waits for it they raise `ValueError` or `OverflowError` (section 7); the functions for whole numbers and lists do so everywhere. The last digits of `cbrt` may differ from Python's.
* Complex numbers: `3 + 4j`, `complex(3, 4)`, `complex("3+4j")`, with `+ - * / **`, `==`, `abs`, `real`, `imag`, `conjugate()` and the format specs of Python (3.13). They have no order. A variable that
  starts as `z = 0` is complex if it gets a complex number later, and prints as `0j` then; so is every element of `[1, 2j]`. `cmath` has all functions of Python and raises its errors:
  `cmath.sqrt(-1)` is `1j`, `cmath.log(0)` a `ValueError`.
* `random`: all functions of Python. A seed (an int, float, text or bytes) gives the same numbers as in Python; the last digits of `gauss`, `expovariate` and other results of `log` and `exp` may differ between targets. `Random(seed)` is a generator of its own.
* `statistics`: all functions of Python. Averages, medians and variances of ints are always floats (`mean([1, 3])` is 2.0), because a function has one result type.
* `fractions`: `Fraction(3, 4)`, `Fraction("0.75")`, `Fraction(0.75)`. Numerator and denominator are ints of 64 bits (on JavaScript up to 2**53 - 1): a result that does not fit raises `OverflowError`. That
  happens soon with floats: `Fraction(0.0001)` is the exact value of the float, which needs 66 bits; `Fraction("0.0001")` is 1/10000. A whole exponent gives a fraction, `f ** 0.5` and `f ** other` a float.
  `hash(Fraction(1))` and `hash(Decimal(1))` are not `hash(1)`: among keys of several types in one dict (8.3) they do not find the key 1.
* `decimal`: `Decimal("1.10")` with exact decimal digits, `getcontext().prec`, `localcontext(prec=50)`, `quantize`, all rounding modes, `sqrt exp ln log10`. Results are those of CPython, digit for digit.
  Ints mix with Decimals, floats only in comparisons. There are no `logical_and` ..., `rotate`, `shift` and no `flags` and `traps`: invalid operations, division by zero and overflow always raise, and rounding never does. `DivisionByZero` is a
  `ZeroDivisionError`, not a `DecimalException`. `int(d)` raises `OverflowError` beyond 64 bits. `as_tuple().exponent` of NaN and Infinity is 0.

### 8.12 Work on several cores

A program has one thread. Work for several cores is done by processes with memory of their own, as with Python's `multiprocessing`:

```python
from concurrent.futures import ProcessPoolExecutor

def work(n: int) -> int: return sum(i * i for i in range(n))

if __name__ == "__main__":
    with ProcessPoolExecutor() as ex:              # as many workers as `os.cpu_count()` says
        print(list(ex.map(work, [10, 100, 1000])))
        f = ex.submit(work, 5)
        print(f.result())
```

On Linux and macOS a worker is a copy of the program at the moment when it starts (`fork`), which is when the first tasks need it. It sees all functions and variables as they are then; what it changes there is changed for itself
only. After that it does task after task until the pool ends. Functions, arguments and results travel as bytes.

* **`multiprocessing`**: `Pool(n, initializer, initargs)` with `map starmap imap imap_unordered map_async starmap_async apply apply_async close terminate join`; `Process(target=f, args=(1,), kwargs={"b": 2}, name=, daemon=)` or a
  class derived from it that defines `run`, with `start join is_alive exitcode pid terminate kill`; `Queue SimpleQueue Pipe Lock RLock`, `cpu_count current_process active_children`. A lock can only be released by the process that has it.
  `multiprocessing.pool` has `ThreadPool`, which does each task at once, as `ThreadPoolExecutor` does; `multiprocessing.connection` has the type `Connection`.
* **`concurrent.futures`**: `ProcessPoolExecutor(n)` with `submit map shutdown`, `Future`, `as_completed`, `wait`.
* **What can travel**: numbers, texts, bytes, lists, dicts, sets, tuples, optionals, structs, enums, and objects with their class and fields. An object that is met twice arrives as one object, and a weak reference finds its
  object if that arrives too. Files, generators, locks and pools cannot travel: a program that has them in a result or puts them into a queue does not compile. As arguments they are allowed, and a new worker starts for the task. A function
  cannot travel in a result or a queue if it uses variables of another function (`TypeError`).
* **Which values a task sees**: its arguments as they were when it was given. A named function sees the global variables of the worker, as in Python, so not what the program has changed since the worker started. Lambdas and functions inside others,
  which Python does not accept here, may use any variables: if there are some, a new worker starts, which takes a millisecond or two, more in a program with much memory; tasks that are given together share the new workers. They start when a place is free, so give a value that
  changes as an argument or as `lambda k=k: ...`.
* **Errors** of a task arrive with their class, their fields and the place where they were raised; one that cannot travel becomes a `RuntimeError` whose text names the class. When a worker dies in the middle of a task, `ProcessPoolExecutor` raises
  `BrokenProcessPool` as in Python; a `Pool` raises `ProcessError` for this task, where Python waits for ever, and another worker does the others. An error in a callback is reported on stderr.
* Workers go on by themselves, but callbacks run, and new workers start, only while the program calls the library: `result`, `get`, `wait`, `submit`, ...
* **The end of the program** waits for the tasks of an executor and for processes that are not `daemon`; a `Pool` that is still open is stopped. `os._exit` waits for nothing and stops the workers.
* The names of the arguments in `kwargs` have to be written in the call. There are no `Value`, `Array`, `Manager`, `Event` and `Semaphore`: processes share nothing.

**On Windows, JavaScript and WebAssembly** there are no such copies. The same programs run and give the same results, but the tasks run one after the other in the program itself: those of a pool when they are given, a `Process` when somebody
waits for it or for a queue. Arguments and results are still copied, but global variables that a task changes stay changed, and so does the object of a method (`pool.map(shop.price, xs)`); an `initializer` runs once. Two processes that answer each
other cannot work there (the one that waits raises `RuntimeError`, or `EOFError` at a pipe), a queue with a limit takes more while somebody who may empty it has still to run, tasks read the same `input()`, `timeout` does not stop a
task, `terminate` and `daemon` have no effect on one that runs, and `os._exit` in a task ends the program. `cpu_count` still gives the number of cores.

**`threading`** has only `Lock` and `RLock`, which are always free, and `concurrent.futures` has a `ThreadPoolExecutor` that does each task at `submit` or `map`. That is one of the orders that Python allows for tasks that do not wait for each other.
Threads that share memory do not exist: every reference would cost more, also in programs without threads. For tasks that wait, not calculate, there is nothing to gain from `ThreadPoolExecutor`. **`queue`** has `Queue LifoQueue PriorityQueue
SimpleQueue Empty Full`; `get` on an empty queue raises `Empty` at once, because nobody else could put something into it.

### 8.13 Packages

The project of a program is the nearest folder at or above the main file that has a `wear.toml`. `wear add` puts packages into its folder `wear_modules`, or notes the folder where a
package is; see [PACKAGES.md](../PACKAGES.md) for the commands, the files and the rules for versions.

* `import name` reads `mod.wr` in the folder of the package, else `main.wr`; `import name.part` reads `part.wr` or `part/mod.wr` there, after the package itself, so that `name.f()` works, too.
  `__name__` is `"name"` and `"name.part"`.
* The name of the project itself, in `[package]` of its `wear.toml`, means the project, so that its tests and examples import it as other programs do.
* Files of the program come before the standard library, packages after it: a package cannot hide a standard module, and `wear add` refuses one with such a name.
* A file of a package finds the files of its own package, standard modules and packages, never files of the program; `import "file.wr"` cannot leave the folder of the package.
* `export` in a package does not export from the program that uses it, and `--lang` says nothing about its files.
* All files of a program use the same version of a package. A package lies in `wear_modules` once, also when several others need it.

### 8.14 `asyncio`

One thread runs all tasks. A task runs until its next `await` that has to wait; then the task goes on that has been ready for the longest time. Timers fire in the order of their time. The order is
the one of CPython, and the same on all targets.

* `run Runner sleep gather create_task ensure_future wait wait_for timeout timeout_at as_completed shield to_thread current_task all_tasks iscoroutine isfuture`, the classes `Task Future TaskGroup Queue PriorityQueue
  LifoQueue Lock Event Condition Semaphore BoundedSemaphore Barrier Timeout Handle` and the errors `CancelledError TimeoutError InvalidStateError QueueEmpty QueueFull QueueShutDown BrokenBarrierError` work as in Python.
* `get_running_loop()`, `get_event_loop()` and `new_event_loop()` give the loop with `time call_soon call_later call_at create_task create_future run_until_complete run_forever stop close is_running is_closed`.
  There are no sockets, streams, signals and subprocesses of `asyncio`. `to_thread(f, x)` and `loop.run_in_executor(none, f, x)` call `f` at once, and nobody else runs meanwhile.
* `gather` of coroutines with one result type gives a list; if the types differ, it gives a tuple, which `a, b = await asyncio.gather(f(), g())` unpacks. With `return_exceptions=True` an element is a result or an error:
  `isinstance(r, Exception)`, `r is None`, `match r:` and `type(r).__name__` tell which; used as a result without such a test, an error raises `TypeError`. `gather()` gives an empty list; in `gather(*xs)` something must say
  what `xs` holds, also when it is empty.
* `t: asyncio.Task` leaves the type of the result to be inferred, `asyncio.Task[int]` gives it; the same holds for `Queue`, `Future`. All elements of a queue have one type.
  A list may hold tasks with results of different types, but such a list only serves to wait for them or to cancel them: using one of the results is an error.
* An error in a task that nobody awaits is reported on stderr at the end: `Task exception was never retrieved: Task-3: ValueError: text`. `wear run --debug` also finds tasks that keep each other alive.
* An error in a function that the loop calls (`call_soon`, `call_later`, `add_done_callback`) is reported on stderr, `Exception in callback: ValueError: text`, and the loop goes on. Tasks that still wait when
  the loop is closed for good are reported as well: `Task was destroyed but it is pending: Task-2`.
* If all tasks wait and nothing can wake one of them, `run` raises `RuntimeError`; Python hangs there.
* Ctrl-C ends the program at once, without `finally`.
* `await asyncio.fetch(url, method="GET", body="", headers={})` is an addition of WeaR: it asks a web server and gives a `Response` with `status`, `ok` (200 to 299), `headers` (names in lower case; repeated ones are joined with `, `), `text` and `json()`. It follows redirects. It raises
  `ConnectionError` if there is no answer. Many requests run side by side on JavaScript, in Node (js, wasm) and on pages, where the rules of the browser for other origins hold. Native programs use the program `curl` and make one request at a time;
  the other tasks and timeouts wait meanwhile.

On a web page nothing may block, so there the statement `asyncio.run(main())` returns at once, and `main` starts when the top of the program has ended. The page goes on with the tasks between its events, and
event handlers can start more: `button.on("click", lambda: asyncio.create_task(save()))`. When `main` has ended, the other tasks are cancelled, as after `run` elsewhere, but tasks that handlers start later run on. An error of `main` ends
the program with status 1. `run` as an expression (`x = asyncio.run(f())`) raises `RuntimeError` on a page, because its result would come too late.

## 9. Built-in functions and methods

`print(a, b, sep=" ", end="\n")` (also `cetak x` / `print x` without parentheses), `eprint(...)`, `input(prompt="") -> str` (`EOFError` at the end of the input),
`len`, `str`, `repr`, `int(x)` (from a number: truncates; from str: raises ValueError with the text of Python; infinities give the largest or smallest int and nan gives 0, also in `round`, `floor` and `ceil`, but see section 7 for `try`; only the digits 0 to 9 count, also for `Decimal` and `Fraction`), `int(text, base)` (2 to 36, or 0 for the prefix in the text), `float(x)`, `bool(x)`, `i32(x)` ... (wraps), `abs`, `min`, `max`
(2+ arguments or an iterable; `key=`, `default=`), `sum(xs, start=0)`, `round(x) -> int` (ties to even), `round(x, n)` (a float; an int stays an int), `floor`/`ceil -> int`, `pow(a, b)`, `pow(a, b, mod)`, `divmod`, `sorted(iterable, key=, reverse=)` (a key may be an optional: none comes first),
`reversed(list)`, `list(iterable)`, `set(iterable)`, `dict(list of pairs)`, `dict(a=1, b=2)`, `range`, `enumerate(xs, start=0)`, `zip` (up to 5 iterables, `strict=true`), `map(f, xs)` (up to 3 iterables), `filter(f, xs)`, `filter(none, xs)` (as values: lists, or generators if an argument is one, see 5.1), `iter(x)`, `next(it)`, `any`, `all`, `ord`, `chr`, `hex`, `bin`, `hash` (of ints and whole floats as in Python; the hash of a text is the same in every run), `id`, `ascii`, `callable(x)` (known when the program is compiled),
`type(x)` (see 4; `print` shows its name, `int`), `args() -> list[str]`, `exit(code=0)`, `panic(msg)`, `read_file(path)`, `write_file(path, text)`, `append_file(path, text)`, `file_exists(path)`.

**str** (as in Python): `upper lower casefold swapcase title capitalize strip lstrip rstrip split rsplit splitlines partition rpartition join replace find rfind index rindex
count startswith endswith removeprefix removesuffix center ljust rjust zfill expandtabs translate encode format format_map isdigit isdecimal isnumeric isalpha isalnum isspace isupper islower
istitle isascii isidentifier isprintable`, `str.maketrans`. Only here: `repeat reverse chars bytes contains is_empty to_int -> int? to_float -> float?`. `find`, `index`, `count`,
`startswith` ... take `start` and `end`; `startswith`, `endswith` a tuple of texts too. The table of `translate` is a dict from code points to texts, code points or none, as
`str.maketrans` makes it; its values have one type. Case and character classes follow Unicode 15.1 (`"ß".upper()` is `"SS"`); only `isprintable` and `repr` take code points without a character for printable.
The fields of `format_map` are names, without `.attribute` and `[index]`. `int("٣")` is a ValueError: numbers in text have ASCII digits.

**bytes**: `b"..."`, `bytes(n)`, `bytes([1, 2])`, `bytes(text, "utf-8")`, `text.encode(encoding="utf-8", errors="strict")`, `data.decode(encoding, errors)`, `str(data, encoding)`,
`bytes.fromhex(text)`, `data.hex(sep, bytes_per_sep)`, `int.from_bytes(data, "big")`, `n.to_bytes(length, "big")`; `+ * in == <`, indexing (an int), slicing (bytes), and the methods of `str` that
make sense for bytes. `bytearray` has the same and `append extend insert pop remove clear reverse`, `ba[i] = x`, `ba[a:b] = data`, `del`; `*=` and `+=` change it in place. Encodings: `utf-8 utf-8-sig utf-16 utf-16-le utf-16-be
latin-1 ascii`; `errors`: `strict ignore replace backslashreplace xmlcharrefreplace`; errors are `UnicodeEncodeError` and `UnicodeDecodeError`, both `ValueError`. A `bytearray` is copied
where `bytes` are expected; text is not converted. There is no `%` for bytes and no `memoryview`.

**list**: `append` (`push`), `pop(i=-1)`, `insert remove extend clear index count sort(key=, reverse=) reverse copy contains join(sep) map filter reduce(f, init) any all
first -> T? last -> T? find(f) -> T? sum min max slice swap reserve is_empty`. `sort` is stable.

**dict**: `get(k) -> V?`, `get(k, default)`, `keys values items pop(k) -> V` (a missing key is an error, as with `d[k]`) `pop(k, default)` `setdefault update clear copy contains remove(k) -> bool is_empty`; `dict.fromkeys(keys, value=none)`.
**set**: `add remove` (a missing element is an error, as in Python; `discard` ignores it) `discard union intersection difference symmetric_difference issubset issuperset update intersection_update difference_update
symmetric_difference_update clear copy contains is_empty` (`union`, `intersection` and `update` take any number of sets), operators `| & - ^`.
**numbers**: `x.abs()`, `x.to_str()`, `clamp(lo, hi)`; int: `bit_count()`, `bit_length()`, `as_integer_ratio()`; float: `is_integer()`, `as_integer_ratio()`, `hex()`, `float.fromhex(text)`.

Text form (`str(x)`, `print`): ints and bools plainly (`true`), floats as Python prints them (`1.0`, `0.1`, `1e+16`), `none`, containers as in Python with strings quoted by
`repr` (`[1, 'a']`, `{'a': 1}`, `{1, 2}`, `(1, 2)`, empty set `set()`), structs `Vec2(x=1.0, y=2.0)`, enums `Circle(r=1.0)` / `Empty` (unnamed payloads without `name=`), classes `<Dog>` unless they define
`__str__`/`__repr__` or are a `@dataclass`. `str` prefers `__str__`, `repr` and containers prefer `__repr__`, each falls back to the other.

Format specs: `[[fill]align][sign][#][0][width][,|_][.precision][type]` with align `< > ^ =`, types `d n x X b o c f e g % s`, as in Python.

**Files**: `open(path, mode="r", encoding="utf-8", errors="strict", newline=None)` with mode `r`, `w`, `a` or `x`, each also with `+`, gives a `File`: `read(size) readline() readlines()
write(text) writelines(lines) seek(pos) tell() truncate() flush() close()`, `for line in f`, and the fields `name mode closed encoding`. Encodings are `utf-8`, `utf-8-sig`, `ascii` and `latin-1`, `errors` is
`strict`, `ignore`, `replace` or `backslashreplace`. Text that cannot be decoded raises `UnicodeDecodeError`, `write` of text that cannot be encoded `UnicodeEncodeError`. `\r\n` and `\r` are read as `\n`, unless `newline`
is `""` (every end of a line stays), `"\n"`, `"\r"` or `"\r\n"` (only this one ends a line). `\n` is written as it is, also on Windows, unless `newline` is `"\r"` or `"\r\n"`. `a+` starts at the end of the file.
With a `b` in the mode (`"rb"`, `"wb"`, ...) the result is a `BinaryFile`, which reads and writes `bytes`. The type of the file depends on the `b`, so the mode must then be written out in the call.
Reading loads the whole file when it is opened. A file that is never closed is closed with its last reference, and by `exit`; on JavaScript `write` goes to the disk at once.

`print(..., sep=" ", end="\n", file=f, flush=False)`: `file` is `sys.stderr`, an open file or anything with a method `write(text)`.

v1 names: `cetak panjang sama char_at baca_file tulis_file is_quote is_newline quote_char newline_char`.
Indonesian aliases: `masukan`=`input`, `teks`=`str`, `bulat`=`int`, `desimal`=`float`, `rentang`=`range`, `mutlak`=`abs`, `jumlah`=`sum`, `terkecil`=`min`, `terbesar`=`max`, `urutkan`=`sorted`, `bulatkan`=`round`, `keluar`=`exit`.

Built-in names are ordinary names in the outermost scope: user definitions shadow them.

## 10. Differences between targets

* On JavaScript `int` is exact only between -(2^53-1) and 2^53-1. A result outside that range panics with `integer overflow: use the wasm or native target for 64-bit integers`; it is never silently wrong.
  `(a * b + c) % m` with intermediate values outside that range is still exact when the compiler can see the whole expression; a product stored in a variable first panics.
* Release builds on native/wasm wrap on overflow; debug builds panic.
* `__del__` and `weak` depend on deterministic release and are exact on native/wasm; on JavaScript `__del__` never runs and a weak reference stays valid.
* For the same reason a generator that is dropped half way, without `close()` and outside of the `for` that made it, runs its `finally` blocks only on native/wasm. "Made it" includes calls of closures and methods, unless some function
  that could be meant returns a generator which a variable or a field holds.
* An asynchronous generator that is dropped half way is closed a little later on native/wasm, and on JavaScript when `asyncio.run` ends. Only `async for x in rows():`, which calls the function or method `rows` itself, closes it
  a little later there, too.
* A method that changes `self` and appends to the list that holds `self` sees its own changes through the list at once on JavaScript, on
  native/wasm only after it returned.
* Work for several cores runs one task after the other on Windows, JavaScript and WebAssembly, see 8.12.
* Results of `sin`, `exp`, ... may differ in the last digit between math libraries.
