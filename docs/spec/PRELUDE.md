# Contract between sema and the standard library

`std/prelude.wr` is compiled into the outermost scope of every program. Together with `std/<module>.wr` it is
embedded in `wear-sema` with `include_str!`. The library is ordinary WeaR code plus the extensions below, which are
available only in files of the standard library.

## Intrinsics

`__snake_name(args)` is the IR operation `Builtin::CamelName` from `crates/wear-ir/src/hir.rs`:
`__str_find(s, sub, 0)` = `Builtin::StrFind`, `__list_push(xs, x)` = `Builtin::ListPush`. Sema knows the signature of each one.
`T?` results are ordinary optionals. Extra intrinsics that are not IR operations:

| name | meaning |
|---|---|
| `__index_unchecked(xs, i)` | `Index { unchecked: true }` |
| `__cast(x, float)` | numeric `Cast` to the named type |
| `__raise_exit(e)` | never used by library code; reserved |

After a file operation failed (`__write_file`, `__read_bytes`, `__list_dir`, ...), `__file_error()` is its error number, with the numbers of Linux on every system. `__os_error(code, path)` makes the
right subclass of `OSError` from it. `__write_file(path, text, how)`: `how` is 0 for new contents, 1 to append, 2 if the file must not exist yet.

## What sema does itself

* Syntax-directed work: operators on numbers and bools, `str` operators through `StrConcat/StrEq/StrCmp`, `for` over the forms listed in the
  specification, `print`, `eprint`, f-strings, `str(x)`, `repr(x)`, `type(x)`, conversions (`int(x)`, `float(x)`, `bool(x)`, `u8(x)`, ...), `range`, `isinstance`-style tests,
  constructors, `args`, `exit`, `panic`, `assert`.
* **Synthesised members** for tuples, structs, enums and optionals, when the user did not define them: `__eq__`, `__lt__` (tuples: lexicographic), `__hash__`, `__repr__`,
  copying. The generated code follows the text formats in LANGUAGE.md section 9.
* Conversion of `T` to text: `str(x)` looks for `__str__`, then `__repr__`; `repr(x)` the other way round. Numbers, bools and strings map directly to `*ToStr` builtins.
  `repr` of a string is the prelude function `__repr_str(s)`.

## What the prelude does

Every method of a built-in type, special methods included, is found by ordinary method lookup in `extend` blocks:

```
extend list[T]:
    def __len__(self) -> int: return __list_len(self)
    def append(self, x: T): __list_push(self, x)
    def __eq__(self, o: list[T]) -> bool: ...
    def __repr__(self) -> str: ...
    def map(self, f): return [f(x) for x in self]
```

* Sema lowers `a == b` on list/dict/set to `a.__eq__(b)`, `a < b` to `__lt__`, `x in xs` to `xs.__contains__(x)`, `a + b` on lists to `__add__`, `len(x)` is the prelude
  function `def len(x) -> int: return x.__len__()`, `xs * n` is `__mul__`, set operators are `__or__ __and__ __sub__ __xor__`, slices are `__slice__(lo, hi, step)` on
  str/list where missing parts are passed as `none` (parameters of type `int?`). `d[k]`, `xs[i]`, `s[i]` are direct IR operations. `hash(x)` calls `__hash__`.
* `extend` on a constrained type is allowed: `extend list[str]: def join(self, sep: str) -> str`. The most specific block wins.
* Built-in functions such as `min`, `max`, `sum`, `sorted`, `map`, `any`, `round`, `divmod`, `read_file` and all v1/Indonesian aliases are prelude functions.
  Aliases use `alias name = existing`, a std-only declaration that also works for functions sema handles itself (`alias cetak = print`, `alias teks = str`).

## Generators

* The class `iter[T]` is the type of every generator. Sema finds it by name; its first field `__state` belongs to the compiler
  (`crates/wear-sema/src/generators.rs`): 0 at the start, n while the function waits at its n-th `yield`, -1 while it runs and after the end, and -1 - n
  asks it to leave from there and run its `finally` blocks. For every generator function there is a hidden class derived from `iter[T]`.
* `for` over an `iter[T]` runs the step function of the object, not `__next__`. It returns `T?`, or an optional one-element tuple if `T` is itself optional, so
  that a yielded none differs from the end. `__next__` cannot tell the two apart; use `for` in the library.
* Names used by sema: `__first(xs, n)` (unpacking of things without an index), `__found_in(xs, x)` (`in` without `__contains__`), `iter`, `next`, `StopIteration`.
* A parameter of a library function written `list[T]` or `set[T]` also accepts any other iterable: sema collects it first.
* `x is iter` is a static type test like `x is list`. `map`, `filter`, `enumerate` and `zip` use it to choose between a generator and a list.

## Coroutines

* `coroutine[T]` is the type of what an `async def` gives, `async_iter[T]` that of an asynchronous generator. Sema finds both by name, and their first fields belong to the
  compiler: `__state` as in `iter[T]`, `__value` (the result or the current element), and `__closing` of `async_iter[T]` (it finds a `GeneratorExit` where it stopped).
  `async_iter[T]` also has `__busy`, set while somebody waits for the next element (`__take_turn` and `__end_turn`, which `async for` calls if others may have the generator), and `__keeper`, the event loop
  that closes it when it is dropped: `__del__` hands `aclose()` to `__Keeper.__left`.
* The step function gives a `bool`: whether the end (or an element) is there. If not, the function that awaits it pauses as well, up to `Task` in `std/asyncio.wr`, which calls
  `c.__advance()`. The statement `__pause()` is the innermost of these stops; library only.
* `await x` takes a `coroutine[T]` itself; of other things it awaits `x.__await__()`, or `x.__await_any()` for a task whose result type is not known.
* `crates/wear-sema/src/hoist.rs` moves every `await` inside an expression in front of its statement and keeps the order of evaluation.
* `__Lost` is the type of the results of tasks with different result types in one variable. Only sema makes it, and every use of such a result is an error.
* Names of `std/asyncio.wr` used by sema: `__leave(g)` stands behind an `async for` over a generator that this loop has made; `__begun(g)` and `__over(g)` stand around the body of an asynchronous generator with a `finally`; the statement `run(...)` is `__run_only(...)`, which has no result and so
  works on a web page.

## Std-only language extensions

* **Overloading by argument count**: several prelude functions/methods may share a name if their accepted argument counts do not overlap. `min`/`max` with more than two
  positional arguments fold over the two-argument version.
* **Static type tests** (also available to user code in generic functions): `x is int`, `x is str`, `x is list`, `x is dict`, `x is float`, ... on a value whose static type is
  not a class is decided at compile time; the branch that is not taken is not type-checked. `x is list` matches every `list[...]`. Likewise
  `__has_method(x, "name")` and `__is_object(x)` (a class or struct) are compile-time bools, and so is `__wants_eof()` (a file of the program names `EOFError`).
* Functions that sema calls for Python syntax: `int(text, base)` is `__int_base(text, base)`, `zip(*rows)` is `__columns(rows)`, `dict.fromkeys(...)` is `__dict_fromkeys(...)`,
  `a.union(...)` with other things than one set is `__union_all(a, [...])` (also `__intersection_all`, `__difference_all`, `__update_all`), `type(x).__name__` of a generic class is `__short_name(...)`.
* `struct __Tuple[T]` is `tuple[T, ...]`, `struct frozenset[T]` holds a set. Both have `__from__`, so that fixed tuples and sets fit where they are expected.
* `combinations(xs, 2)` is `_combinations_2(xs)` when the module has a function of that name; likewise for 3, for `permutations` and `combinations_with_replacement`, and for
  `product(xs, repeat=2)`. So the size of the tuples is known. `f.name(...)` for a function `f` of a module is `_f_name(...)`: `chain.from_iterable`.
* `x.__cmp__(y, equality: bool) -> float` compares with values of other types, or of the same type when there is no `__lt__`: a number below, equal to or above 0, or nan when the two
  have no order (then only `!=` is true). `equality` tells `==` and `!=` from the others. `y < x` asks `x` too, with the sign turned. `Fraction`, `Decimal` and `Counter` use it.
* Named arguments of `dict`, `Counter`, `OrderedDict`, `defaultdict` and their `update` are entries of a dict (`data.rs::named_as_dict`).
* Overloads are chosen by the number of arguments, functions and methods alike; those that lack a parameter named in the call are left out. An overload with `*args` comes last: it takes what no other one fits.
* Names that mean something only in a decorator, base class or annotation (`dataclass`, `ABC`, `cache`, `ClassVar`, ...) are not declared anywhere: `decorate.rs` knows them
  (`PYTHON_NAMES`), and importing them from a library module gives no error. `std/abc.wr`, `std/dataclasses.wr` and `std/enum.wr` exist only for the import.
* `with`: the parser writes it as a `try` that calls the methods `__enter` and `__exit` of the opened value; sema replaces them by `__enter__`/`__exit__` or by nothing and
  `close` (`stmts.rs`, `calls.rs::with_method`). `__error_kind`, `__maybe_error` and `__no_trace` make the arguments of `__exit__`; `@contextmanager` uses `__Thrown` and `__Context`.
* `enums.rs` turns `class Color(Enum)` into an `enum` with the static methods `__of__` (`Color(1)`) and `__named__` (`Color["RED"]`); `__plain__` marks enums that stand for their value.
  `class Perm(Flag)` becomes a frozen struct over `__Flag`. A type with the methods `__is_none__` and `__is_kind__(name)` (`Json`) answers `x is None`, `isinstance(x, dict)` and `case str(s)` when the program runs.
* `Json.Other(x)` holds a value that JSON does not know: `_Held[T]` in `json.wr` for objects, sets and dicts with other keys than texts, `_Function` for functions. `check/things.rs` decides which of them a value
  becomes. The checker notes which types `T` are held at all; operators and fields of a `Json` try those (`dynamic.rs`, `attrs.rs`). A function gets a wrapper `(list[Json], dict[str, Json]) -> Json`;
  `__by_name` puts the arguments of a call to the parameters that the wrapper knows, with Python's messages for those that do not fit.
* `open_attrs.rs` gives every class the methods `__vars __dir __get_attr __set_attr __has_attr` when a program uses `vars(x)`, `dir(x)` or `getattr(x, name)` with a name that is not written out. `@more` is the
  field for names that no class declares.
* `2j` is the call `__Imag.literal(2.0)`, and `b"..."` the call `__Octets.literal("...")`, one character per byte. `bytes` keeps its data in the field `__data: list[u8]`, which the library may read but not change;
  `bytes(__Octets(xs))` takes over a list without a copy.
* The tables of letters in `prelude.wr` and the names in `html.wr` are written by `tools/text_tables.py`. They are packed texts, unpacked at the first use, so that
  a program without them pays nothing.
* A last parameter `__named: dict[str, T]` receives every `name=value` of the call that belongs to no other parameter (`string.Template.substitute`).
* The static method `__from__(x)` of a type converts values where that type is expected. If the type of `x` is written, only such values are converted.
* `__entropy()` gives 32 random bits of the system's secure source, or -1 if there is none.
* `Error` and its subclasses are declared in the prelude. `__uncaught(e: Error)` prints `error: Class: message` and the position to stderr and exits with status 1; sema wraps `main` with it.
  The text of an error is its field `__text` (`message` belongs to the program); `__given` says that it has an argument, and `__more` holds other arguments than one text, see `check/errors.rs`. Classes of the
  library that make their own text call `self.__say(text)` or `super().__init__(text)`.
* `SystemExit` is an `Error` too. If a module of the program contains that name (`Loaded.exits`), `try_blocks` puts `except SystemExit: raise` before each `except Error`; a later handler that
  takes it (`except SystemExit`, `except BaseException`, `except:`) stands there instead. `finish.rs::exit_handlers` removes the ones that can never run.
* `input()` and `sys.stdin` read lines with `__input_line(keep)`, never with `__read_line`: `sys.stdin.read(n)` leaves the rest of a line in `__input_rest`.
* A function or method of the library with a parameter `mode` may have a partner `__<name>_bytes`: sema calls that one when the mode is a literal with a `b` (`open` and `__open_bytes`, `calls.rs::for_bytes`).
* `std/_host.wr` declares what the system offers, for `os`, `shutil`, `subprocess` and others; its C code is `runtime/c/_host_native.c`, its JavaScript `runtime/js/_host.js`. Modules whose name starts with
  `_` can be imported only by the library. A parameter `path` without a type takes a `str` or a `Path`: `__path(path)` is its text.
* In programs that create a `File` or `BinaryFile`, sema calls `__close_files()` before every `__exit(code)`.
* Format specs: `f"{x:spec}"` and `format(x, spec)` call the prelude function `__format(x, spec: str) -> str`; sema passes the literal text. An invalid spec raises `ValueError`.
  The frequent forms (`.2f`, `5`, `<10`, `05d`, ...) are translated at compile time instead (`check/format.rs`), into `__float_to_fixed` and the `__pad_*` functions.

## Passes over the IR that concern the library

* `inline.rs` puts library functions that only return the result of a few builtins into their callers. The copies carry the position of the call.
* `sites.rs` inserts `SiteSet(position)` before statements of the program that call a library function which can panic or raise. The runtimes show that position for
  panics inside the library. `SiteRaise(error, position)` goes before every `raise`; `__uncaught` reads it back with `__site_of(e)`.
