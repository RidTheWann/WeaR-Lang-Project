# The standard library

Written by `tools/library_docs.py` from the source of the library; `wear doc <name>` shows the same in a terminal.
The rules of the language are in [LANGUAGE.md](spec/LANGUAGE.md). Modules with the name of a Python module behave like Python's,
except where section 8 of that document says otherwise.

[abc](#abc) · [argparse](#argparse) · [array](#array) · [asyncio](#asyncio) · [base64](#base64) · [binascii](#binascii) · [bisect](#bisect) · [calendar](#calendar) · [cmath](#cmath) · [collections](#collections) · [collections.abc](#collectionsabc) · [colorsys](#colorsys) · [concurrent](#concurrent) · [concurrent.futures](#concurrentfutures) · [concurrent.futures.process](#concurrentfuturesprocess) · [configparser](#configparser) · [contextlib](#contextlib) · [copy](#copy) · [csv](#csv) · [dataclasses](#dataclasses) · [datetime](#datetime) · [decimal](#decimal) · [difflib](#difflib) · [encoding](#encoding) · [enum](#enum) · [errno](#errno) · [fnmatch](#fnmatch) · [fractions](#fractions) · [functools](#functools) · [game](#game) · [getopt](#getopt) · [getpass](#getpass) · [glob](#glob) · [gpu](#gpu) · [graphlib](#graphlib) · [hashlib](#hashlib) · [heapq](#heapq) · [hmac](#hmac) · [html](#html) · [http](#http) · [io](#io) · [ipaddress](#ipaddress) · [itertools](#itertools) · [json](#json) · [keyword](#keyword) · [logging](#logging) · [math](#math) · [multiprocessing](#multiprocessing) · [multiprocessing.connection](#multiprocessingconnection) · [multiprocessing.dummy](#multiprocessingdummy) · [multiprocessing.pool](#multiprocessingpool) · [operator](#operator) · [os](#os) · [os.path](#ospath) · [pathlib](#pathlib) · [platform](#platform) · [pprint](#pprint) · [queue](#queue) · [random](#random) · [re](#re) · [sched](#sched) · [secrets](#secrets) · [shlex](#shlex) · [shutil](#shutil) · [statistics](#statistics) · [string](#string) · [struct](#struct) · [subprocess](#subprocess) · [sys](#sys) · [tempfile](#tempfile) · [testing](#testing) · [text](#text) · [textwrap](#textwrap) · [threading](#threading) · [time](#time) · [timeit](#timeit) · [tomllib](#tomllib) · [traceback](#traceback) · [types](#types) · [typing](#typing) · [unittest](#unittest) · [urllib](#urllib) · [urllib.parse](#urllibparse) · [uuid](#uuid) · [warnings](#warnings) · [web](#web) · [zlib](#zlib)

## Functions

```
print(a, b, ..., sep=" ", end="\n", file=sys.stdout, flush=false)
    Writes values to standard output or to a file.
eprint(a, b, ..., sep=" ", end="\n")
    Writes values to standard error.
input(prompt="") -> str
    Reads one line; `EOFError` at the end of the input.
len(x) -> int
    Number of characters or elements.
repr(x) -> str
    Text form with strings in quotes.
extend bool
    def to_str(self) -> str
    def abs(self) -> int
    def round(self) -> int
abs(x)
    Absolute value.
min(a, b, ...) / min(xs, key=)
    Smallest value.
max(a, b, ...) / max(xs, key=)
    Largest value.
sum(xs)
    Sum of the elements.
round(x) -> int / round(x, digits) -> float
    Rounds, ties to even.
floor(x) -> int
    Rounds down.
ceil(x) -> int
    Rounds up.
pow(a, b)
    Power, like `a ** b`.
divmod(a, b) -> (q, r)
    Floor quotient and remainder.
sorted(xs, key=, reverse=false) -> list
    New sorted list.
reversed(xs) -> list
    Elements in reverse order.
range(end) / range(start, end, step=1)
    Counts from start (0) up to end, without end.
enumerate(xs, start=0)
    Pairs of position and element.
zip(a, b, ...)
    Walks several sequences together.
map(f, xs) -> list
    Applies f to every element; lazy for a generator.
filter(f, xs) -> list
    Elements for which f is true; lazy for a generator.
any(xs) -> bool
    True if one element is true.
all(xs) -> bool
    True if every element is true.
class iter[T]
    The `yield` where the function waits, 0 before it starts, -1 while it runs and after its end.
    def close(self)
        Runs the `finally` blocks around the `yield` where the function waits, and ends it.
next(it) / next(it, default)
    The next element; raises StopIteration at the end if there is no default.
ord(c) -> int
    Code point of a character.
chr(n) -> str
    Character with the given code point.
hex(n) -> str
    Hexadecimal text, `0xff`.
bin(n) -> str
    Binary text, `0b101`.
hash(x) -> int
    Hash value of a hashable value.
ascii(x) -> str
    `repr(x)` with ASCII letters only.
callable(x) -> bool
    Can `x` be called? Known when the program is compiled.
type(x) -> str
    Name of the type of a value.
args() -> list[str]
    Command line arguments.
exit(code=0)
    Ends the program.
panic(message)
    Stops the program because of a programming error.
open(path, mode="r", encoding="utf-8") -> File
    Opens a file; use it with `with`. Modes: r, w, a, x, with + for both; rb, wb, ... for bytes.
read_file(path) -> str
    Contents of a text file; raises OSError.
write_file(path, text)
    Replaces the contents of a file.
append_file(path, text)
    Adds text to the end of a file.
file_exists(path) -> bool
    Whether the file exists.
super().method(...)
    Calls the version of the base class.
```

## Types

### `str`

```
extend str
    def decode(self, encoding: str = "utf-8", errors: str = "strict") -> str
        Text that Python would give as bytes: the output of a program in `subprocess`.
    def upper(self) -> str
    def lower(self) -> str
    def casefold(self) -> str
        For comparing texts without regard to case: like lower(), but `ß` is `ss`.
    def swapcase(self) -> str
    def capitalize(self) -> str
    def title(self) -> str
    def strip(self) -> str
    def strip(self, chars: str?) -> str
    def lstrip(self) -> str
    def lstrip(self, chars: str?) -> str
    def rstrip(self) -> str
    def rstrip(self, chars: str?) -> str
    def split(self) -> list[str]
    def split(self, sep: str? = none, maxsplit: int = -1) -> list[str]
        At most `maxsplit` splits, from the left; a negative number means all.
    def rsplit(self, sep: str? = none, maxsplit: int = -1) -> list[str]
    def splitlines(self, keepends: bool) -> list[str]
        Lines without their ends, unless `keepends`.
    def splitlines(self) -> list[str]
    def partition(self, sep: str) -> (str, str, str)
    def rpartition(self, sep: str) -> (str, str, str)
    def join(self, parts: list[str]) -> str
    def replace(self, old: str, new: str) -> str
    def replace(self, old: str, new: str, count: int) -> str
    def find(self, sub: str) -> int
    def find(self, sub: str, start: int) -> int
    def find(self, sub: str, start: int?, end: int?) -> int
    def rfind(self, sub: str) -> int
    def rfind(self, sub: str, start: int?, end: int? = none) -> int
    def index(self, sub: str) -> int
    def index(self, sub: str, start: int?, end: int? = none) -> int
    def rindex(self, sub: str, start: int? = none, end: int? = none) -> int
    def count(self, sub: str) -> int
        Non-overlapping occurrences.
    def count(self, sub: str, start: int?, end: int? = none) -> int
    def startswith(self, prefix) -> bool
        `prefix` is a str or a tuple of them.
    def startswith(self, prefix, start: int?, end: int? = none) -> bool
    def endswith(self, suffix) -> bool
    def endswith(self, suffix, start: int?, end: int? = none) -> bool
    def contains(self, part: str) -> bool
    def is_empty(self) -> bool
    def repeat(self, n: int) -> str
    def reverse(self) -> str
    def removeprefix(self, prefix: str) -> str
    def removesuffix(self, suffix: str) -> str
    def isascii(self) -> bool
    def isdecimal(self) -> bool
    def isdigit(self) -> bool
        Also `²` and `①`, which int() does not take.
    def isnumeric(self) -> bool
        Also `½`, `Ⅷ` and `三`.
    def isalpha(self) -> bool
    def isalnum(self) -> bool
    def isidentifier(self) -> bool
        A name as Python understands it; keywords are names too.
    def isprintable(self) -> bool
        Nothing in it that repr() has to write as an escape.
    def isspace(self) -> bool
    def isupper(self) -> bool
        At least one cased character and no character of the other case.
    def islower(self) -> bool
    def istitle(self) -> bool
        Upper case after everything that is not a letter with a case, lower case after such letters.
    def ljust(self, width: int, fill: str = " ") -> str
    def rjust(self, width: int, fill: str = " ") -> str
    def center(self, width: int, fill: str = " ") -> str
    def zfill(self, width: int) -> str
    def expandtabs(self, tabsize: int = 8) -> str
        Every tab goes to the next column that is a multiple of `size`.
    def chars(self) -> list[str]
    def bytes(self) -> list[u8]
        UTF-8
    def encode(self, encoding: str = "utf-8", errors: str = "strict") -> bytes
    def maketrans(a: str, b: str, dropped: str = "") -> dict[int, int?]
    def maketrans(table)
    def translate(self, table) -> str
        Replaces the characters whose numbers are keys of `table` by a text or the character with
        another number; none removes them.
    def format_map(self, values) -> str
        Fills `{name}`, `{name!r}` and `{name:format}` with the values of a dict; `{{` is a brace.
    def to_int(self) -> int?
    def to_float(self) -> float?
```

### `bytes`

```
struct bytes
    def fromhex(text: str) -> bytes
    def maketrans(a: bytes, b: bytes) -> bytes
    def decode(self, encoding: str = "utf-8", errors: str = "strict") -> str
        `errors`: strict, ignore, replace or backslashreplace.
    def hex(self, sep=none, bytes_per_sep: int = 1) -> str
        A separator stands after every `bytes_per_sep` bytes, counted from the right; from the left if that is negative.
    def find(self, sub, start: int? = none, end: int? = none) -> int
    def rfind(self, sub, start: int? = none, end: int? = none) -> int
    def index(self, sub, start: int? = none, end: int? = none) -> int
    def rindex(self, sub, start: int? = none, end: int? = none) -> int
    def count(self, sub, start: int? = none, end: int? = none) -> int
    def startswith(self, prefix, start: int? = none, end: int? = none) -> bool
        `prefix` is bytes or a tuple of them.
    def endswith(self, suffix, start: int? = none, end: int? = none) -> bool
    def split(self, sep: bytes? = none, maxsplit: int = -1) -> list[bytes]
    def rsplit(self, sep: bytes? = none, maxsplit: int = -1) -> list[bytes]
    def partition(self, sep: bytes) -> (bytes, bytes, bytes)
    def rpartition(self, sep: bytes) -> (bytes, bytes, bytes)
    def splitlines(self, keepends: bool = false) -> list[bytes]
        Lines end with `\n`, `\r\n` or `\r`.
    def join(self, parts: list[bytes]) -> bytes
    def replace(self, old: bytes, new: bytes, count: int = -1) -> bytes
    def lstrip(self, chars: bytes? = none) -> bytes
    def rstrip(self, chars: bytes? = none) -> bytes
    def strip(self, chars: bytes? = none) -> bytes
    def removeprefix(self, prefix: bytes) -> bytes
    def removesuffix(self, suffix: bytes) -> bytes
    def translate(self, table: bytes?, delete: bytes = b"") -> bytes
        Without a table only the bytes of `delete` are removed.
    def upper(self) -> bytes
        Letters are those of ASCII; the other bytes stay as they are.
    def lower(self) -> bytes
    def swapcase(self) -> bytes
    def capitalize(self) -> bytes
    def title(self) -> bytes
    def ljust(self, width: int, fill: bytes = b" ") -> bytes
    def rjust(self, width: int, fill: bytes = b" ") -> bytes
    def center(self, width: int, fill: bytes = b" ") -> bytes
    def zfill(self, width: int) -> bytes
    def expandtabs(self, tabsize: int = 8) -> bytes
    def isascii(self) -> bool
    def isdigit(self) -> bool
    def isalpha(self) -> bool
    def isalnum(self) -> bool
    def isspace(self) -> bool
    def isupper(self) -> bool
    def islower(self) -> bool
    def istitle(self) -> bool
```

### `bytearray`

```
class bytearray
    def fromhex(text: str) -> bytearray
    def append(self, x: int)
    def extend(self, xs)
        Bytes or any numbers from 0 to 255.
    def insert(self, i: int, x: int)
    def pop(self, i: int = -1) -> int
    def remove(self, x: int)
    def clear(self)
    def reverse(self)
    def copy(self) -> bytearray
    def decode(self, encoding: str = "utf-8", errors: str = "strict") -> str
    def hex(self, sep=none, bytes_per_sep: int = 1) -> str
    def find(self, sub, start: int? = none, end: int? = none) -> int
    def rfind(self, sub, start: int? = none, end: int? = none) -> int
    def index(self, sub, start: int? = none, end: int? = none) -> int
    def rindex(self, sub, start: int? = none, end: int? = none) -> int
    def count(self, sub, start: int? = none, end: int? = none) -> int
    def startswith(self, prefix, start: int? = none, end: int? = none) -> bool
    def endswith(self, suffix, start: int? = none, end: int? = none) -> bool
    def split(self, sep: bytes? = none, maxsplit: int = -1) -> list[bytearray]
    def replace(self, old: bytes, new: bytes, count: int = -1) -> bytearray
    def strip(self, chars: bytes? = none) -> bytearray
    def lstrip(self, chars: bytes? = none) -> bytearray
    def rstrip(self, chars: bytes? = none) -> bytearray
    def upper(self) -> bytearray
    def lower(self) -> bytearray
    def swapcase(self) -> bytearray
    def capitalize(self) -> bytearray
    def title(self) -> bytearray
    def ljust(self, width: int, fill: bytes = b" ") -> bytearray
    def rjust(self, width: int, fill: bytes = b" ") -> bytearray
    def center(self, width: int, fill: bytes = b" ") -> bytearray
    def zfill(self, width: int) -> bytearray
    def expandtabs(self, tabsize: int = 8) -> bytearray
    def removeprefix(self, prefix: bytes) -> bytearray
    def removesuffix(self, suffix: bytes) -> bytearray
    def join(self, parts: list[bytes]) -> bytearray
    def translate(self, table: bytes?, delete: bytes = b"") -> bytearray
    def maketrans(a: bytes, b: bytes) -> bytes
    def partition(self, sep: bytes) -> (bytearray, bytearray, bytearray)
    def rpartition(self, sep: bytes) -> (bytearray, bytearray, bytearray)
    def rsplit(self, sep: bytes? = none, maxsplit: int = -1) -> list[bytearray]
    def splitlines(self, keepends: bool = false) -> list[bytearray]
    def isascii(self) -> bool
    def isdigit(self) -> bool
    def isalpha(self) -> bool
    def isalnum(self) -> bool
    def isspace(self) -> bool
    def isupper(self) -> bool
    def islower(self) -> bool
    def istitle(self) -> bool
```

### `list`

```
extend list[T]
    def append(self, x: T)
    def push(self, x: T)
    def pop(self) -> T
    def pop(self, i: int) -> T
    def insert(self, i: int, x: T)
    def extend(self, xs: list[T])
    def clear(self)
    def reserve(self, n: int)
    def copy(self) -> list[T]
    def reverse(self)
    def is_empty(self) -> bool
    def slice(self, lo: int, hi: int) -> list[T]
    def contains(self, x: T) -> bool
    def swap(self, i: int, j: int)
    def remove(self, x: T)
    def index(self, x: T, start: int = 0) -> int
    def count(self, x: T) -> int
    def first(self) -> T?
    def last(self) -> T?
    def sort(self, key=none, reverse: bool = false)
        Stable. `key` is called once per element. The sorted elements are written back only at the
        end when `<` or `key` may run user code, so such code never sees a half-sorted list.
    def map[U](self, f: fn(T) -> U) -> list[U]
    def filter(self, f: fn(T) -> bool) -> list[T]
    def reduce[A](self, f: fn(A, T) -> A, init: A) -> A
    def any(self) -> bool
    def any(self, f: fn(T) -> bool) -> bool
    def all(self) -> bool
    def all(self, f: fn(T) -> bool) -> bool
    def find(self, f: fn(T) -> bool) -> T?
    def join(self, sep: str) -> str
    def sum(self)
    def min(self, key=none) -> T
    def max(self, key=none) -> T
extend list[str]
    Sorts in place; `<` on T must not run user code that can reach `xs`.
    def join(self, sep: str) -> str
    def sum(self) -> str
extend list[int]
    The sum of small ints is an int, so that it does not overflow; an empty list gives 0.
    def sum(self) -> int
extend list[float]
    def sum(self) -> float
extend list[f32]
    def sum(self) -> float
extend list[bool]
    def sum(self) -> int
extend list[i8]
    def sum(self) -> int
extend list[i16]
    def sum(self) -> int
extend list[i32]
    def sum(self) -> int
extend list[u8]
    def sum(self) -> int
extend list[u16]
    def sum(self) -> int
extend list[u32]
    def sum(self) -> int
extend list[u64]
    def sum(self) -> u64
```

### `dict`

```
extend dict[K, V]
    def get(self, k: K) -> V?
    def get(self, k: K, default: V) -> V
    def keys(self) -> list[K]
    def values(self) -> list[V]
    def items(self) -> list[(K, V)]
    def pop(self, k: K) -> V
    def pop(self, k: K, default: V) -> V
    def setdefault(self, k: K, default: V) -> V
    def popitem(self) -> (K, V)
        The entry that was added last.
    def update(self, o: dict[K, V])
    def clear(self)
    def copy(self) -> dict[K, V]
    def contains(self, k: K) -> bool
    def remove(self, k: K) -> bool
    def is_empty(self) -> bool
```

### `set`

```
extend set[T]
    def add(self, x: T)
    def remove(self, x: T)
    def discard(self, x: T)
    def pop(self) -> T
        Removes and returns the oldest element.
    def clear(self)
    def copy(self) -> set[T]
    def contains(self, x: T) -> bool
    def is_empty(self) -> bool
    def update(self, o: set[T])
    def intersection_update(self, o: set[T])
    def difference_update(self, o: set[T])
    def symmetric_difference_update(self, o: set[T])
    def update(self, *others: set[T])
    def union(self, o: set[T]) -> set[T]
    def union(self, *others: set[T]) -> set[T]
    def intersection(self, o: set[T]) -> set[T]
    def intersection(self, *others: set[T]) -> set[T]
    def difference(self, o: set[T]) -> set[T]
    def difference(self, *others: set[T]) -> set[T]
    def symmetric_difference(self, o: set[T]) -> set[T]
    def issubset(self, o: set[T]) -> bool
    def issuperset(self, o: set[T]) -> bool
    def isdisjoint(self, o: set[T]) -> bool
```

### `int`

```
extend int
    Every number has the parts of a complex one.
    def real(self) -> int
    def imag(self) -> int
    def numerator(self) -> int
    def denominator(self) -> int
    def conjugate(self) -> int
    def is_integer(self) -> bool
    def as_integer_ratio(self) -> (int, int)
    def abs(self) -> int
    def to_str(self) -> str
    def clamp(self, lo: int, hi: int) -> int
    def floor(self) -> int
    def ceil(self) -> int
    def round(self) -> int
    def to_bytes(self, length: int = 1, byteorder: str = "big", signed: bool = false) -> bytes
        `byteorder` is "big" or "little". A number that needs more than `length` bytes raises OverflowError.
    def from_bytes(data, byteorder: str = "big", signed: bool = false) -> int
    def bit_count(self) -> int
        As in Python: the bits of the absolute value.
    def bit_length(self) -> int
        How many bits the absolute value needs.
```

### `float`

```
extend float
    def real(self) -> float
    def imag(self) -> float
    def conjugate(self) -> float
    def abs(self) -> float
    def to_str(self) -> str
    def clamp(self, lo: float, hi: float) -> float
    def floor(self) -> int
    def ceil(self) -> int
    def round(self) -> int
    def is_integer(self) -> bool
    def as_integer_ratio(self) -> (int, int)
    def hex(self) -> str
    def fromhex(string: str) -> float
```

### `complex`

```
struct complex
    def conjugate(self) -> complex
```

### `Error`

```
class Error
    def args(self) -> tuple[str, ...]
```

### `File`

```
class File
    def readable(self) -> bool
    def writable(self) -> bool
    def seekable(self) -> bool
    def isatty(self) -> bool
    def read(self, size: int = -1) -> str
    def readline(self, size: int = -1) -> str
        The next line with its line break; "" at the end of the file.
    def readlines(self, hint: int = -1) -> list[str]
    def write(self, text: str) -> int
    def writelines(self, lines)
    def flush(self)
    def tell(self) -> int
        Positions count bytes, as in Python.
    def seek(self, offset: int, whence: int = 0) -> int
    def truncate(self, size: int = -1) -> int
        Cuts the file off, here or after `size` bytes; a longer size fills it with "\0". The position stays.
    def close(self)
```

## Modules

### `abc`

Python's `ABC` and `abstractmethod` need no import: every class can have methods marked with
`@abstractmethod`, and then no object of it can be created.

### `argparse`

Python's `argparse`. The compiler gives every parser a class for its results: it reads the calls of
`add_argument` in the program and makes one field with a type for each argument
(`crates/wear-sema/src/argparse.rs`). The methods whose names start with `__` are what it calls.

```
const SUPPRESS = "==SUPPRESS=="
const OPTIONAL = "?"
const ZERO_OR_MORE = "*"
const ONE_OR_MORE = "+"
const REMAINDER = "..."
const PARSER = "A..."
const BooleanOptionalAction = "boolean"
class Namespace
    The base of the classes that hold the results.
class ArgumentTypeError(Error)
class ArgumentError(Error)
class ArgumentParser[N](_Container[N])
    def parse_known_args(self, args: list[str]? = none) -> (N, list[str])
        The result, and the arguments that no `add_argument` describes.
    def parse_args(self, args: list[str]? = none) -> N
    def format_usage(self) -> str
    def format_help(self) -> str
    def print_usage(self)
    def print_help(self)
    def exit(self, status: int = 0, message: str? = none)
    def error(self, message: str)
        Shows the usage and the message and ends the program with status 2.
class FileType
class HelpFormatter
    The text of `--help`. `formatter_class=argparse.RawTextHelpFormatter` takes one of the functions below.
    def format_help(self) -> str
    def add_text(self, text: str?)
    def add_section(self, s: _Section)
    def measure(self, sections: list[_Section])
    def add_usage(self, usage: str?, actions: list[_Action], exclusive: list[_Exclusive], prefix: str)
def RawDescriptionHelpFormatter(prog: str, indent_increment: int = 2, max_help_position: int = 24, width: int? = none) -> HelpFormatter
def RawTextHelpFormatter(prog: str, indent_increment: int = 2, max_help_position: int = 24, width: int? = none) -> HelpFormatter
def ArgumentDefaultsHelpFormatter(prog: str, indent_increment: int = 2, max_help_position: int = 24, width: int? = none) -> HelpFormatter
def MetavarTypeHelpFormatter(prog: str, indent_increment: int = 2, max_help_position: int = 24, width: int? = none) -> HelpFormatter
```

### `array`

Lists of numbers with a fixed size in bytes. The compiler reads the type code, which says what T is, so it has to
stand in the program: `array("i", [1, 2])`.

```
class array[T]
    def append(self, x: T)
    def insert(self, i: int, x: T)
    def extend(self, items)
    def fromlist(self, items: list[T])
    def pop(self, i: int = -1) -> T
    def remove(self, x: T)
    def index(self, x: T, start: int = 0, stop: int? = none) -> int
    def count(self, x: T) -> int
    def reverse(self)
    def tolist(self) -> list[T]
    def tobytes(self) -> bytes
    def frombytes(self, data: bytes)
    def byteswap(self)
        The bytes of every element in the opposite order
    def tounicode(self) -> str
const typecodes = "bBuwhHiIlLqQfd"
```

### `asyncio`

Many tasks in one thread that wait at the same time: for time to pass, for each other, for the net. As in Python an
`async def` function gives a coroutine when it is called. `await` runs it, `create_task` lets it run beside the others,
and `run` starts the first one:
```
import asyncio

async def greet(name, delay):
    await asyncio.sleep(delay)
    return f"Hello {name}"

async def main():
    print(await asyncio.gather(greet("Ana", 0.2), greet("Budi", 0.1)))

asyncio.run(main())
```

A task runs until its next `await` that has to wait; then the next one runs that is ready, in the order in which they
became ready. On a web page nothing can block: there `run` starts the coroutine and returns at once, and the page
goes on with the tasks through its timers.

```
class InvalidStateError(Error)
class QueueEmpty(Error)
class QueueFull(Error)
class QueueShutDown(Error)
class BrokenBarrierError(RuntimeError)
alias TimeoutError = __TimeoutError
alias CancelledError = __CancelledError
const FIRST_COMPLETED = "FIRST_COMPLETED"
const FIRST_EXCEPTION = "FIRST_EXCEPTION"
const ALL_COMPLETED = "ALL_COMPLETED"
class Handle
    A call that is still to come: the result of `call_soon` and `call_later`.
    def cancel(self)
    def cancelled(self) -> bool
    def when(self) -> float
class EventLoop(__Keeper)
    Runs the tasks and calls what is due.
    def time(self) -> float
        Seconds from an arbitrary start.
    def is_running(self) -> bool
    def is_closed(self) -> bool
    def close(self)
    def get_debug(self) -> bool
    def set_debug(self, enabled: bool)
    def call_soon(self, callback, *args, context = none) -> Handle
    def call_later(self, delay: float, callback, *args, context = none) -> Handle
    def call_at(self, when: float, callback, *args, context = none) -> Handle
    def create_future(self)
    def create_task(self, coro, name: str? = none, context = none)
    def run_in_executor(self, executor, func, *args)
        There are no threads: the function runs at once, and the others wait for it.
    def run_until_complete(self, main)
    def run_forever(self)
    def stop(self)
    def shutdown_asyncgens(self) -> coroutine[none]
    def shutdown_default_executor(self) -> coroutine[none]
def get_running_loop() -> EventLoop
def get_event_loop() -> EventLoop
def new_event_loop() -> EventLoop
def set_event_loop(loop: EventLoop?)
def run(main, *, debug = none, loop_factory = none)
    Runs a coroutine and all tasks that it starts, and gives its result. Tasks that are left at its end are cancelled. In a
    web page it only starts the coroutine and returns at once.
class Runner
    `with asyncio.Runner() as runner: runner.run(main())`
    def run(self, coro)
    def get_loop(self) -> EventLoop
    def close(self)
class Future[T](_Waitable)
    A result that somebody will set.
    def result(self) -> T
    def set_result(self, result: T)
    def add_done_callback(self, callback: fn(Future[T]), context = none)
    def remove_done_callback(self, callback: fn(Future[T])) -> int
class AnyTask(_Waitable)
    What all tasks have in common, whatever their results are.
    def get_name(self) -> str
    def set_name(self, name)
    def cancel(self, msg: str? = none) -> bool
        Raises CancelledError where the task waits. The task may catch it.
    def cancelling(self) -> int
        The number of requests to cancel it.
    def uncancel(self) -> int
class Task[T](AnyTask)
    A coroutine that runs beside the others.
    def result(self) -> T
    def set_result(self, result: T)
    def set_exception(self, exception: Error)
    def get_coro(self) -> coroutine[T]?
    def add_done_callback(self, callback: fn(Task[T]), context = none)
    def remove_done_callback(self, callback: fn(Task[T])) -> int
def create_task(coro, *, name: str? = none, context = none)
    A task runs from now on, whether somebody waits for it or not.
def ensure_future(x, *, loop = none)
    A coroutine becomes a task; tasks and futures stay what they are.
def isfuture(x) -> bool
def iscoroutine(x) -> bool
def current_task(loop = none) -> AnyTask
    The task that is running.
def all_tasks(loop = none) -> set[AnyTask]
    The tasks that have not ended, the oldest first.
async def sleep(delay: float)
    Waits for `delay` seconds; 0 lets the others run once. `await sleep(1, x)` gives x.
async def sleep(delay: float, result)
def gather() -> _Gathering[list[str]]
def gather(*aws)
    Runs coroutines side by side and gives their results in the order of the arguments: a list, or a tuple if they have different
    types. The first error is raised here at once; the others go on. With `return_exceptions` the errors stand among the results.
def gather(*aws, return_exceptions: bool = false)
async def wait_for(aw, timeout: float?)
    Waits for `aw`, but not longer than `timeout` seconds: then it is cancelled and TimeoutError is raised.
class Timeout(_Caller)
    `async with asyncio.timeout(5):` cancels its block after that time and raises TimeoutError.
    def when(self) -> float?
    def expired(self) -> bool
    def reschedule(self, when: float?)
def timeout(delay: float?) -> Timeout
def timeout_at(when: float?) -> Timeout
async def wait(fs, *, timeout: float? = none, return_when: str = ALL_COMPLETED)
    Waits for some or all tasks of a list and gives two sets: `done, pending = await wait(tasks, timeout=5)`.
def as_completed(aws, *, timeout: float? = none)
    Gives the results in the order in which they arrive: `for c in as_completed(aws): print(await c)`, or the tasks themselves
    with `async for`.
def shield(aw)
    `await shield(task)`: when the waiting task is cancelled, `task` goes on.
async def to_thread(func, *args)
    WeaR has no threads: the function runs at once, and all others wait for it.
class TaskGroup(_Caller)
    Tasks that belong together: the block ends when all of them have ended. If one fails, the others are cancelled, and the errors come
    as an ExceptionGroup.
    def create_task(self, coro, *, name: str? = none, context = none)
class Lock
    def locked(self) -> bool
    async def acquire(self) -> bool
    def release(self)
class Event
    def is_set(self) -> bool
    def set(self)
    def clear(self)
    async def wait(self) -> bool
class Condition
    def locked(self) -> bool
    async def acquire(self) -> bool
    def release(self)
    async def wait(self) -> bool
    async def wait_for(self, predicate)
    def notify(self, n: int = 1)
    def notify_all(self)
class Semaphore
    def locked(self) -> bool
    async def acquire(self) -> bool
    def release(self)
class BoundedSemaphore(Semaphore)
    def release(self)
class Barrier
    `await barrier.wait()` waits until `parties` tasks do so.
    def parties(self) -> int
    def n_waiting(self) -> int
    def broken(self) -> bool
    async def wait(self) -> int
        The number of the task among those that waited, from 0.
    async def reset(self)
    async def abort(self)
class Queue[T]
    def maxsize(self) -> int
    def qsize(self) -> int
    def empty(self) -> bool
    def full(self) -> bool
    async def put(self, item: T)
    def put_nowait(self, item: T)
    async def get(self) -> T
    def get_nowait(self) -> T
    def task_done(self)
        Says that the work on an element that came out of the queue is done.
    async def join(self)
        Waits until `task_done` was called for every element.
    def shutdown(self, immediate: bool = false)
        From now on `put` raises QueueShutDown, and `get` does when the queue is empty.
class PriorityQueue[T](Queue[T])
    The smallest element comes out first.
class LifoQueue[T](Queue[T])
    The element that came in last comes out first.
class Response
    What the server answered.
    def ok(self) -> bool
    def json(self) -> Json
        The text as JSON; raises ParseError.
async def fetch(url: str, method: str = "GET", body: str = "", headers: dict[str, str] = {}) -> Response
    Asks a web server. Raises ConnectionError if it does not answer. Native programs use the program `curl`, and the other
    tasks wait until it is done.
```

### `base64`

Python's `base64`. The functions take and give `bytes`; what they decode may also be a str.

```
def b64encode(s: bytes, altchars: bytes? = none) -> bytes
    `altchars` are two other characters for "+" and "/".
def b64decode(s, altchars=none, validate: bool = false) -> bytes
    Characters that do not belong to Base64 are passed over; with `validate` they raise binascii.Error.
def standard_b64encode(s: bytes) -> bytes
def standard_b64decode(s) -> bytes
def urlsafe_b64encode(s: bytes) -> bytes
    "-" and "_" instead of "+" and "/", for file names and URLs.
def urlsafe_b64decode(s) -> bytes
def encodebytes(s: bytes) -> bytes
    With line breaks after every 76 characters, as in e-mails.
def decodebytes(s: bytes) -> bytes
def b32encode(s: bytes) -> bytes
def b32decode(s, casefold: bool = false) -> bytes
def b16encode(s: bytes) -> bytes
def b16decode(s, casefold: bool = false) -> bytes
def b85encode(b: bytes, pad: bool = false) -> bytes
def z85encode(s: bytes) -> bytes
def b85decode(b) -> bytes
def z85decode(s) -> bytes
def a85encode(b: bytes, *, foldspaces: bool = false, wrapcol: int = 0, pad: bool = false, adobe: bool = false) -> bytes
def a85decode(b, *, foldspaces: bool = false, adobe: bool = false, ignorechars: bytes = b" \t\n\r\v") -> bytes
```

### `binascii`

Python's `binascii`: hexadecimal, Base64 and CRC-32. Data to decode may also be a str.

```
class Error(ValueError)
class Incomplete(Error)
def hexlify(data: bytes, sep=none, bytes_per_sep: int = 1) -> bytes
def b2a_hex(data: bytes, sep=none, bytes_per_sep: int = 1) -> bytes
def unhexlify(hexstr) -> bytes
def a2b_hex(hexstr) -> bytes
def b2a_base64(data: bytes, newline: bool = true) -> bytes
def a2b_base64(data, strict_mode: bool = false) -> bytes
    Other characters than those of Base64 are passed over, unless `strict_mode`.
def crc32(data: bytes, value: int = 0) -> int
```

### `bisect`

Search in sorted lists.

```
def bisect_left(a, x, lo: int = 0, hi: int? = none, *, key = none) -> int
    First position whose element (or its key) is not smaller than x.
def bisect_right(a, x, lo: int = 0, hi: int? = none, *, key = none) -> int
    First position whose element (or its key) is larger than x.
alias bisect = bisect_right
def insort_left(a, x, lo: int = 0, hi: int? = none, *, key = none)
def insort_right(a, x, lo: int = 0, hi: int? = none, *, key = none)
alias insort = insort_right
```

### `calendar`

Python's `calendar` for text. Weekdays and months are plain numbers: 0 = Monday, 1 = January.

```
const MONDAY = 0
const TUESDAY = 1
const WEDNESDAY = 2
const THURSDAY = 3
const FRIDAY = 4
const SATURDAY = 5
const SUNDAY = 6
const JANUARY = 1
const FEBRUARY = 2
const MARCH = 3
const APRIL = 4
const MAY = 5
const JUNE = 6
const JULY = 7
const AUGUST = 8
const SEPTEMBER = 9
const OCTOBER = 10
const NOVEMBER = 11
const DECEMBER = 12
day_name
day_abbr
month_name
    "" stands for month 0.
month_abbr
class IllegalMonthError(ValueError)
class IllegalWeekdayError(ValueError)
def isleap(year: int) -> bool
def leapdays(y1: int, y2: int) -> int
    How many leap years there are from y1 up to y2, which does not count.
def weekday(year: int, month: int, day: int) -> int
    The calendar repeats after 400 years.
def monthrange(year: int, month: int) -> (int, int)
    The weekday of the first day and the number of days.
class Calendar
    def getfirstweekday(self) -> int
    def setfirstweekday(self, firstweekday: int)
    def iterweekdays(self) -> list[int]
    def itermonthdays(self, year: int, month: int) -> list[int]
        The days of whole weeks; those of other months are 0.
    def itermonthdays2(self, year: int, month: int) -> list[(int, int)]
    def itermonthdates(self, year: int, month: int) -> list[datetime.date]
    def itermonthdays3(self, year: int, month: int) -> list[(int, int, int)]
        The same days as (year, month, day), and with the weekday.
    def itermonthdays4(self, year: int, month: int) -> list[(int, int, int, int)]
    def monthdayscalendar(self, year: int, month: int) -> list[list[int]]
    def monthdays2calendar(self, year: int, month: int) -> list[list[(int, int)]]
    def monthdatescalendar(self, year: int, month: int) -> list[list[datetime.date]]
    def yeardayscalendar(self, year: int, width: int = 3) -> list[list[list[list[int]]]]
class TextCalendar(Calendar)
    def prweek(self, theweek: list[(int, int)], width: int)
    def formatday(self, day: int, weekday: int, width: int) -> str
    def formatweek(self, theweek: list[(int, int)], width: int) -> str
    def formatweekday(self, day: int, width: int) -> str
    def formatweekheader(self, width: int) -> str
    def formatmonthname(self, theyear: int, themonth: int, width: int, withyear: bool = true) -> str
    def prmonth(self, theyear: int, themonth: int, w: int = 0, l: int = 0)
    def formatmonth(self, theyear: int, themonth: int, w: int = 0, l: int = 0) -> str
        `w`: width of a day, `l`: lines per week.
    def formatyear(self, theyear: int, w: int = 2, l: int = 1, c: int = 6, m: int = 3) -> str
        `c`: blanks between months, `m`: months in a row.
    def pryear(self, theyear: int, w: int = 0, l: int = 0, c: int = 6, m: int = 3)
def firstweekday() -> int
def setfirstweekday(firstweekday: int)
def monthcalendar(year: int, month: int) -> list[list[int]]
def week(theweek: list[(int, int)], width: int) -> str
def weekheader(width: int) -> str
def month(theyear: int, themonth: int, w: int = 0, l: int = 0) -> str
def prmonth(theyear: int, themonth: int, w: int = 0, l: int = 0)
def calendar(theyear: int, w: int = 2, l: int = 1, c: int = 6, m: int = 3) -> str
def prcal(theyear: int, w: int = 0, l: int = 0, c: int = 6, m: int = 3)
def timegm(tuple) -> int
    Seconds since 1970 of a time in UTC: what `time.gmtime` gives, or a tuple that begins with year, month, day, hour, minute, second.
```

### `cmath`

Functions for complex numbers, like the module `cmath` of Python. Unlike those of `math` they raise errors:
ValueError outside the domain, OverflowError for a result that is too large.

```
const pi = 3.141592653589793
const e = 2.718281828459045
const tau = 6.283185307179586
const inf = 1.0 / 0.0
const nan = inf - inf
infj
nanj
def phase(z: complex) -> float
def polar(z: complex) -> (float, float)
    Length and angle.
def rect(r: float, phi: float) -> complex
    The number with this length and angle.
def isfinite(z: complex) -> bool
def isnan(z: complex) -> bool
def isinf(z: complex) -> bool
def isclose(a: complex, b: complex, *, rel_tol: float = 1e-9, abs_tol: float = 0.0) -> bool
def sqrt(z: complex) -> complex
def exp(z: complex) -> complex
def log(z: complex) -> complex
def log(z: complex, base: complex) -> complex
def log10(z: complex) -> complex
def sinh(z: complex) -> complex
def cosh(z: complex) -> complex
def tanh(z: complex) -> complex
def asinh(z: complex) -> complex
def acosh(z: complex) -> complex
def atanh(z: complex) -> complex
def acos(z: complex) -> complex
def sin(z: complex) -> complex
    The functions of a circle are those of the hyperbola, turned by a right angle.
def cos(z: complex) -> complex
def tan(z: complex) -> complex
def asin(z: complex) -> complex
def atan(z: complex) -> complex
```

### `collections`

Containers beyond list, dict and set.

```
class deque[T]
    Double-ended queue: adding and removing at both ends takes constant time.
    def append(self, x: T)
    def appendleft(self, x: T)
    def pop(self) -> T
    def popleft(self) -> T
    def first(self) -> T?
    def last(self) -> T?
    def insert(self, i: int, x: T)
    def extend(self, items)
    def extendleft(self, items)
        The last element comes first afterwards, as in Python.
    def count(self, x: T) -> int
    def index(self, x: T, start: int = 0, stop: int? = none) -> int
        ValueError when x is missing.
    def remove(self, x: T)
        Removes the first x; ValueError when there is none.
    def reverse(self)
    def copy(self) -> deque[T]
    def maxlen(self) -> int?
    def rotate(self, n: int = 1)
        Moves the last n elements to the front (to the back for a negative n).
    def clear(self)
    def is_empty(self) -> bool
    def to_list(self) -> list[T]
class DequeIterator[T]
class Counter[K]
    Counts hashable things. A missing key counts 0.
    def add(self, x: K, n: int = 1)
    def update(self, items)
    def subtract(self, items)
    def get(self, x: K) -> int?
    def get(self, x: K, default: int) -> int
    def setdefault(self, x: K, default: int = 0) -> int
    def pop(self, x: K) -> int
    def pop(self, x: K, default: int) -> int
    def popitem(self) -> (K, int)
    def clear(self)
    def copy(self) -> Counter[K]
    def elements(self) -> list[K]
        Every key as often as it was counted.
    def most_common(self) -> list[(K, int)]
        Highest count first; equal counts in the order of their first appearance.
    def most_common(self, n: int?) -> list[(K, int)]
    def total(self) -> int
    def keys(self) -> list[K]
    def values(self) -> list[int]
    def items(self) -> list[(K, int)]
class Heap[T]
    Binary heap: pop() returns the smallest element. Tuples compare element by element, so
    (priority, item) works when the items can be compared too.
    def push(self, x: T)
    def pop(self) -> T
    def peek(self) -> T?
    def is_empty(self) -> bool
    def clear(self)
class PriorityQueue[T, P]
    Items leave in the order of their priority, smallest first; equal priorities first come, first served.
    def push(self, item: T, priority: P)
    def pop(self) -> T
    def pop_entry(self) -> (T, P)
        (item, priority)
    def peek(self) -> T?
    def is_empty(self) -> bool
    def clear(self)
class defaultdict[K, V]
    A dict that creates missing values: `groups = defaultdict(list)`, `groups[k].append(x)`.
    def get(self, k: K) -> V?
        Does not create anything.
    def get(self, k: K, default: V) -> V
    def setdefault(self, k: K, default: V) -> V
    def pop(self, k: K) -> V
    def pop(self, k: K, default: V) -> V
    def popitem(self) -> (K, V)
    def update(self, o)
    def copy(self) -> defaultdict[K, V]
    def clear(self)
    def remove(self, k: K) -> bool
    def keys(self) -> list[K]
    def values(self) -> list[V]
    def items(self) -> list[(K, V)]
    def to_dict(self) -> dict[K, V]
class OrderedDict[K, V]
    A dict that can move its entries. An ordinary dict keeps the order of insertion too.
    def fromkeys(iterable, value = none)
    def move_to_end(self, k: K, last: bool = true)
        To the end, or to the front.
    def popitem(self, last: bool = true) -> (K, V)
        Removes and returns the last entry, or the first one.
    def copy(self) -> OrderedDict[K, V]
    def get(self, k: K) -> V?
    def get(self, k: K, default: V) -> V
    def setdefault(self, k: K, default: V) -> V
    def pop(self, k: K) -> V
    def pop(self, k: K, default: V) -> V
    def update(self, o)
    def clear(self)
    def keys(self) -> list[K]
    def values(self) -> list[V]
    def items(self) -> list[(K, V)]
class UserDict[K, V]
    The base of classes that are a dict where all changes go through `self[k] = v` and `del self[k]`, all
    reading through `self[k]`: a subclass has to write only these anew.
    def get(self, k: K) -> V?
    def get(self, k: K, default: V) -> V
    def setdefault(self, k: K, default: V) -> V
    def pop(self, k: K) -> V
    def pop(self, k: K, default: V) -> V
    def popitem(self) -> (K, V)
        The first entry, other than `popitem` of a dict.
    def update(self, o)
    def clear(self)
    def copy(self) -> dict[K, V]
    def keys(self) -> list[K]
    def values(self) -> list[V]
    def items(self) -> list[(K, V)]
class UserList[T]
    The base of classes that are a list: `class Stack(list)` means it too.
    def data(self) -> list[T]
    def append(self, x: T)
    def extend(self, items)
    def insert(self, i: int, x: T)
    def pop(self) -> T
    def pop(self, i: int) -> T
    def remove(self, x: T)
    def clear(self)
    def copy(self) -> list[T]
    def index(self, x: T, start: int = 0) -> int
    def count(self, x: T) -> int
    def reverse(self)
    def sort(self, key=none, reverse: bool = false)
class ChainMap[K, V]
    Several dicts that are read as one: the first that has a key counts. Changes go to the first dict.
    def new_child(self, m: dict[K, V]? = none) -> ChainMap[K, V]
    def parents(self) -> ChainMap[K, V]
    def get(self, k: K) -> V?
    def get(self, k: K, default: V) -> V
    def setdefault(self, k: K, default: V) -> V
    def pop(self, k: K) -> V
        Of the first dict only
    def pop(self, k: K, default: V) -> V
    def popitem(self) -> (K, V)
    def clear(self)
    def update(self, o)
    def copy(self) -> ChainMap[K, V]
    def to_dict(self) -> dict[K, V]
        The keys of the last dict come first.
    def keys(self) -> list[K]
    def values(self) -> list[V]
    def items(self) -> list[(K, V)]
alias Deque = deque
    Names in the style of the other classes
alias DefaultDict = defaultdict
```

### `collections.abc`

Names for type annotations in Python programs, see the module `typing`.

### `colorsys`

Conversions between RGB and YIQ, HLS, HSV. All parts are numbers from 0.0 to 1.0, except I and Q.

```
def rgb_to_yiq(r: float, g: float, b: float) -> Color
def yiq_to_rgb(y: float, i: float, q: float) -> Color
def rgb_to_hls(r: float, g: float, b: float) -> Color
def hls_to_rgb(h: float, l: float, s: float) -> Color
def rgb_to_hsv(r: float, g: float, b: float) -> Color
def hsv_to_rgb(h: float, s: float, v: float) -> Color
```

### `concurrent`

A package with one module, `concurrent.futures`.

### `concurrent.futures`

Work on several cores, as in Python: `ProcessPoolExecutor` gives its tasks to other processes (std/_process.wr).
`ThreadPoolExecutor` does each task at `submit` and `map`: a program has one thread.

```
FIRST_COMPLETED = "FIRST_COMPLETED"
FIRST_EXCEPTION = "FIRST_EXCEPTION"
ALL_COMPLETED = "ALL_COMPLETED"
class CancelledError(Error)
class InvalidStateError(Error)
class Future[T]
    What will come of a task.
    def result(self, timeout: float? = none) -> T
        `timeout` in seconds
    def exception(self, timeout: float? = none) -> Error?
    def done(self) -> bool
    def running(self) -> bool
    def cancelled(self) -> bool
    def cancel(self) -> bool
        Only a task that no process has begun can be withdrawn.
    def add_done_callback(self, fn: fn(Future[T]))
        `fn(future)` is called when the result is there, at once if it is there already.
    def set_result(self, result: T)
    def set_exception(self, exception: Error)
class ProcessPoolExecutor
    def submit(self, fn, *args)
        The task begins at once if a worker is free. The arguments are copied.
    def map(self, fn, *iterables, timeout: float? = none, chunksize: int = 1)
        `fn(x, y, ...)` for the elements of the iterables, `chunksize` of them in one task.
    def shutdown(self, wait: bool = true, *, cancel_futures: bool = false)
        `cancel_futures` withdraws what no process has begun.
class ThreadPoolExecutor
    def submit(self, fn, *args)
    def map(self, fn, *iterables, timeout: float? = none, chunksize: int = 1)
    def shutdown(self, wait: bool = true, *, cancel_futures: bool = false)
def as_completed(fs, timeout: float? = none)
    The futures as they are finished.
struct DoneAndNotDoneFutures[T]
    `done, not_done = wait(fs)`
def wait(fs, timeout: float? = none, return_when: str = ALL_COMPLETED)
    Waits for all futures, for the first one, or for the first error.
```

### `concurrent.futures.process`

For `from concurrent.futures.process import BrokenProcessPool`

### `configparser`

Python's `configparser`: files with [sections] of `key = value` lines.

```
const DEFAULTSECT = "DEFAULT"
const MAX_INTERPOLATION_DEPTH = 10
class Error(Exception)
class NoSectionError(Error)
class NoOptionError(Error)
class DuplicateSectionError(Error)
class DuplicateOptionError(Error)
class InterpolationError(Error)
class InterpolationMissingOptionError(InterpolationError)
class InterpolationSyntaxError(InterpolationError)
class InterpolationDepthError(InterpolationError)
class ParsingError(Error)
    def append(self, lineno: int, line: str)
class MissingSectionHeaderError(ParsingError)
class MultilineContinuationError(ParsingError)
class Interpolation
    Fills in references to other values. This one leaves the values as they are.
class BasicInterpolation(Interpolation)
    `%(name)s`
class ExtendedInterpolation(Interpolation)
    `${name}` and `${section:name}`
class ConfigParser
    def defaults(self) -> dict[str, str]
    def sections(self) -> list[str]
    def has_section(self, section: str) -> bool
    def add_section(self, section: str)
    def remove_section(self, section: str) -> bool
    def options(self, section: str) -> list[str]
    def has_option(self, section: str, option: str) -> bool
    def remove_option(self, section: str, option: str) -> bool
    def get(self, section: str, option: str, raw: bool = false, vars: dict[str, str]? = none, fallback = _Missing())
        Without `fallback` a missing section or option is an error.
    def getint(self, section: str, option: str, raw: bool = false, vars: dict[str, str]? = none, fallback = _Missing())
    def getfloat(self, section: str, option: str, raw: bool = false, vars: dict[str, str]? = none, fallback = _Missing())
    def getboolean(self, section: str, option: str, raw: bool = false, vars: dict[str, str]? = none, fallback = _Missing())
    def items(self) -> list[(str, SectionProxy)]
    def items(self, section: str, raw: bool = false, vars: dict[str, str]? = none) -> list[(str, str)]
    def set(self, section: str, option: str, value: str? = none)
    def keys(self) -> list[str]
    def values(self) -> list[SectionProxy]
    def clear(self)
    def read(self, filenames, encoding: str? = none) -> list[str]
        The files that could be read; the others are skipped.
    def read_file(self, f, source: str? = none)
    def read_string(self, string: str, source: str = "<string>")
    def read_dict(self, dictionary, source: str = "<dict>")
    def write(self, fp, space_around_delimiters: bool = true)
        `fp` has a method `write`.
class RawConfigParser(ConfigParser)
    Like ConfigParser, but `%` has no meaning.
struct SectionProxy
    One section: what is set here is set in the parser.
    def keys(self) -> list[str]
    def values(self) -> list[str]
    def items(self) -> list[(str, str)]
    def update(self, values: dict[str, str])
    def pop(self, key: str) -> str
    def get(self, option: str, fallback = none, raw: bool = false, vars: dict[str, str]? = none)
        Without `fallback` a missing option gives none.
    def getint(self, option: str, fallback = none, raw: bool = false, vars: dict[str, str]? = none)
    def getfloat(self, option: str, fallback = none, raw: bool = false, vars: dict[str, str]? = none)
    def getboolean(self, option: str, fallback = none, raw: bool = false, vars: dict[str, str]? = none)
```

### `contextlib`

Helpers for `with`, as in Python. `@contextmanager` and `suppress(ValueError, ...)` are part of the
language.

```
def closing(thing)
    `with closing(x) as y:` calls `x.close()` at the end; `with x as y:` does the same.
class aclosing[T]
    `async with aclosing(x) as y:` awaits `y.aclose()` at the end.
def nullcontext()
    Does nothing at the end.
def nullcontext(enter_result)
class redirect_stdout[T]
    `with redirect_stdout(io.StringIO()) as out:`: until the end of the block `print` writes there.
```

### `copy`

Copies of values, as in Python. `copy(x)` is a new object with the same parts, `deepcopy(x)` copies the parts
as well. What is shared or refers to itself in the original is so in the copy.
A class can say it itself with `__copy__(self)` and `__deepcopy__(self, memo)`.

```
def copy[T](x: T) -> T
def deepcopy[T](x: T, memo: _Memo? = none) -> T
```

### `csv`

Comma separated values (RFC 4180), with "quoted ""fields""" and line breaks inside quotes. `reader`, `writer`,
`DictReader` and `DictWriter` work as in Python, but end lines with "\n".

```
const QUOTE_MINIMAL = 0
const QUOTE_ALL = 1
const QUOTE_NONNUMERIC = 2
const QUOTE_NONE = 3
const QUOTE_STRINGS = 4
const QUOTE_NOTNULL = 5
class Error(Exception)
class Dialect
    A class that inherits from it, an object of it or a name like "excel-tab" is a `dialect`.
class excel(Dialect)
class excel_tab(excel)
class unix_dialect(Dialect)
def list_dialects() -> list[str]
def get_dialect(name: str) -> Dialect
def register_dialect(name: str, dialect = none, *, delimiter: str? = none, quotechar: str? = none, escapechar: str? = none, doublequote: bool? = none, skipinitialspace: bool? = none, lineterminator: str? = none, quoting: int? = none, strict: bool? = none)
def unregister_dialect(name: str)
def parse(text: str, separator: str = ",") -> list[list[str]]
    Rows of fields. Empty lines are skipped. ValueError when a quote is not closed.
def parse_dicts(text: str, separator: str = ",") -> list[dict[str, str]]
    The first row holds the column names. Missing fields are "", surplus ones are ignored.
def stringify(rows, separator: str = ",") -> str
    Every row ends with a line end. The cells may have any type that str() accepts.
class reader
    `lines`: an open file or a list of lines.
    def line_num(self) -> int
class DictReader
    Rows as dicts. Without `fieldnames` the first row holds the names. Missing fields are `restval`.
    The rows of a program that stores numbers in them (`row["n"] = int(row["n"])`) have values of the type Json, else `str`.
    def line_num(self) -> int
class writer
    The cells of a row may have different types: `w.writerow(["Budi", 20, 1.5])`; none gives an empty cell.
    def writerow(self, row: Json) -> int
        Gives the number of characters.
    def writerows(self, rows: Json)
class DictWriter
    ValueError when a row has a field that is not in `fieldnames`, unless `extrasaction` is "ignore".
    def writeheader(self) -> int
    def writerow(self, row: Json) -> int
    def writerows(self, rows: Json)
class Sniffer
    Guesses the dialect of a text.
    def sniff(self, sample: str, delimiters: str? = none) -> Dialect
    def has_header(self, sample: str) -> bool
        Whether the first row has other types or lengths than the rest
```

### `dataclasses`

Python's `@dataclass` and `field(...)` are part of the language. They need no import.

```
class FrozenInstanceError(AttributeError)
    Assigning a field of a `@dataclass(frozen=true)` inside a `try` that can catch it raises this error.
```

### `datetime`

Python's `datetime`. A time zone is always a fixed offset: `timezone`; there is no `tzinfo` to inherit from.

```
const MINYEAR = 1
const MAXYEAR = 9999
struct timedelta
    def total_seconds(self) -> float
    const min = timedelta(-999999999)
    const max = timedelta(999999999, 86399, 999999)
    const resolution = timedelta(0, 0, 1)
struct timezone
    def utcoffset(self, t: datetime? = none) -> timedelta
    def dst(self, t: datetime? = none) -> timedelta?
    def tzname(self, t: datetime? = none) -> str
    const utc = timezone(timedelta(0))
    const min = timezone(-timedelta(0, 86340))
    const max = timezone(timedelta(0, 86340))
const UTC = timezone(timedelta(0))
struct IsoCalendarDate
struct date
    def today() -> date
    def fromtimestamp(seconds: float) -> date
    def fromordinal(n: int) -> date
    def fromisoformat(text: str) -> date
    def fromisocalendar(year: int, week: int, day: int) -> date
    def toordinal(self) -> int
    def weekday(self) -> int
        0 = Monday
    def isoweekday(self) -> int
    def isocalendar(self) -> IsoCalendarDate
    def isoformat(self) -> str
    def timetuple(self) -> clock.struct_time
    def ctime(self) -> str
    def strftime(self, format: str) -> str
    def replace(self, year: int? = none, month: int? = none, day: int? = none) -> date
    const min = date(1, 1, 1)
    const max = date(9999, 12, 31)
    const resolution = timedelta(1)
struct time
    def fromisoformat(text: str) -> time
    def isoformat(self, timespec: str = "auto") -> str
    def utcoffset(self) -> timedelta?
    def dst(self) -> timedelta?
    def tzname(self) -> str?
    def strftime(self, format: str) -> str
    def replace(self, hour: int? = none, minute: int? = none, second: int? = none, microsecond: int? = none, tzinfo = 0) -> time
    const min = time(0, 0)
    const max = time(23, 59, 59, 999999)
    const resolution = timedelta(0, 0, 1)
struct datetime
    def now(tz: timezone? = none) -> datetime
    def today() -> datetime
    def utcnow() -> datetime
    def fromtimestamp(seconds: float, tz: timezone? = none) -> datetime
    def utcfromtimestamp(seconds: float) -> datetime
    def fromordinal(n: int) -> datetime
    def fromisocalendar(year: int, week: int, day: int) -> datetime
    def fromisoformat(text: str) -> datetime
    def strptime(text: str, format: str) -> datetime
    def combine(date: date, time: time, tzinfo: timezone? = none) -> datetime
    def date(self) -> date
    def time(self) -> time
    def timetz(self) -> time
    def toordinal(self) -> int
    def weekday(self) -> int
    def isoweekday(self) -> int
    def isocalendar(self) -> IsoCalendarDate
    def timestamp(self) -> float
        Without a zone it is a local time.
    def utcoffset(self) -> timedelta?
    def dst(self) -> timedelta?
    def tzname(self) -> str?
    def astimezone(self, tz: timezone? = none) -> datetime
    def timetuple(self) -> clock.struct_time
    def utctimetuple(self) -> clock.struct_time
    def replace(self, year: int? = none, month: int? = none, day: int? = none, hour: int? = none, minute: int? = none, second: int? = none,
    def isoformat(self, sep: str = "T", timespec: str = "auto") -> str
    def ctime(self) -> str
    def strftime(self, format: str) -> str
    const min = datetime(1, 1, 1)
    const max = datetime(9999, 12, 31, 23, 59, 59, 999999)
    const resolution = timedelta(0, 0, 1)
```

### `decimal`

Decimal numbers as in Python: exact decimal digits, 28 of them unless the context says otherwise.
Results are rounded as the current context says; making a Decimal from text, an int or a float never rounds.
Invalid operations, division by zero and overflow always raise; there are no flags and traps to set.

```
ROUND_DOWN = "ROUND_DOWN"
ROUND_HALF_UP = "ROUND_HALF_UP"
ROUND_HALF_EVEN = "ROUND_HALF_EVEN"
ROUND_CEILING = "ROUND_CEILING"
ROUND_FLOOR = "ROUND_FLOOR"
ROUND_UP = "ROUND_UP"
ROUND_HALF_DOWN = "ROUND_HALF_DOWN"
ROUND_05UP = "ROUND_05UP"
MAX_PREC
MAX_EMAX = MAX_PREC
MIN_EMIN = -MAX_PREC
class DecimalException(ArithmeticError)
class InvalidOperation(DecimalException)
class Overflow(DecimalException)
class DivisionByZero(ZeroDivisionError)
class Context
    def Etiny(self) -> int
    def Etop(self) -> int
    def copy(self) -> Context
    def clear_flags(self)
    def create_decimal(self, num=0) -> Decimal
        The same as the operators and methods of Decimal, with this context instead of the current one.
    def create_decimal_from_float(self, f: float) -> Decimal
    def plus(self, a: Decimal) -> Decimal
    def minus(self, a: Decimal) -> Decimal
    def abs(self, a: Decimal) -> Decimal
    def add(self, a: Decimal, b: Decimal) -> Decimal
    def subtract(self, a: Decimal, b: Decimal) -> Decimal
    def multiply(self, a: Decimal, b: Decimal) -> Decimal
    def divide(self, a: Decimal, b: Decimal) -> Decimal
    def divide_int(self, a: Decimal, b: Decimal) -> Decimal
    def remainder(self, a: Decimal, b: Decimal) -> Decimal
    def remainder_near(self, a: Decimal, b: Decimal) -> Decimal
    def divmod(self, a: Decimal, b: Decimal) -> (Decimal, Decimal)
        The rest first: for x / 0 its error is the one that counts.
    def power(self, a: Decimal, b: Decimal) -> Decimal
    def fma(self, a: Decimal, b: Decimal, c: Decimal) -> Decimal
    def sqrt(self, a: Decimal) -> Decimal
    def exp(self, a: Decimal) -> Decimal
    def ln(self, a: Decimal) -> Decimal
    def log10(self, a: Decimal) -> Decimal
    def compare(self, a: Decimal, b: Decimal) -> Decimal
    def max(self, a: Decimal, b: Decimal) -> Decimal
    def min(self, a: Decimal, b: Decimal) -> Decimal
    def normalize(self, a: Decimal) -> Decimal
    def quantize(self, a: Decimal, b: Decimal) -> Decimal
    def next_minus(self, a: Decimal) -> Decimal
    def next_plus(self, a: Decimal) -> Decimal
    def to_integral_value(self, a: Decimal) -> Decimal
    def to_sci_string(self, a: Decimal) -> str
    def to_eng_string(self, a: Decimal) -> str
DefaultContext
BasicContext
ExtendedContext
def getcontext() -> Context
def setcontext(ctx: Context)
def localcontext(ctx: Context? = none, *, prec: int? = none, rounding: str? = none, Emin: int? = none, Emax: int? = none, capitals: int? = none, clamp: int? = none) -> Context
    with localcontext(prec=50): ...
struct DecimalTuple
struct Decimal
    (-1)**_sign * coefficient * 10**_exp. The coefficient is _n, or _big when it is larger than _SMALL.
    def from_float(x) -> Decimal
    def to_eng_string(self) -> str
    def as_tuple(self) -> DecimalTuple
    def as_integer_ratio(self) -> (int, int)
        The same value as a fraction in lowest terms, if it fits into two ints.
    def is_nan(self) -> bool
    def is_qnan(self) -> bool
    def is_snan(self) -> bool
    def is_infinite(self) -> bool
    def is_finite(self) -> bool
    def is_zero(self) -> bool
    def is_signed(self) -> bool
    def is_canonical(self) -> bool
    def is_normal(self, context: Context? = none) -> bool
    def is_subnormal(self, context: Context? = none) -> bool
    def number_class(self, context: Context? = none) -> str
    def adjusted(self) -> int
        The power of ten of the first digit.
    def radix(self) -> Decimal
    def copy_abs(self) -> Decimal
    def copy_negate(self) -> Decimal
    def copy_sign(self, other: Decimal) -> Decimal
    def canonical(self) -> Decimal
    def conjugate(self) -> Decimal
    def compare(self, other: Decimal, context: Context? = none) -> Decimal
        -1, 0 or 1 as a Decimal, NaN if one side is NaN.
    def compare_signal(self, other: Decimal, context: Context? = none) -> Decimal
    def compare_total(self, other: Decimal) -> Decimal
        An order in which numbers of the same value differ by their exponent: 12.0 < 12.
    def compare_total_mag(self, other: Decimal) -> Decimal
    def same_quantum(self, other: Decimal) -> bool
    def max(self, other: Decimal, context: Context? = none) -> Decimal
    def min(self, other: Decimal, context: Context? = none) -> Decimal
    def max_mag(self, other: Decimal, context: Context? = none) -> Decimal
    def min_mag(self, other: Decimal, context: Context? = none) -> Decimal
    def quantize(self, exp: Decimal, rounding: str? = none, context: Context? = none) -> Decimal
        The value with the exponent of `exp`: x.quantize(Decimal("0.01")).
    def to_integral_value(self, rounding: str? = none, context: Context? = none) -> Decimal
    def to_integral_exact(self, rounding: str? = none, context: Context? = none) -> Decimal
    def to_integral(self, rounding: str? = none, context: Context? = none) -> Decimal
    def normalize(self, context: Context? = none) -> Decimal
        Rounded, and without zeros at the end.
    def next_minus(self, context: Context? = none) -> Decimal
    def next_plus(self, context: Context? = none) -> Decimal
    def next_toward(self, other: Decimal, context: Context? = none) -> Decimal
    def sqrt(self, context: Context? = none) -> Decimal
    def exp(self, context: Context? = none) -> Decimal
    def ln(self, context: Context? = none) -> Decimal
    def log10(self, context: Context? = none) -> Decimal
    def fma(self, other: Decimal, third: Decimal, context: Context? = none) -> Decimal
        self * other + third, rounded once.
    def remainder_near(self, other: Decimal, context: Context? = none) -> Decimal
        The rest of the division whose quotient is rounded to the nearest whole number.
    def logb(self, context: Context? = none) -> Decimal
        The exponent as a Decimal.
    def scaleb(self, other: Decimal, context: Context? = none) -> Decimal
        self * 10**other
```

### `difflib`

Comparing texts and lists: the results are those of Python's `difflib`.

```
struct Match
class SequenceMatcher[E]
    E is the type of the elements: `str` for texts.
    def set_seqs(self, a, b)
    def set_seq1(self, a)
    def set_seq2(self, b)
    def find_longest_match(self, alo: int = 0, ahi: int? = none, blo: int = 0, bhi: int? = none) -> Match
        The first of the longest blocks that both have in a[alo:ahi] and b[blo:bhi].
    def get_matching_blocks(self) -> list[Match]
        All blocks from left to right; the last one is empty and stands at the end of both.
    def get_opcodes(self) -> list[Opcode]
        How `a` becomes `b`: ("replace" | "delete" | "insert" | "equal", i1, i2, j1, j2)
    def get_grouped_opcodes(self, n: int = 3) -> list[list[Opcode]]
        The changes in groups, each with up to `n` equal elements around it
    def ratio(self) -> float
        1.0 for equal sequences, 0.0 if they have nothing in common
    def quick_ratio(self) -> float
        Not smaller than `ratio()`, and faster
    def real_quick_ratio(self) -> float
def get_close_matches(word: str, possibilities, n: int = 3, cutoff: float = 0.6) -> list[str]
    The best of `possibilities`, the most similar first; those below `cutoff` do not count.
def unified_diff(a, b, fromfile: str = "", tofile: str = "", fromfiledate: str = "", tofiledate: str = "", n: int = 3, lineterm: str = "\n")
def context_diff(a, b, fromfile: str = "", tofile: str = "", fromfiledate: str = "", tofiledate: str = "", n: int = 3, lineterm: str = "\n")
def IS_LINE_JUNK(line: str) -> bool
def IS_CHARACTER_JUNK(ch: str) -> bool
def ndiff(a, b, linejunk: (fn(str) -> bool)? = none, charjunk: (fn(str) -> bool)? = IS_CHARACTER_JUNK) -> list[str]
    All lines of both with "- ", "+ ", "  ", and "? " below a line that was only changed in some places
class Differ
    def compare(self, a, b) -> list[str]
def restore(delta, which: int) -> list[str]
    The lines of the first (1) or the second (2) text, from the result of `ndiff`
```

### `encoding`

Bytes and text: UTF-8, hexadecimal, Base64, percent encoding, CRC-32 and SHA-256.
`data` may be a list[u8] or a str, which stands for its UTF-8 bytes. Python's modules `base64`,
`binascii`, `hashlib` and `urllib.parse` do the same for `bytes`.

```
def utf8_encode(text: str) -> list[u8]
def utf8_decode(data: list[u8]) -> str
    Invalid sequences raise ValueError.
def hex_encode(data) -> str
def hex_decode(text: str) -> list[u8]
def base64_encode(data) -> str
def base64_decode(text: str) -> list[u8]
    Accepts the URL-safe alphabet, missing padding and line breaks.
def url_encode(text: str) -> str
    Percent encoding for URLs: letters, digits and -_.~ stay.
def url_decode(text: str) -> str
    "+" stands for a space, as in form data.
def crc32(data, before: int = 0) -> int
    The checksum of zip, gzip and png. `before` is the checksum of the data that came earlier.
def sha256(data) -> list[u8]
    32 bytes.
def sha256_hex(data) -> str
```

### `enum`

Python's `class Color(Enum)` needs no import; neither do `auto()`, `IntEnum`, `StrEnum`, `Flag` and `IntFlag`.
WeaR's own way is shorter: `enum Color: Red, Green, Blue`.

### `errno`

Numbers of the errors in `e.errno`: the ones of Linux on every system.

```
EPERM = 1
ENOENT = 2
ESRCH = 3
EINTR = 4
EIO = 5
ENXIO = 6
E2BIG = 7
ENOEXEC = 8
EBADF = 9
ECHILD = 10
EAGAIN = 11
EWOULDBLOCK = 11
ENOMEM = 12
EACCES = 13
EFAULT = 14
EBUSY = 16
EEXIST = 17
EXDEV = 18
ENODEV = 19
ENOTDIR = 20
EISDIR = 21
EINVAL = 22
ENFILE = 23
EMFILE = 24
ENOTTY = 25
ETXTBSY = 26
EFBIG = 27
ENOSPC = 28
ESPIPE = 29
EROFS = 30
EMLINK = 31
EPIPE = 32
EDOM = 33
ERANGE = 34
EDEADLK = 35
ENAMETOOLONG = 36
ENOLCK = 37
ENOSYS = 38
ENOTEMPTY = 39
ELOOP = 40
ENODATA = 61
EPROTO = 71
EBADMSG = 74
EOVERFLOW = 75
EILSEQ = 84
ENOTSOCK = 88
EMSGSIZE = 90
EPROTONOSUPPORT = 93
ENOTSUP = 95
EOPNOTSUPP = 95
EAFNOSUPPORT = 97
EADDRINUSE = 98
EADDRNOTAVAIL = 99
ENETDOWN = 100
ENETUNREACH = 101
ECONNABORTED = 103
ECONNRESET = 104
ENOBUFS = 105
EISCONN = 106
ENOTCONN = 107
ETIMEDOUT = 110
ECONNREFUSED = 111
EHOSTUNREACH = 113
EALREADY = 114
EINPROGRESS = 115
ESTALE = 116
EDQUOT = 122
ECANCELED = 125
errorcode
```

### `fnmatch`

Shell patterns: `*` is any text, `?` one character, `[abc]` and `[a-z]` one of these, `[!abc]` any other.

```
def fnmatch(name, pat: str) -> bool
    On Windows capital letters do not matter.
def fnmatchcase(name, pat: str) -> bool
def filter(names, pat: str) -> list[str]
def translate(pat: str) -> str
    The regular expression that means the same
```

### `fractions`

Exact fractions as in Python. The numerator and the denominator are 64-bit integers (on JavaScript
they are exact up to 2**53 - 1): a result that does not fit raises OverflowError, `//` and `%` also
when only a number on the way does not fit.

```
struct Fraction
    def from_float(x) -> Fraction
    def from_decimal(x) -> Fraction
    def as_integer_ratio(self) -> (int, int)
    def is_integer(self) -> bool
    def limit_denominator(self, max_denominator: int = 1000000) -> Fraction
        The nearest fraction with a denominator up to max_denominator.
```

### `functools`

Functions that work with functions. `cache`, `lru_cache`, `cached_property`, `wraps`, `total_ordering`
and `partial` belong to the language: the compiler knows them by these names.

```
def reduce(function, iterable)
def reduce(function, iterable, initial)
def cmp_to_key(mycmp)
    A key for `sorted`, `min`, ... out of a function that gives a number below, equal to or above 0.
```

### `game`

game — 2D games for native windows and the browser with one API.
```
import game

game.window("Hello", 640, 360)
var x = 0.0

def frame(dt: float):
    global x
    x += 120 * dt
    game.clear(0x101820)
    game.circle(x, 180, 20, game.YELLOW)

game.run(frame)
```

Colors are 0xRRGGBB integers; `rgba` adds transparency. Coordinates are floats in pixels, (0, 0) is
the top left corner. The frame function is called once per screen refresh with the seconds since the
previous frame.

Native programs draw with a built-in software renderer and show the picture through SDL2 (loaded at
run time) or the Windows API. For tests and servers, WEAR_GAME_HEADLESS=<frames> runs that many
frames of 1/60 s without a window, WEAR_GAME_KEYS="right@0-30,space@10-11" presses and releases keys
at these frames (the first one is 0), and WEAR_GAME_SHOT=<file.ppm> saves the last picture when the game ends, by
`quit()` too.

```
const BLACK = 0x000000
const WHITE = 0xFFFFFF
const GRAY = 0x808080
const DARK = 0x202028
const RED = 0xE74C3C
const GREEN = 0x2ECC71
const BLUE = 0x3498DB
const YELLOW = 0xF1C40F
const ORANGE = 0xE67E22
const PURPLE = 0x9B59B6
const CYAN = 0x1ABC9C
const PINK = 0xFF6FA8
const BROWN = 0x8E5A3C
def window(title: str, width: int = 800, height: int = 600)
    Opens the window. Call it once, before anything else in this module.
def run(frame: fn(float))
    Calls `frame(dt)` until the window is closed or `quit()` is called. In the browser the call returns at
    once and the frames follow, so make it the last statement of the program. A frame function can call `run`
    with another one, for the next level or a menu: that one gets all further frames.
def quit()
def width() -> int
def height() -> int
def rgb(r: int, g: int, b: int) -> int
def rgba(r: int, g: int, b: int, alpha: int) -> int
    `alpha` goes from 0 (invisible) to 255 (solid).
def fade(color: int, opacity: float) -> int
    The same color with another opacity from 0.0 to 1.0.
def mix(a: int, b: int, t: float) -> int
    Color between `a` and `b`; `t` goes from 0.0 to 1.0.
def hsv(hue: float, saturation: float, value: float) -> int
    `hue` in degrees, `saturation` and `value` from 0.0 to 1.0.
def clear(color: int = BLACK)
    Fills the whole window; the opacity of the color is ignored.
def rect(x: float, y: float, w: float, h: float, color: int = WHITE)
def circle(x: float, y: float, r: float, color: int = WHITE)
def line(x1: float, y1: float, x2: float, y2: float, color: int = WHITE, width: float = 1)
def triangle(x1: float, y1: float, x2: float, y2: float, x3: float, y3: float, color: int = WHITE)
def frame_rect(x: float, y: float, w: float, h: float, color: int = WHITE, width: float = 1)
def text(s: str, x: float, y: float, size: float = 20, color: int = WHITE)
    Text in a fixed-width font. (x, y) is the top left corner; every character is 0.6 * size wide. The font of
    native programs has the ASCII characters only and shows a box for every other one; browsers show them all.
def text_width(s: str, size: float = 20) -> float
def text_center(s: str, x: float, y: float, size: float = 20, color: int = WHITE)
class Image
    A picture made of pixels, drawn at any size. Its memory is released with the last reference to the Image; on
    `--target js` the garbage collector of the browser does it some time later.
    def set(self, x: int, y: int, color: int)
    def draw(self, x: float, y: float, scale: float = 1, flip: bool = false)
        Nothing is drawn if `scale` is not above 0.
def sprite(rows: list[str], palette: dict[str, int]) -> Image
      heart = game.sprite([".x.x.", "xxxxx", ".xxx.", "..x.."], {"x": game.RED})
def key_down(name: str) -> bool
    Key names: "a".."z", "0".."9", "left", "right", "up", "down", "space", "enter", "escape", "shift",
    "ctrl", "alt", "tab", "backspace" and the punctuation characters of a US keyboard: ` - = [ ] \ ; ' , . /
    A name stands for a place on the keyboard, whatever the system writes with that key. "A" is the key "a", "+"
    the key "=" and "?" the key "/", with or without Shift. Any other name is a ValueError.
def key_pressed(name: str) -> bool
    True only in the frame in which the key goes down.
def key_released(name: str) -> bool
def mouse_x() -> float
def mouse_y() -> float
def mouse_down(button: int = 0) -> bool
    Buttons: 0 = left (also touch), 1 = middle, 2 = right.
def mouse_pressed(button: int = 0) -> bool
def beep(freq: float = 440, seconds: float = 0.1, volume: float = 0.3, shape: str = "square")
    Plays a tone without waiting; several sound together (native programs: up to 32). Shapes: "square", "sine",
    "saw", "noise". A browser is silent until the first key press or click: tones from before are not played later.
def overlap(ax: float, ay: float, aw: float, ah: float, bx: float, by: float, bw: float, bh: float) -> bool
    Do two rectangles overlap?
struct Vec2
    def dot(self, o: Vec2) -> float
    def length(self) -> float
    def normalized(self) -> Vec2
    def distance(self, o: Vec2) -> float
    def rotated(self, angle: float) -> Vec2
```

### `getopt`

Python's `getopt`: options of a program as in C

```
class GetoptError(Error)
alias error = GetoptError
def getopt(args: list[str], shortopts: str, longopts: list[str] = []) -> (list[(str, str)], list[str])
def gnu_getopt(args: list[str], shortopts: str, longopts: list[str] = []) -> (list[(str, str)], list[str])
    Options may stand behind other arguments.
```

### `getpass`

Reading a password without showing it

```
class GetPassWarning(Warning)
def getpass(prompt: str = "Password: ") -> str
    If the input is no terminal, for example a pipe, the line is read as it is.
def getuser() -> str
    The name under which the user is logged in
```

### `glob`

Files whose names fit a pattern (see `fnmatch`), sorted within each folder. `**` stands for any number of folders,
with recursive=true. Names that start with a dot need a pattern that does so too.

```
def has_magic(text: str) -> bool
def escape(pathname) -> str
def glob(pathname, root_dir = "", recursive: bool = false, include_hidden: bool = false) -> list[str]
def iglob(pathname, root_dir = "", recursive: bool = false, include_hidden: bool = false) -> iter[str]
```

### `gpu`

Pictures drawn by the graphics processor of the computer, in web pages (js and wasm).

A shader is an ordinary function that gives the colour of one pixel. The compiler translates it for the graphics
processor; there is no second language to learn. Inside a shader: numbers, tuples, structs, loops, `math`, other
functions, constants, and the functions of this module that say so. Ints have 32 bits there and floats 32.
```
import gpu

def sunset(x: float, y: float) -> gpu.Pixel:
    return gpu.Pixel(1.0, y / gpu.height(), 0.3, 1)

if gpu.open(1280, 720, require_hdr=false):
    gpu.draw(gpu.shader(sunset))
```


```
struct Pixel
    A colour. Channels range from 0 to 1 on the screen and can go beyond that in HDR textures.
struct Texel
    What a shader reads from a texture.
struct Vertex
    A corner of a triangle: the position (x, y and z from -w to w) and eight numbers for the pixels in between.
def value(i: int) -> float
    Shaders only: number `i` that `set` gave, 0 to 255.
def sample(slot: int, x: float, y: float) -> Texel
    Shaders only: a texture at (x, y), both 0 to 1, smooth between its points. It repeats at its edges.
def fetch(slot: int, x: int, y: int) -> Texel
    Shaders only: one point of a texture.
def width() -> float
    Shaders only: the size of the picture that is being drawn.
def height() -> float
def slope_x(x: float) -> float
    Pixel shaders only. How much `x` changes from one pixel to the next.
def slope_y(x: float) -> float
def open(width: int, height: int, require_hdr: bool = true) -> bool
    Makes the canvas `#wear-gpu`. Returns false without WebGL 2 or the requested texture support.
    Pass `require_hdr=false` to allow 8-bit textures when the device lacks floating-point render targets.
def hdr() -> bool
    True after opening a device with 16-bit floating-point textures. Otherwise channels are limited to 0..1.
def canvas() -> jsval
    The canvas as an element, for `web.Element(gpu.canvas())`.
def lost() -> bool
    True once the browser took the graphics processor away; then only `open` on a new page helps.
def density() -> float
    Pixels of the screen for each unit of the page: 2 or more on telephones and 4K screens.
def resize(width: int, height: int)
class Shader
    def ready(self) -> bool
        False while the browser still prepares it. Drawing waits for it.
    def error(self) -> str
        What the browser says against it, "" if nothing.
def shader(pixel: fn(float, float) -> Pixel) -> Shader
    A shader for whole pictures; (x, y) is the middle of the pixel, from the lower left corner.
def mesh_shader(vertex: fn(int) -> Vertex, pixel: fn(Vertex) -> Pixel) -> Shader
    A shader for triangles: `vertex` places corner 0, 1, 2, ..., `pixel` gets x, y, z of the pixel and a to h of the corners,
    mixed. A pixel with a negative `a` is left out.
class Texture
    An image with four channels per pixel. Shaders draw on it and read it. See `hdr()` for the format.
    def fill(self, data: list[f32])
        Four numbers for every point, row by row from below.
    def pixel(self, x: int, y: int) -> Pixel
        Read one result from the GPU, counting from the lower left. This waits for pending draws.
        Use `fetch` in shaders when processing a whole image.
    def free(self)
def set(i: int, x: float)
    A number for shaders, see `value`.
def bind(slot: int, texture: Texture)
    A texture for shaders, see `sample`. There are 8 places, 0 to 7.
def draw(shader: Shader, target: Texture? = none, count: int = 0, add: bool = false, clear: bool = true)
    Fills a picture, or with `count` draws the triangles of that many corners; `target`: a texture, or none for the page.
    `add`: adds to what is there, like light.
def clear(target: Texture)
    Makes a texture black and transparent, and its depth far.
def run(frame: fn(float))
    Calls `frame(seconds since the last one)` for every picture of the screen, from now on. It waits while the graphics
    processor still works on the last picture, so that a page stays quick to scroll. Works without WebGL 2 too.
    The seconds are 0 at first and never more than 0.25, even after the tab was hidden.
    With `game.window`, this also advances keyboard and pointer input once per frame.
def load() -> float
    How long the graphics processor needed for the last picture, in milliseconds, rounded up to pictures of the screen.
def calm() -> bool
    True if the visitor asked the computer for less motion.
```

### `graphlib`

Python's `graphlib`: an order in which every node comes behind the ones that it needs

```
class CycleError(ValueError)
    Python's `graphlib`: an order in which every node comes behind the ones that it needs
class TopologicalSorter[T]
    def add(self, node: T, *predecessors: T)
    def prepare(self)
    def get_ready(self) -> tuple[T, ...]
    def is_active(self) -> bool
    def done(self, *nodes: T)
    def static_order(self) -> list[T]
```

### `hashlib`

Python's `hashlib`. The data are `bytes`; a text is given as `text.encode()`.
Not for passwords, except with `pbkdf2_hmac`: these functions are made to be fast.

```
const algorithms_guaranteed = {"md5", "sha1", "sha224", "sha256", "sha384", "sha512"}
const algorithms_available = algorithms_guaranteed
class Hash
    The computation of one hash; `update` may be called as often as wanted, also after `digest`.
    def update(self, data: bytes)
    def copy(self) -> Hash
    def digest(self) -> bytes
        A bit, zeros, and the number of bits in the last 8 or 16 bytes.
    def hexdigest(self) -> str
def md5(data: bytes = b"", usedforsecurity: bool = true) -> Hash
def sha1(data: bytes = b"", usedforsecurity: bool = true) -> Hash
def sha224(data: bytes = b"", usedforsecurity: bool = true) -> Hash
def sha256(data: bytes = b"", usedforsecurity: bool = true) -> Hash
def sha384(data: bytes = b"", usedforsecurity: bool = true) -> Hash
def sha512(data: bytes = b"", usedforsecurity: bool = true) -> Hash
def new(name: str, data: bytes = b"", usedforsecurity: bool = true) -> Hash
def pbkdf2_hmac(hash_name: str, password: bytes, salt: bytes, iterations: int, dklen: int? = none) -> bytes
    A key of `dklen` bytes from a password; many iterations make guessing slow.
```

### `heapq`

Priority queue in a plain list: the smallest element is always xs[0].

```
def heappush[T](heap: list[T], item: T)
def heappop[T](heap: list[T]) -> T
def heapify[T](xs: list[T])
def heappushpop[T](heap: list[T], item: T) -> T
    Pushes, then pops the smallest; faster than the two calls.
def heapreplace[T](heap: list[T], item: T) -> T
    Pops the smallest, then pushes.
def nsmallest(n: int, iterable, key = none)
def nlargest(n: int, iterable, key = none)
def merge(*, key = none, reverse: bool = false)
    One sorted sequence out of several, element by element.
def merge(a, b, *, key = none, reverse: bool = false)
def merge(*iterables, key = none, reverse: bool = false)
```

### `hmac`

Python's `hmac`: a hash that only the owner of a key can make

```
class HMAC
    def update(self, msg: bytes)
    def digest(self) -> bytes
    def hexdigest(self) -> str
    def copy(self) -> HMAC
def new(key: bytes, msg: bytes? = none, digestmod = "") -> HMAC
    `digestmod`: a name like "sha256" or a function like `hashlib.sha256`
def digest(key: bytes, msg: bytes, digest) -> bytes
def compare_digest(a, b) -> bool
```

### `html`

Python's `html`.

```
def escape(s: str, quote: bool = true) -> str
def unescape(s: str) -> str
    `&lt;`, `&eacute;`, `&#62;`, `&#x3e;` become characters. Names that are not known stay as they are.
```

### `http`

http — a small web server for native programs and Node.
```
import http

def handle(req: http.Request) -> http.Response:
    if req.path == "/": return http.html("<h1>Hello</h1>")
    if req.path == "/greet": return http.text("Hello " + req.query.get("name", "you"))
    return http.not_found()

http.serve(8080, handle)
```

The server answers one request at a time and keeps many connections open. Put a reverse proxy in
front of it for TLS. Native programs refuse a request body of unknown length (`transfer-encoding: chunked`) with
status 411; Node takes it.

```
class Request
    def form(self) -> dict[str, str]
        Fields of a submitted HTML form.
    def json(self) -> Json
        The body as JSON; raises ValueError.
class Response
    def with_header(self, name: str, value: str) -> Response
        Adds a header; returns the response so that calls can be chained.
def text(body: str, status: int = 200) -> Response
def html(body: str, status: int = 200) -> Response
def json(body: Json, status: int = 200) -> Response
    Any value: `json({"id": 1, "name": "Budi"})`. A str is sent as it is, it holds JSON already.
def not_found(message: str = "Not found") -> Response
def redirect(url: str, status: int = 303) -> Response
def file(path: str) -> Response
    The file at `path`, or a 404 response. Do not build `path` from a request: use `files` for that.
def files(folder: str, req: Request) -> Response
    Serves the directory `folder`; "/" becomes "/index.html". Never leaves the directory.
def escape(s: str) -> str
    Makes text safe inside HTML, attribute values included.
def decode(s: str, plus: bool = false) -> str
    Decodes %XX sequences; bytes that are not valid UTF-8 become U+FFFD.
def parse_query(s: str) -> dict[str, str]
    "a=1&b=two+words" as a dict; the last value of a repeated name wins. Names after the first 1000 are
    ignored: a request must not be able to fill a dict with millions of names that were chosen to collide.
def serve(port: int, handler: fn(Request) -> Response, host: str = "127.0.0.1")
    Answers requests until the program is stopped. `host` "0.0.0.0" accepts connections from other machines. Raises OSError
    if it cannot listen there, for example because the port is in use. In Node the program waits here as well, so timers and
    other callbacks of JavaScript do not run beside the server.
```

### `io`

Files that are only in memory, as in Python: `StringIO` for text and `BytesIO` for bytes. They can be used
wherever a `File` or a `BinaryFile` can.

```
const SEEK_SET = 0
const SEEK_CUR = 1
const SEEK_END = 2
const DEFAULT_BUFFER_SIZE = 8192
class StringIO(File)
    What was written at the end since `_text` was last looked at.
    def readable(self) -> bool
    def writable(self) -> bool
    def getvalue(self) -> str
    def write(self, text: str) -> int
    def read(self, size: int = -1) -> str
    def readline(self, size: int = -1) -> str
    def flush(self)
    def tell(self) -> int
        Positions count characters here, not bytes.
    def seek(self, offset: int, whence: int = 0) -> int
    def truncate(self, size: int = -1) -> int
    def close(self)
class BytesIO(BinaryFile)
    def readable(self) -> bool
    def writable(self) -> bool
    def getvalue(self) -> bytes
    def getbuffer(self) -> bytes
    def write(self, content: bytes) -> int
    def read(self, size: int = -1) -> bytes
    def readline(self, size: int = -1) -> bytes
    def flush(self)
    def tell(self) -> int
    def seek(self, offset: int, whence: int = 0) -> int
    def truncate(self, size: int = -1) -> int
    def close(self)
```

### `ipaddress`

Addresses and networks of IPv4. An address of IPv6 has 128 bits and no int can hold it: such a text raises
ValueError, as every text that is no address.

```
class AddressValueError(ValueError)
class NetmaskValueError(ValueError)
const IPV4LENGTH = 32
def ip_address(address) -> IPv4Address
def ip_network(address, strict: bool = true) -> IPv4Network
def ip_interface(address) -> IPv4Interface
struct IPv4Address
    def version(self) -> int
    def max_prefixlen(self) -> int
    def packed(self) -> bytes
    def compressed(self) -> str
    def exploded(self) -> str
    def reverse_pointer(self) -> str
    def is_private(self) -> bool
    def is_global(self) -> bool
    def is_multicast(self) -> bool
    def is_reserved(self) -> bool
    def is_loopback(self) -> bool
    def is_link_local(self) -> bool
    def is_unspecified(self) -> bool
struct IPv4Network
    def version(self) -> int
    def max_prefixlen(self) -> int
    def num_addresses(self) -> int
    def broadcast_address(self) -> IPv4Address
    def netmask(self) -> IPv4Address
    def hostmask(self) -> IPv4Address
    def with_prefixlen(self) -> str
    def with_netmask(self) -> str
    def with_hostmask(self) -> str
    def compressed(self) -> str
    def exploded(self) -> str
    def is_private(self) -> bool
    def is_global(self) -> bool
    def is_multicast(self) -> bool
    def is_reserved(self) -> bool
    def is_loopback(self) -> bool
    def is_link_local(self) -> bool
    def is_unspecified(self) -> bool
    def hosts(self) -> iter[IPv4Address]
        The addresses for devices: without the address of the network and that for all
    def overlaps(self, o: IPv4Network) -> bool
    def subnet_of(self, o: IPv4Network) -> bool
    def supernet_of(self, o: IPv4Network) -> bool
    def compare_networks(self, o: IPv4Network) -> int
    def subnets(self, prefixlen_diff: int = 1, new_prefix: int? = none) -> iter[IPv4Network]
    def supernet(self, prefixlen_diff: int = 1, new_prefix: int? = none) -> IPv4Network
    def address_exclude(self, other: IPv4Network) -> iter[IPv4Network]
        The networks that are left without `other`
struct IPv4Interface
    An address of a device together with its network
    def version(self) -> int
    def netmask(self) -> IPv4Address
    def hostmask(self) -> IPv4Address
    def packed(self) -> bytes
    def with_prefixlen(self) -> str
    def with_netmask(self) -> str
    def with_hostmask(self) -> str
    def compressed(self) -> str
    def is_private(self) -> bool
    def is_global(self) -> bool
    def is_multicast(self) -> bool
    def is_loopback(self) -> bool
    def is_link_local(self) -> bool
def summarize_address_range(first: IPv4Address, last: IPv4Address) -> iter[IPv4Network]
    The fewest networks that hold exactly the addresses from `first` to `last`
def collapse_addresses(addresses) -> iter[IPv4Network]
    The same addresses as few networks
def v4_int_to_packed(address: int) -> bytes
def get_mixed_type_key(obj) -> (int, int, int)
```

### `itertools`

Functions for iteration, as in Python. Everything here is a generator, `repeat(x, n)` and `tee` excepted;
`list(...)` collects the elements.

Groups of a size that is only known when the program runs are of type `tuple[T, ...]`. The compiler
writes `combinations(xs, 2)` as `_combinations_2(xs)`, which gives plain pairs; likewise for 3, for
`permutations`, `combinations_with_replacement` and `product(xs, repeat=2)`.

```
def chain()
def chain(a, b)
def chain(a, b, c)
def chain(a, b, c, d)
def chain(*parts)
def flatten(lists)
    [[1], [2, 3]] -> 1, 2, 3
def repeat(x)
def repeat[T](x: T, times: int) -> list[T]
def count(start = 0, step = 1)
def cycle(xs)
def islice(xs, stop: int?)
def islice(xs, start: int?, stop: int?)
def islice(xs, start: int?, stop: int?, step: int?)
def takewhile(test, xs)
def dropwhile(test, xs)
def filterfalse(test, xs)
def starmap(f, xs)
    f(*x) for every x
def compress(xs, selectors)
def accumulate(iterable, func = _add)
def accumulate(iterable, func = _add, *, initial)
def pairwise(xs)
def groupby(xs, key = _same)
    Neighbouring elements with the same key, as pairs (key, [elements])
def zip_longest(a, b)
    Missing elements are none, or `fillvalue`.
def zip_longest(a, b, c)
def zip_longest(a, b, *, fillvalue)
def zip_longest(a, b, c, *, fillvalue)
def zip_longest(*rows)
def zip_longest(*rows, fillvalue)
def batched(iterable, n: int, *, strict: bool = false)
    Tuples of n elements; the last one may be shorter.
def tee(iterable, n: int = 2)
    n iterators over the elements of one. An element is kept until all of them have passed it.
def product(a)
def product(a, b)
    The lists are taken when the function is called, the elements are made one by one.
def product(a, b, c)
def product(a, b, c, d)
def product(*pools, repeat: int = 1)
def combinations(iterable, r: int)
    r elements in the order of xs.
def combinations_with_replacement(iterable, r: int)
def permutations(iterable, r: int? = none)
    Every order of all elements, or of r of them.
```

### `json`

JSON: `parse(text) -> Json`, `stringify(value) -> str`, also under Python's names `loads` and `dumps`.
Every value can be used where a Json is expected: `data: Json = {"name": "Budi", "age": 20, "tags": ["a"]}`.

```
enum Json
    def get(self, key) -> Json?
        none if there is no such field. AttributeError if this is not an object at all.
    def get(self, key, default: Json) -> Json
    def has(self, name: str) -> bool
    def keys(self) -> list[str]
    def values(self) -> list[Json]
    def items(self) -> list[(str, Json)]
    def append(self, value: Json)
    def reverse(self)
    def pop(self) -> Json
        Methods that values of more than one kind have; the others go to the text, list or dict inside.
    def pop(self, key) -> Json
    def pop(self, key, default: Json) -> Json
    def index(self, value: Json) -> int
    def count(self, value: Json) -> int
    def clear(self)
    def copy(self) -> Json
    def floor(self) -> int
    def ceil(self) -> int
    def kind(self) -> str
        null, bool, int, float, string, list, object, tuple or the name of a class
    def is_null(self) -> bool
    def as_bool(self) -> bool
        The value, or ValueError when it is of another kind.
    def as_int(self) -> int
    def as_float(self) -> float
    def as_str(self) -> str
    def as_list(self) -> list[Json]
    def as_dict(self) -> dict[str, Json]
    def is_integer(self) -> bool
        Methods of numbers
    def bit_length(self) -> int
    def bit_count(self) -> int
    def as_integer_ratio(self) -> (int, int)
extend dict[str, Json]
extend dict[Json, Json]
extend list[Json]
    def sum(self) -> Json
class JSONDecodeError(ValueError)
    What `parse` raises. `pos` counts characters from 0.
def parse(text: str) -> Json
    Raises ValueError with line and column.
def quote(s: str, ascii: bool = false) -> str
    Text with quotes and escapes. `ascii`: other characters are escaped too.
def to_json(value) -> Json
class JSONEncoder
    `class E(JSONEncoder)` with its own `default`, for `dumps(x, cls=E)`
    def default(self, o)
    def encode(self, o) -> str
def stringify(value: Json, indent: int = 0) -> str
    `indent` spaces per level; 0 gives compact text. Nan and infinities have no JSON form and become null.
def loads(text) -> Json
    Python's json module. Its output has blanks behind `,` and `:`, and only ASCII characters.
def dumps(value: Json, *, indent=none, sort_keys: bool = false, separators: (str, str)? = none, ensure_ascii: bool = true) -> str
def load(file: File) -> Json
def dump(value: Json, file: File, *, indent=none, sort_keys: bool = false, separators: (str, str)? = none, ensure_ascii: bool = true)
```

### `keyword`

Python's `keyword`: the words of Python 3

```
const kwlist = ["False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with", "yield"]
    Python's `keyword`: the words of Python 3
const softkwlist = ["_", "case", "match", "type"]
def iskeyword(s: str) -> bool
def issoftkeyword(s: str) -> bool
```

### `logging`

Python's `logging`. `exception(...)` and `exc_info=true` need the error that was caught: the compiler adds it.

```
const CRITICAL = 50
const FATAL = 50
const ERROR = 40
const WARNING = 30
const WARN = 30
const INFO = 20
const DEBUG = 10
const NOTSET = 0
const BASIC_FORMAT = "%(levelname)s:%(name)s:%(message)s"
def addLevelName(level: int, levelName: str)
def getLevelNamesMapping() -> dict[str, int]
def getLevelName(level)
    The name of a number, or the number of a name.
class LogRecord
    def getMessage(self) -> str
class Formatter
    def usesTime(self) -> bool
    def formatTime(self, record: LogRecord, datefmt: str? = none) -> str
    def formatException(self, ei: _Caught) -> str
        `ei`: the error, or what `record.exc_info` holds.
    def formatMessage(self, record: LogRecord) -> str
    def format(self, record: LogRecord) -> str
class Filter
    def filter(self, record: LogRecord) -> bool
        Whether the record is written.
class Filterer
    def addFilter(self, filter: _Test)
    def removeFilter(self, filter: Filter)
class Handler(Filterer)
    def setLevel(self, level: _Level)
    def setFormatter(self, fmt: Formatter?)
    def get_name(self) -> str?
    def set_name(self, name: str)
    def format(self, record: LogRecord) -> str
    def emit(self, record: LogRecord)
        What a handler of your own overrides.
    def handle(self, record: LogRecord) -> bool
    def flush(self)
    def close(self)
    def acquire(self)
    def release(self)
class StreamHandler(Handler)
    def emit(self, record: LogRecord)
    def flush(self)
    def setStream(self, stream: sys.TextIO)
class FileHandler(Handler)
    def emit(self, record: LogRecord)
    def close(self)
class NullHandler(Handler)
    def handle(self, record: LogRecord) -> bool
    def emit(self, record: LogRecord)
class Logger(Filterer)
    def setLevel(self, level: _Level)
    def getEffectiveLevel(self) -> int
    def isEnabledFor(self, level: int) -> bool
    def addHandler(self, hdlr: Handler)
    def removeHandler(self, hdlr: Handler)
    def hasHandlers(self) -> bool
    def getChild(self, suffix: str) -> Logger
    def debug(self, msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
    def info(self, msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
    def warning(self, msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
    def warn(self, msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
    def error(self, msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
    def exception(self, msg, *args: _Arg, exc_info: _Caught? = _Caught(none, "", true), stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
    def critical(self, msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
    def fatal(self, msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
    def log(self, level: int, msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
    def handle(self, record: LogRecord)
    def callHandlers(self, record: LogRecord)
root
lastResort
    Writes warnings and worse when nothing was configured.
def getLogger(name: str? = none) -> Logger
    The same name always gives the same logger; `a` is the parent of `a.b`.
def disable(level: _Level = CRITICAL)
def shutdown()
def basicConfig(filename = none, filemode: str = "a", format: str? = none, datefmt: str? = none, style: str = "%", level: _Level? = none, stream: sys.TextIO? = none,
    Does nothing if the root logger has handlers already, unless `force` is set.
def debug(msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
def info(msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
def warning(msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
def warn(msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
def error(msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
def exception(msg, *args: _Arg, exc_info: _Caught? = _Caught(none, "", true), stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
def critical(msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
def fatal(msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
def log(level: int, msg, *args: _Arg, exc_info: _Caught? = none, stack_info: bool = false, stacklevel: int = 1, extra: _Arg? = none)
```

### `math`

Mathematical functions. Results outside the domain are nan or inf as in IEEE 754; inside a `try` that waits for it they
raise the error of Python, see `raising.rs`.

```
const pi = 3.141592653589793
const e = 2.718281828459045
const tau = 6.283185307179586
const inf = 1.0 / 0.0
const nan = inf - inf
def sqrt(x: float) -> float
def cbrt(x: float) -> float
def exp(x: float) -> float
def log(x: float) -> float
def log(x: float, base: float) -> float
def log1p(x: float) -> float
    log(1 + x), exact for small x too: the method of the C library.
def expm1(x: float) -> float
    exp(x) - 1, exact for small x too: the method of the C library.
def exp2(x: float) -> float
def log2(x: float) -> float
def log10(x: float) -> float
def pow(x: float, y: float) -> float
def sin(x: float) -> float
def cos(x: float) -> float
def tan(x: float) -> float
def asin(x: float) -> float
def acos(x: float) -> float
def atan(x: float) -> float
def atan2(y: float, x: float) -> float
def asinh(x: float) -> float
def acosh(x: float) -> float
def atanh(x: float) -> float
def sinh(x: float) -> float
def cosh(x: float) -> float
def tanh(x: float) -> float
def degrees(x: float) -> float
def radians(x: float) -> float
def floor(x) -> int
def ceil(x) -> int
def trunc(x) -> int
def fabs(x: float) -> float
def modf(x: float) -> (float, float)
    The part after the point and the part before it, both with the sign of x.
def fmod(x: float, y: float) -> float
    Remainder with the sign of x, like C.
def hypot(x: float, y: float) -> float
def hypot(*xs: float) -> float
def dist(p, q) -> float
    The distance of two points.
def distance(x1: float, y1: float, x2: float, y2: float) -> float
def isnan(x: float) -> bool
def isinf(x: float) -> bool
def isfinite(x: float) -> bool
def isclose(a: float, b: float, rel_tol: float = 1e-9, abs_tol: float = 0.0) -> bool
def copysign(x: float, y: float) -> float
def remainder(x: float, y: float) -> float
    x - n * y for the nearest integer n, of two the even one
def fma(x: float, y: float, z: float) -> float
    x * y + z, rounded once
def frexp(x: float) -> (float, int)
    (m, e) with x == m * 2**e and 0.5 <= abs(m) < 1
def ldexp(x: float, i: int) -> float
    x * 2**i
def ulp(x: float) -> float
    The distance from x to the next larger float.
def nextafter(x: float, y: float) -> float
    The next float after x in the direction of y.
def nextafter(x: float, y: float, *, steps: int?) -> float
def erf(x: float) -> float
    The series and the continued fraction converge fast below and above 2.
    Quotients of polynomials for four ranges of x, as in the C library: every digit is the same as there.
def erfc(x: float) -> float
def gamma(x: float) -> float
def lgamma(x: float) -> float
    The logarithm of abs(gamma(x))
def sign(x) -> int
    -1, 0 or 1
def clamp(x, lo, hi)
def lerp(a: float, b: float, t: float) -> float
    Linear interpolation: a for t = 0, b for t = 1.
def inverse_lerp(a: float, b: float, x: float) -> float
    Inverse of lerp.
def smoothstep(a: float, b: float, x: float) -> float
def gcd(a: int, b: int) -> int
def gcd(*ns: int) -> int
def lcm(a: int, b: int) -> int
def lcm(*ns: int) -> int
def factorial(n: int) -> int
def comb(n: int, k: int) -> int
    Ways to choose k of n things, order does not matter.
def perm(n: int, k: int?) -> int
    Ways to arrange k of n things.
def perm(n: int) -> int
def isqrt(n: int) -> int
    Largest r with r * r <= n.
def is_prime(n: int) -> bool
def prod(iterable)
def prod(iterable, *, start)
def sumprod(p, q)
    The sum of the products of the elements at the same place.
def fsum(seq) -> float
    A sum that is rounded only once, at the end.
def mean(xs) -> float
def median(xs) -> float
def stdev(xs) -> float
    Population standard deviation.
```

### `multiprocessing`

Processes with memory of their own, as in Python. Results, errors and what goes through a queue or a pipe are copied.
On Linux and macOS a new process is a copy of the program (`fork`); elsewhere the work is done here, one after the other.

```
class TimeoutError(_process.ProcessError)
def cpu_count() -> int
def set_start_method(method: str?, force: bool = false)
    Accepted for Python programs.
def get_start_method(allow_none: bool = false) -> str
def freeze_support()
class Process
    def run(self)
    def start(self)
    def join(self, timeout: float? = none)
        `timeout` in seconds
    def is_alive(self) -> bool
    def pid(self) -> int?
    def ident(self) -> int?
    def exitcode(self) -> int?
    def terminate(self)
    def kill(self)
    def close(self)
def current_process() -> _Main
    The name is all that both kinds have in common.
def active_children() -> list[Process]
class AsyncResult[T]
    def get(self, timeout: float? = none) -> T
    def wait(self, timeout: float? = none)
    def ready(self) -> bool
    def successful(self) -> bool
class IMapIterator[T]
    The results one by one. An error of one of them is raised in its place, and the next one is there after that.
    def next(self, timeout: float? = none) -> T
        `timeout` in seconds
class Pool
    def map(self, func, iterable, chunksize: int? = none)
        `func(x)` for every x, `chunksize` of them in one task. Waits for all results.
    def starmap(self, func, iterable, chunksize: int? = none)
        `func(a, b)` for every (a, b)
    def map_async(self, func, iterable, chunksize: int? = none, callback=none, error_callback=none)
    def starmap_async(self, func, iterable, chunksize: int? = none, callback=none, error_callback=none)
    def imap(self, func, iterable, chunksize: int = 1)
        The results one by one, in order.
    def imap_unordered(self, func, iterable, chunksize: int = 1)
        The results one by one, as they are done.
    def apply(self, func, args=())
    def apply_async(self, func, args=(), callback=none, error_callback=none)
    def close(self)
        No more tasks; those that are there will be done.
    def terminate(self)
        Ends the workers at once.
    def join(self)
        Waits for the end of all tasks, after `close` or `terminate`.
class Queue[T]
    Between any processes. What is put there is copied; `put` only waits when `maxsize` things are in the queue.
    def put(self, obj: T, block: bool = true, timeout: float? = none)
    def get(self, block: bool = true, timeout: float? = none) -> T
    def put_nowait(self, obj: T)
    def get_nowait(self) -> T
    def qsize(self) -> int
    def empty(self) -> bool
    def full(self) -> bool
    def close(self)
    def join_thread(self)
    def cancel_join_thread(self)
class SimpleQueue[T](Queue[T])
class Connection[A, B]
    One end of a pipe: sends A, receives B.
    def send(self, obj: A)
    def recv(self) -> B
        EOFError when nothing is left and the other end is closed.
    def poll(self, timeout: float? = 0.0) -> bool
        Whether `recv` would find something, or the end.
    def close(self)
def Pipe[A, B](duplex: bool = true) -> (Connection[A, B], Connection[B, A])
    Two ends that are connected. With duplex=False the first one only receives and the second one only sends.
class Lock
    def acquire(self, block: bool = true, timeout: float? = none) -> bool
    def release(self)
def RLock() -> Lock
    The process that has it may take it again.
```

### `multiprocessing.connection`

The type of the ends of a `multiprocessing.Pipe`, for annotations.

### `multiprocessing.dummy`

`multiprocessing.dummy.Pool` is `multiprocessing.pool.ThreadPool`: a program has one thread.

### `multiprocessing.pool`

`Pool` with the types that belong to it, and `ThreadPool`, which does each task at once: a program has one thread.

```
class ThreadPool
    def map(self, func, iterable, chunksize: int? = none)
    def starmap(self, func, iterable, chunksize: int? = none)
    def map_async(self, func, iterable, chunksize: int? = none, callback=none, error_callback=none)
    def starmap_async(self, func, iterable, chunksize: int? = none, callback=none, error_callback=none)
    def imap(self, func, iterable, chunksize: int = 1)
    def imap_unordered(self, func, iterable, chunksize: int = 1)
    def apply(self, func, args=())
    def apply_async(self, func, args=(), callback=none, error_callback=none)
    def close(self)
    def terminate(self)
    def join(self)
```

### `operator`

Operators as functions, as in Python: `reduce(mul, xs)`, `map(neg, xs)`. `itemgetter(1)`,
`attrgetter("name")` and `methodcaller("strip")` are part of the language: they become lambdas.

```
def add(a, b)
    Operators as functions, as in Python: `reduce(mul, xs)`, `map(neg, xs)`. `itemgetter(1)`,
    `attrgetter("name")` and `methodcaller("strip")` are part of the language: they become lambdas.
def sub(a, b)
def mul(a, b)
def truediv(a, b)
def floordiv(a, b)
def mod(a, b)
def pow(a, b)
def neg(a)
def pos(a)
def abs(a)
def eq(a, b) -> bool
def ne(a, b) -> bool
def lt(a, b) -> bool
def le(a, b) -> bool
def gt(a, b) -> bool
def ge(a, b) -> bool
def and_(a, b)
def or_(a, b)
def xor(a, b)
def invert(a)
def lshift(a, b)
def rshift(a, b)
def not_(a) -> bool
def truth(a) -> bool
def concat(a, b)
def contains(a, b) -> bool
def getitem(a, i)
def setitem(a, i, x)
def delitem(a, i)
def is_(a, b) -> bool
def is_not(a, b) -> bool
def index(a: int) -> int
def inv(a)
def countOf(a, b) -> int
def indexOf(a, b) -> int
def length_hint(a, default: int = 0) -> int
def iadd(a, b)
    The value of `a += b`: a list changes, a number does not.
def isub(a, b)
def imul(a, b)
def iand(a, b)
def ior(a, b)
def ixor(a, b)
def iconcat(a, b)
```

### `os`

Files, folders, the environment and the process. A path is a str or a pathlib.Path. In a browser there are no
files: the functions raise OSError, `exists` and its relatives say false.

```
name
linesep
F_OK = 0
X_OK = 1
W_OK = 2
R_OK = 4
SEEK_SET = 0
SEEK_CUR = 1
SEEK_END = 2
def fspath(path) -> str
def fsencode(filename) -> bytes
def fsdecode(filename) -> str
def get_exec_path() -> list[str]
def urandom(size: int) -> bytes
    Random bytes that nobody can guess
def strerror(code: int) -> str
def args() -> list[str]
    Program arguments without the program name.
def exit(code: int = 0)
def getpid() -> int
def cpu_count() -> int
def env(name: str) -> str?
def env(name: str, default: str) -> str
def getenv(name: str) -> str?
def getenv(name: str, default)
def putenv(name: str, value: str)
def unsetenv(name: str)
environ
def read(path, size: int = -1)
    With a number from `open` or `tempfile.mkstemp`: `read(fd, 100)` gives bytes, `write(fd, data)` how many were written.
def write(path, data)
def append(path, text: str)
O_RDONLY = 0
O_WRONLY = 1
O_RDWR = 2
O_CREAT = 0o100
O_EXCL = 0o200
O_TRUNC = 0o1000
O_APPEND = 0o2000
def open(path, flags: int, mode: int = 0o777) -> int
def close(fd: int)
def fdopen(fd: int, mode: str = "r", buffering: int = -1, encoding: str? = none, errors: str? = none, newline: str? = none) -> File
def getcwd() -> str
def chdir(path)
def remove(path)
alias unlink = remove
def rename(src, dst)
def replace(src, dst)
    Also replaces a file that is there, on every system.
def mkdir(path, mode: int = 0o777)
def makedirs(path, mode: int = 0o777, exist_ok: bool = false)
    Creates the missing parents too.
def rmdir(path)
def removedirs(path)
    Then the parents, as long as they are empty.
def listdir(path = ".") -> list[str]
    Sorted names, without "." and "..".
class DirEntry
    def is_dir(self, follow_symlinks: bool = true) -> bool
    def is_file(self, follow_symlinks: bool = true) -> bool
    def is_symlink(self) -> bool
    def stat(self, follow_symlinks: bool = true) -> stat_result
def scandir(path = ".") -> iter[DirEntry]
def walk(top, topdown: bool = true, onerror = none, followlinks: bool = false) -> iter[(str, list[str], list[str])]
    (folder, names of folders, names of files) for `top` and everything below. Folders that are removed from the
    second list are left out, if `topdown`. A folder that cannot be read is left out, too; `onerror` gets the error.
struct stat_result
def stat(path, follow_symlinks: bool = true) -> stat_result
def lstat(path) -> stat_result
def access(path, mode: int) -> bool
def chmod(path, mode: int)
def utime(path, times: (float, float)? = none)
    `times`: last access and last change in seconds since 1970; none = now.
def symlink(src, dst, target_is_directory: bool = false)
def readlink(path) -> str
struct terminal_size
def get_terminal_size() -> terminal_size
def system(command: str) -> int
    Runs a line in the shell. The result is the exit status times 256, or the number of a signal, as on Unix.
```

### `os.path`

The text of paths and questions about files. A path is a str or a pathlib.Path. `os` has the same functions:
`os.join(...)` = `os.path.join(...)`. Windows understands `/` too, so results are always written with it.

```
sep = "/"
altsep
extsep = "."
curdir = "."
pardir = ".."
pathsep
devnull
defpath
def exists(path) -> bool
def lexists(path) -> bool
    Also true for a link that leads nowhere.
def isfile(path) -> bool
def isdir(path) -> bool
def islink(path) -> bool
def isabs(path) -> bool
def getsize(path) -> int
def getatime(path) -> float
def getmtime(path) -> float
def getctime(path) -> float
def samefile(a, b) -> bool
def join(a) -> str
def join(a, b) -> str
def join(a, b, c) -> str
def join(a, b, c, d) -> str
def join(a, *rest) -> str
def split(path) -> (str, str)
    "a/b.txt" -> ("a", "b.txt")
def basename(path) -> str
    "a/b.txt" -> "b.txt"
def dirname(path) -> str
    "a/b.txt" -> "a"; "/a" -> "/"; "a" -> ""
def splitext(path) -> (str, str)
    "a/b.tar.gz" -> ("a/b.tar", ".gz"). Leading dots belong to the name.
def ext(path) -> str
    "a/b.tar.gz" -> ".gz"; "" when there is none.
def stem(path) -> str
    "a/b.txt" -> "b"
def splitdrive(path) -> (str, str)
    ("C:", "/x") on Windows, ("", path) elsewhere.
def normcase(path) -> str
def normpath(path) -> str
    Resolves "." and ".." and doubled slashes in the text of the path.
alias normalize = normpath
def abspath(path) -> str
def realpath(path, strict: bool = false) -> str
    Follows links. Parts that do not exist stay as they are; with `strict` they are an error.
def relpath(path, start = ".") -> str
    The way from the folder `start` to `path`.
def commonprefix(paths) -> str
    The longest common start, character by character.
def commonpath(paths) -> str
    The longest common folder.
def expanduser(path) -> str
    "~/x" -> the x in the home of the user. "~name" stays.
def expandvars(path) -> str
    $NAME and ${NAME}; unknown names stay.
```

### `pathlib`

Paths of files as objects. `PurePath` only works with the text and does so everywhere, `Path` also asks the system.
Results are sorted and written with `/` on every system.

```
class PurePath
    def as_posix(self) -> str
    def drive(self) -> str
    def root(self) -> str
    def anchor(self) -> str
    def parts(self) -> tuple[str, ...]
    def name(self) -> str
    def suffix(self) -> str
    def suffixes(self) -> list[str]
    def stem(self) -> str
    def parent(self) -> PurePath
    def parents(self) -> tuple[PurePath, ...]
    def joinpath(self) -> PurePath
    def joinpath(self, *rest) -> PurePath
    def with_segments(self, a) -> PurePath
    def with_name(self, name: str) -> PurePath
    def with_stem(self, stem: str) -> PurePath
    def with_suffix(self, suffix: str) -> PurePath
    def relative_to(self, other, walk_up: bool = false) -> PurePath
    def is_relative_to(self, other) -> bool
    def is_absolute(self) -> bool
    def match(self, pattern) -> bool
        The pattern is compared from the right, unless it is absolute. `**` means the same as `*`.
    def full_match(self, pattern) -> bool
        The pattern must fit all of the path; `**` stands for any number of parts.
    def as_uri(self) -> str
class Path(PurePath)
    def cwd() -> Path
    def home() -> Path
    def parent(self) -> Path
    def parents(self) -> tuple[Path, ...]
    def joinpath(self) -> Path
    def joinpath(self, *rest) -> Path
    def with_segments(self, a) -> Path
    def with_name(self, name: str) -> Path
    def with_stem(self, stem: str) -> Path
    def with_suffix(self, suffix: str) -> Path
    def relative_to(self, other, walk_up: bool = false) -> Path
    def exists(self, follow_symlinks: bool = true) -> bool
    def is_file(self, follow_symlinks: bool = true) -> bool
    def is_dir(self, follow_symlinks: bool = true) -> bool
    def is_symlink(self) -> bool
    def stat(self, follow_symlinks: bool = true) -> os.stat_result
    def lstat(self) -> os.stat_result
    def samefile(self, other) -> bool
    def absolute(self) -> Path
    def resolve(self, strict: bool = false) -> Path
        Absolute, without ".." and links.
    def readlink(self) -> Path
    def expanduser(self) -> Path
    def open(self, mode: str = "r", buffering: int = -1, encoding: str? = none, errors: str? = none, newline: str? = none) -> File
    def read_text(self, encoding: str? = none, errors: str? = none, newline: str? = none) -> str
    def write_text(self, data: str, encoding: str? = none, errors: str? = none, newline: str? = none) -> int
    def read_bytes(self) -> bytes
    def write_bytes(self, data: bytes) -> int
    def touch(self, mode: int = 0o666, exist_ok: bool = true)
    def mkdir(self, mode: int = 0o777, parents: bool = false, exist_ok: bool = false)
    def chmod(self, mode: int)
    def unlink(self, missing_ok: bool = false)
    def rmdir(self)
    def rename(self, target) -> Path
        The result is the new path.
    def replace(self, target) -> Path
    def symlink_to(self, target, target_is_directory: bool = false)
    def iterdir(self) -> iter[Path]
    def walk(self, top_down: bool = true, on_error = none, follow_symlinks: bool = false) -> iter[(Path, list[str], list[str])]
    def glob(self, pattern, case_sensitive: bool? = none, recurse_symlinks: bool = false) -> iter[Path]
        Everything below this folder that fits the pattern, sorted within each folder. `**` stands for any number of folders.
    def rglob(self, pattern, case_sensitive: bool? = none, recurse_symlinks: bool = false) -> iter[Path]
alias PurePosixPath = PurePath
alias PosixPath = Path
```

### `platform`

The system the program runs on. In a browser: "Browser" and "wasm32".

```
def system() -> str
def node() -> str
def release() -> str
def version() -> str
def machine() -> str
def processor() -> str
def platform() -> str
def python_version() -> str
    The version of Python whose rules WeaR follows.
def python_implementation() -> str
def python_version_tuple() -> (str, str, str)
def architecture() -> (str, str)
struct uname_result
def uname() -> uname_result
```

### `pprint`

Python's `pprint`: values in lines that are not too long. It works on a tree made from the value first,
because the parts of a value have many types.

```
class PrettyPrinter
    def pformat(self, object) -> str
    def pprint(self, object)
def pformat(object, indent: int = 1, width: int = 80, depth: int? = none, compact: bool = false, sort_dicts: bool = true, underscore_numbers: bool = false) -> str
def pprint(object, stream: sys.TextIO? = none, indent: int = 1, width: int = 80, depth: int? = none, compact: bool = false, sort_dicts: bool = true, underscore_numbers: bool = false)
def pp(object, stream: sys.TextIO? = none, indent: int = 1, width: int = 80, depth: int? = none, compact: bool = false, sort_dicts: bool = false, underscore_numbers: bool = false)
    Like pprint, but the keys keep their order.
def saferepr(object) -> str
    One line, with sorted keys.
```

### `queue`

Queues with the functions of Python. A program has one thread, so a queue that is empty or full stays so:
where Python would wait for another thread, `get` and `put` raise `Empty` and `Full` at once.

```
class Empty(Error)
class Full(Error)
class ShutDown(Error)
class Queue[T](_Base[T])
class SimpleQueue[T](_Base[T])
class LifoQueue[T](_Base[T])
class PriorityQueue[T](_Base[T])
    The smallest item comes first.
```

### `random`

Pseudo-random numbers with the generator of Python (MT19937) and its algorithms: a seed gives the numbers that
it gives there, on every target. Without a seed they come from xoshiro128++, which is faster. Not for cryptography.

```
class Random
    False: the numbers come from xoshiro128++, and the lists are empty.
    def seed(self, a = none)
        A number, a text, bytes or none
    def getstate(self) -> (int, tuple[int, ...], float?)
    def setstate(self, state: (int, tuple[int, ...], float?))
    def bits(self) -> u32
        32 random bits.
    def random(self) -> float
        0 <= x < 1, 53 random bits.
    def getrandbits(self, k: int) -> int
    def randbytes(self, n: int) -> bytes
    def uniform(self, a: float, b: float) -> float
    def randint(self, a: int, b: int) -> int
        a <= x <= b
    def randrange(self, stop: int) -> int
    def randrange(self, start: int, stop: int, step: int = 1) -> int
    def chance(self, probability: float) -> bool
    def choice(self, seq)
        One element of a list, or one character of a str.
    def choices(self, population, weights = none, *, cum_weights = none, k: int = 1)
        k elements, the same one more than once if it happens so.
    def shuffle(self, x)
        In place (Fisher-Yates).
    def sample(self, population, k: int, *, counts = none)
        k different elements in random order; `counts` tells how often each one is there.
    def gauss(self, mu: float = 0.0, sigma: float = 1.0) -> float
        Normal distribution
    def normalvariate(self, mu: float = 0.0, sigma: float = 1.0) -> float
    def lognormvariate(self, mu: float = 0.0, sigma: float = 1.0) -> float
    def triangular(self, low: float = 0.0, high: float = 1.0, mode: float? = none) -> float
    def expovariate(self, lambd: float = 1.0) -> float
    def paretovariate(self, alpha: float) -> float
    def weibullvariate(self, alpha: float, beta: float) -> float
    def gammavariate(self, alpha: float, beta: float) -> float
        The mean is alpha * beta.
    def betavariate(self, alpha: float, beta: float) -> float
    def vonmisesvariate(self, mu: float, kappa: float) -> float
        An angle around mu
    def binomialvariate(self, n: int = 1, p: float = 0.5) -> int
        How many of n trials succeed if each one does with the probability p.
class SystemRandom(Random)
    Numbers from the system; they cannot be repeated.
    def seed(self, a = none)
def seed(a = none)
def getstate() -> (int, tuple[int, ...], float?)
def setstate(state: (int, tuple[int, ...], float?))
def random() -> float
def getrandbits(k: int) -> int
def randbytes(n: int) -> bytes
def uniform(a: float, b: float) -> float
def randint(a: int, b: int) -> int
def randrange(stop: int) -> int
def randrange(start: int, stop: int, step: int = 1) -> int
def chance(probability: float) -> bool
def choice(seq)
def choices(population, weights = none, *, cum_weights = none, k: int = 1)
def shuffle(x)
def sample(population, k: int, *, counts = none)
def gauss(mu: float = 0.0, sigma: float = 1.0) -> float
def normalvariate(mu: float = 0.0, sigma: float = 1.0) -> float
def lognormvariate(mu: float = 0.0, sigma: float = 1.0) -> float
def triangular(low: float = 0.0, high: float = 1.0, mode: float? = none) -> float
def expovariate(lambd: float = 1.0) -> float
def paretovariate(alpha: float) -> float
def weibullvariate(alpha: float, beta: float) -> float
def gammavariate(alpha: float, beta: float) -> float
def betavariate(alpha: float, beta: float) -> float
def vonmisesvariate(mu: float, kappa: float) -> float
def binomialvariate(n: int = 1, p: float = 0.5) -> int
```

### `re`

Regular expressions with the syntax, the messages and the results of Python's `re` (backtracking matcher).

Supported: . ^ $ \A \Z \b \B, \d \w \s and their negations, [classes], (groups), (?:...), (?P<name>...), |,
greedy, lazy and possessive * + ? {m} {m,n}, \1, (?P=name), (?=...), (?!...), (?<=...), (?<!...), (?>...),
(?(1)yes|no), (?#...), flags a i m s x as in (?im), as in (?i:...) or as an argument.
An invalid pattern raises `re.error`, which is a ValueError here.

```
class PatternError(ValueError)
    `msg` without the place, which is `pos`
alias error = PatternError
class Match
    A successful match.
    def group(self) -> str
    def group(self, g) -> str
        Text of a group by number or name. A group that took no part gives "", so that the text can be used
        at once; it is none where the program compares it with none or prints it, and in `groups()` and `groupdict()`.
    def group(self, a, b) -> (str, str)
    def group(self, a, b, c) -> (str, str, str)
    def group(self, a, b, c, d) -> (str, str, str, str)
    def groups(self, default: str? = none) -> tuple[str?, ...]
        Groups 1, 2, ..., with `default` for those that took no part
    def group_dict(self) -> dict[str, str]
    def groupdict(self, default: str? = none) -> dict[str, str?]
    def lastindex(self) -> int?
    def lastgroup(self) -> str?
    def start(self, g = 0) -> int
    def end(self, g = 0) -> int
    def span(self, g = 0) -> (int, int)
    def string(self) -> str
    def expand(self, template: str) -> str
        The text of `template` with the groups for \1 and \g<name>
class Pattern
    def match(self, s: str, pos: int = 0, endpos: int? = none) -> Match?
        At the start of the text, or at `pos`. The text ends at `endpos` for all of these.
    def fullmatch(self, s: str, pos: int = 0, endpos: int? = none) -> Match?
        The whole text.
    def search(self, s: str, pos: int = 0, endpos: int? = none) -> Match?
        First match anywhere, or from `pos` on.
    def test(self, s: str) -> bool
    def matches(self, s: str, pos: int = 0, endpos: int? = none) -> list[Match]
        All matches that do not overlap, from left to right.
    def find_all(self, s: str, pos: int = 0, endpos: int? = none) -> list[str]
        Texts of all matches; with one group in the pattern the texts of that group.
    def replace(self, s: str, replacement: str, count: int = 0) -> str
        `replacement` may contain \1, \g<name> and \\. A count of 0 replaces all matches.
    def replace_with(self, s: str, f: fn(Match) -> str, count: int = 0) -> str
    def sub(self, replacement, s: str, count: int = 0) -> str
        The names of Python. `replacement` may be a function here.
    def subn(self, replacement, s: str, count: int = 0) -> (str, int)
        The new text and how many matches were replaced.
    def findall(self, s: str, pos: int = 0, endpos: int? = none) -> list[str]
        With several groups the compiler makes a list of tuples of it, if it can see the pattern.
    def finditer(self, s: str, pos: int = 0, endpos: int? = none) -> list[Match]
    def groupindex(self) -> dict[str, int]
    def split(self, s: str, maxsplit: int = 0) -> list[str]
        Pieces between the matches, at most `maxsplit` splits (0: no limit), and between them the texts of the
        groups. A group that took no part gives "", where Python has none.
const NOFLAG = 0
    Flags as in Python: `re.I | re.M`; `flags` may also be a text with the letters: "im".
const IGNORECASE = 2
const MULTILINE = 8
const DOTALL = 16
const UNICODE = 32
const VERBOSE = 64
const ASCII = 256
const I = IGNORECASE
const M = MULTILINE
const S = DOTALL
const U = UNICODE
const X = VERBOSE
const A = ASCII
alias RegexFlag = int
struct Flags
def compile(pattern, flags: Flags = Flags(0)) -> Pattern
def purge()
def match(pattern, s: str, flags: Flags = Flags(0)) -> Match?
def fullmatch(pattern, s: str, flags: Flags = Flags(0)) -> Match?
def search(pattern, s: str, flags: Flags = Flags(0)) -> Match?
def test(pattern, s: str, flags: Flags = Flags(0)) -> bool
def matches(pattern, s: str, flags: Flags = Flags(0)) -> list[Match]
def find_all(pattern, s: str, flags: Flags = Flags(0)) -> list[str]
def replace(pattern, replacement: str, s: str, flags: Flags = Flags(0)) -> str
def sub(pattern, replacement, s: str, count: int = 0, flags: Flags = Flags(0)) -> str
    Like `replace` with the order of parameters of Python; `replacement` may be a function that gets the Match.
    A count of 0 replaces all matches.
def subn(pattern, replacement, s: str, count: int = 0, flags: Flags = Flags(0)) -> (str, int)
def split(pattern, s: str, maxsplit: int = 0, flags: Flags = Flags(0)) -> list[str]
    At most `maxsplit` splits; 0: no limit.
def findall(pattern, s: str, flags: Flags = Flags(0)) -> list[str]
    The names of Python's re module.
alias finditer = matches
def escape(text: str) -> str
    Puts a backslash before every character with a special meaning.
```

### `sched`

Runs functions at given times, as Python's `sched` does.

```
class Event
class scheduler
    def enterabs(self, time: float, priority: int, action, argument = ()) -> Event
        `argument` is the tuple of the arguments for `action`.
    def enter(self, delay: float, priority: int, action, argument = ()) -> Event
    def cancel(self, event: Event)
    def empty(self) -> bool
    def queue(self) -> list[Event]
    def run(self, blocking: bool = true) -> float?
        Waits for every event; without `blocking` it runs those that are due and returns the time until the next one.
```

### `secrets`

Python's `secrets`: random values that nobody can guess, from the system's source.

```
def token_bytes(nbytes: int? = none) -> bytes
def token_hex(nbytes: int? = none) -> str
def token_urlsafe(nbytes: int? = none) -> str
    Text for URLs, about 1.3 characters for each byte.
def randbits(k: int) -> int
    An int of `k` bits; JavaScript has only 53.
def randbelow(exclusive_upper_bound: int) -> int
    0 <= x < exclusive_upper_bound, each with the same chance.
def choice[T](seq: list[T]) -> T
def compare_digest[T](a: T, b: T) -> bool
    Compares two str or two bytes in a time that does not tell where they differ.
```

### `shlex`

Splitting and quoting the words of a command line as a Unix shell does it

```
def split(s: str, comments: bool = false, posix: bool = true) -> list[str]
    `comments`: "#" begins a comment. Without `posix` the quotes stay in the words.
def quote(s: str) -> str
    A text that the shell reads as one word
def join(split_command) -> str
```

### `shutil`

Copies, moves and removes files and whole folders. The results are paths as str.

```
class Error(OSError)
class SameFileError(Error)
def copyfile(src, dst) -> str
    Only the contents; `dst` is the name of the new file.
def copyfileobj(fsrc, fdst, length: int = 0)
    The rest of one open file into another.
def copymode(src, dst)
def copystat(src, dst)
def copy(src, dst) -> str
    Contents and permissions; `dst` may be a folder.
def copy2(src, dst) -> str
    Also the time of the last change.
def ignore_patterns(*patterns: str) -> fn(str, list[str]) -> list[str]
    For `copytree`: leaves names out that fit one of the patterns.
def copytree(src, dst, symlinks: bool = false, ignore = none, dirs_exist_ok: bool = false) -> str
    `ignore(folder, names)` gives the names to leave out.
def rmtree(path, ignore_errors: bool = false)
    Removes a folder with everything in it. Links are removed, not followed.
def move(src, dst) -> str
    `dst` may be a folder, which gets `src` as a member, or the new name.
def which(cmd, mode: int = 1, path: str? = none) -> str?
    The file that runs when `cmd` is typed, or none.
def get_terminal_size(fallback: (int, int) = (80, 24)) -> os.terminal_size
    Columns and lines, from COLUMNS and LINES, the terminal, or `fallback`.
```

### `statistics`

Averages, spread and relations of numbers. The functions give floats, also where Python gives an int
(`mean([1, 3])` is 2.0). Elements of type `Fraction` and `Decimal` keep their type in averages.

```
class StatisticsError(ValueError)
def mean(data)
def fmean(data, weights = none) -> float
def geometric_mean(data) -> float
def harmonic_mean(data, weights = none) -> float
def median(data)
def median_low(data)
def median_high(data)
def median_grouped(data, interval: float = 1.0) -> float
    The data are middles of classes of the width `interval`.
def mode(data)
    The most frequent value; the first one of several.
def multimode(data)
    All of the most frequent values.
def quantiles(data, *, n: int = 4, method: str = "exclusive") -> list[float]
    n - 1 points that divide the data into n groups of the same size.
def variance(data, xbar = none)
    Of a sample (divides by n - 1).
def stdev(data, xbar = none)
def pvariance(data, mu = none)
    Of a whole population (divides by n).
def pstdev(data, mu = none)
def covariance(x, y) -> float
def correlation(x, y, *, method: str = "linear") -> float
    From -1 to 1. With method="ranked" only the order of the values counts.
struct LinearRegression
def linear_regression(x, y, *, proportional: bool = false) -> LinearRegression
    The line `y = slope * x + intercept` with the smallest squares of the distances.
struct NormalDist
    def from_samples(data) -> NormalDist
    def mean(self) -> float
    def median(self) -> float
    def mode(self) -> float
    def stdev(self) -> float
    def variance(self) -> float
    def samples(self, n: int, *, seed = none) -> list[float]
    def pdf(self, x: float) -> float
    def cdf(self, x: float) -> float
    def inv_cdf(self, p: float) -> float
    def quantiles(self, n: int = 4) -> list[float]
    def overlap(self, other: NormalDist) -> float
        The area below both curves.
    def zscore(self, x: float) -> float
def kde(data, h: float, kernel: str = "normal", *, cumulative: bool = false) -> fn(float) -> float
    A function that estimates the density (or with `cumulative` the part below a place) from samples.
    def density(x: float) -> float
    def part(x: float) -> float
def kde_random(data, h: float, kernel: str = "normal", *, seed = none) -> fn() -> float
    A function that draws from what `kde(data, h, kernel)` estimates.
```

### `string`

Sets of characters.

```
const ascii_lowercase = "abcdefghijklmnopqrstuvwxyz"
const ascii_uppercase = "ABCDEFGHIJKLMNOPQRSTUVWXYZ"
const ascii_letters = ascii_lowercase + ascii_uppercase
const digits = "0123456789"
const hexdigits = "0123456789abcdefABCDEF"
const octdigits = "01234567"
const punctuation = "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~"
const whitespace = " \t\n\r\x0b\x0c"
const printable = digits + ascii_letters + punctuation + whitespace
def capwords(s: str, sep: str? = none) -> str
    Every word with a capital first letter. Without `sep` also the blanks between the words become one.
class Template
    Text with `$name` and `${name}`; `$$` is one dollar sign.
    def substitute(self, __mapping: _Value = _Value.Many([], true), __named: dict[str, _Value] = {}) -> str
        The values come from a dict or as `name=value`.
    def safe_substitute(self, __mapping: _Value = _Value.Many([], true), __named: dict[str, _Value] = {}) -> str
        Placeholders without a value stay as they are.
    def is_valid(self) -> bool
    def get_identifiers(self) -> list[str]
```

### `struct`

Numbers and texts in the form of C structures. The compiler reads the format of `unpack`, which says what the
result is, so it has to stand in the program: `struct.unpack("<IH", data)` or `Struct("<IH")`.

```
class error(Error)
def calcsize(format) -> int
def pack(format, *values) -> bytes
def pack_into(format, buffer: bytearray, offset: int, *values)
def unpack(format, buffer)
    The compiler writes something else for calls of these.
def unpack_from(format, buffer, offset: int = 0)
def iter_unpack(format, buffer)
class Struct
    def pack(self, *values) -> bytes
```

### `subprocess`

Runs other programs and waits for them. A program gets its arguments as they are, no shell looks at them, unless
shell=true. Output that is kept is always text; it is "" when it was not kept.

```
PIPE = -1
STDOUT = -2
DEVNULL = -3
class SubprocessError(Error)
class CalledProcessError(SubprocessError)
class TimeoutExpired(SubprocessError)
class CompletedProcess
    def check_returncode(self)
def run(args, input: str? = none, capture_output: bool = false, text: bool = true, check: bool = false, cwd = "", env = none,
    `args` is a list of str (or of Path), or only the name of a program; a line for the shell with shell=true. The outputs
    may be PIPE, DEVNULL, a file that is open for writing and, for `stderr`, STDOUT. Programs print to the terminal
    otherwise. `encoding` and `errors` are accepted for Python programs.
def check_output(args, input: str? = none, text: bool = true, cwd = "", env = none, timeout: float? = none, shell: bool = false,
    The output of a program; a status other than 0 is an error.
def call(args, cwd = "", env = none, timeout: float? = none, shell: bool = false, stdin = none, stdout = none, stderr = none) -> int
    The status of a program.
def check_call(args, cwd = "", env = none, timeout: float? = none, shell: bool = false, stdin = none, stdout = none, stderr = none) -> int
def getstatusoutput(cmd: str) -> (int, str)
    Status and output of a line in the shell, without the last line break.
def getoutput(cmd: str) -> str
```

### `sys`

Names that Python programs expect; `os` has the same things and more.

```
argv: list[str]
    argv[0] is the program itself.
executable
maxsize
byteorder = "little"
const maxunicode = 1114111
platform
    "linux", "win32", "darwin" or "browser"
version_info
    The version of Python whose rules WeaR follows.
version
const hexversion = 0x030D00F0
float_info
def getdefaultencoding() -> str
def getfilesystemencoding() -> str
def intern(text: str) -> str
    Equal texts are equal without it.
def exit(code = none)
    Ends the program unless somebody catches the SystemExit. `exit("text")` reports an error, as in Python.
def setrecursionlimit(limit: int)
    Recursion is limited by the stack only.
def getrecursionlimit() -> int
struct TextIO
    What a function takes that writes to any object with a method `write`.
stdin
stderr
```

### `tempfile`

Files and folders with new names for a short time. The folder is $TMPDIR, $TEMP, $TMP or the one of the system.

```
def gettempdir() -> str
def gettempprefix() -> str
def mkdtemp(suffix: str = "", prefix: str = "tmp", dir = "") -> str
    A new empty folder that only its owner can use. Nobody removes it.
def mkstemp(suffix: str = "", prefix: str = "tmp", dir = "", text: bool = false) -> (int, str)
    A new empty file that only its owner can use, and its number, see `os.fdopen` and `os.close`. Nobody removes it.
class TemporaryDirectory
    `with TemporaryDirectory() as path:` removes the folder and everything in it at the end.
    def cleanup(self)
def NamedTemporaryFile(mode: str = "w+", buffering: int = -1, encoding: str = "utf-8", newline: str? = none, suffix: str = "", prefix: str = "tmp", dir = "", delete: bool = true) -> _TextFile
    A file with the name `f.name`, removed when it is closed unless delete=false. Text, unless the mode has a `b`.
```

### `testing`

Unit tests.
```
import testing
t = testing.Suite("math")
t.test("add", () => testing.assert_eq(1 + 1, 2))
t.finish()
```


```
class AssertionError(Error)
def assert_eq(actual, expected, message: str = "")
def assert_ne(actual, other, message: str = "")
def assert_true(condition: bool, message: str = "")
def assert_false(condition: bool, message: str = "")
def assert_close(actual: float, expected: float, tolerance: float = 1e-9, message: str = "")
def assert_raises(f: fn(), message: str = "") -> Error
    The error that `f` raises; fails if there is none.
class Suite
    Runs named tests and counts the results.
    def test(self, name: str, f: fn())
    def finish(self)
        Prints the summary; the program ends with status 1 if a test failed.
```

### `text`

Layout of plain text.

```
def wrap(text: str, width: int = 70, indent: str = "") -> list[str]
    Lines of at most `width` characters. White space, line ends included, separates words; a longer word is cut.
def fill(text: str, width: int = 70) -> str
def indent(text: str, prefix: str) -> str
    Puts `prefix` before every line that is not blank.
def dedent(text: str) -> str
    Removes the white space that all lines have in common at their start.
def shorten(text: str, width: int, mark: str = "...") -> str
    Cuts at `width` characters and marks the cut.
def table(rows: list[list[str]]) -> str
    Aligned columns. The first row is the header. Columns of numbers (also 1,234.5) are aligned to the right.
```

### `textwrap`

Python's `textwrap`. The module `text` has simpler functions and tables.

```
class TextWrapper
    def wrap(self, text: str) -> list[str]
        The lines of `text`, at most `width` characters long. All white space counts as blanks.
    def fill(self, text: str) -> str
def wrap(text: str, width: int = 70, initial_indent: str = "", subsequent_indent: str = "", expand_tabs: bool = true, replace_whitespace: bool = true, fix_sentence_endings: bool = false, break_long_words: bool = true, drop_whitespace: bool = true, break_on_hyphens: bool = true, tabsize: int = 8, max_lines: int? = none, placeholder: str = " [...]") -> list[str]
def fill(text: str, width: int = 70, initial_indent: str = "", subsequent_indent: str = "", expand_tabs: bool = true, replace_whitespace: bool = true, fix_sentence_endings: bool = false, break_long_words: bool = true, drop_whitespace: bool = true, break_on_hyphens: bool = true, tabsize: int = 8, max_lines: int? = none, placeholder: str = " [...]") -> str
def shorten(text: str, width: int, initial_indent: str = "", break_long_words: bool = true, break_on_hyphens: bool = true, placeholder: str = " [...]") -> str
    White space becomes one blank; what does not fit is left out at the end.
def dedent(text: str) -> str
    Removes the blanks and tabs that all lines have in common at their start.
def indent(text: str, prefix: str, predicate = none) -> str
    Puts `prefix` before the lines for which `predicate` is true, or before all that are not blank.
```

### `threading`

A program has one thread, so a lock is always free. Work on several cores is in `multiprocessing` and `concurrent.futures`.

```
class Lock
    def acquire(self, blocking: bool = true, timeout: float = -1.0) -> bool
    def release(self)
    def locked(self) -> bool
class RLock
    The same one may take it several times.
    def acquire(self, blocking: bool = true, timeout: float = -1.0) -> bool
    def release(self)
```

### `time`

Clocks, pauses and calendar dates. The first part has what is WeaR's own, all of it in UTC and in the
proleptic Gregorian calendar; the functions of Python's `time` follow at the end.

```
def now() -> float
    Seconds since 1970-01-01 00:00 UTC.
def monotonic() -> float
    Seconds from an arbitrary start; never goes back. For measuring.
alias time = now
    The names of Python's time module.
alias perf_counter = monotonic
def sleep(seconds: float)
    No effect in browsers.
def format_duration(seconds: float) -> str
    0.0000042 -> "4.2 us", 0.0125 -> "12.5 ms", 3.5 -> "3.50 s", 75 -> "1m 15s", 93784 -> "1d 2h 3m 4s"
class Stopwatch
    Measures: `watch = Stopwatch()` ... `watch.elapsed()`.
    def reset(self)
    def elapsed(self) -> float
def is_leap(year: int) -> bool
def days_in_month(year: int, month: int) -> int
def days_from_civil(year: int, month: int, day: int) -> int
    Days since 1970-01-01. Years are counted from March so that the leap day comes last.
def civil_from_days(days: int) -> (int, int, int)
struct DateTime
    def to_epoch(self) -> int
        Whole seconds since 1970-01-01 00:00 UTC.
    def weekday(self) -> int
        0 = Monday ... 6 = Sunday
    def weekday_name(self) -> str
    def month_name(self) -> str
    def day_of_year(self) -> int
        1 = January 1st
    def add_days(self, n: int) -> DateTime
    def add_seconds(self, n: int) -> DateTime
    def date(self) -> str
    def time(self) -> str
    def iso(self) -> str
        2024-02-29T12:30:00Z
def from_epoch(seconds: float) -> DateTime
    Fractions of a second are dropped (toward the past).
def utc() -> DateTime
    Current date and time in UTC.
def datetime(year: int, month: int, day: int, hour: int = 0, minute: int = 0, second: int = 0) -> DateTime
    Checks the ranges, unlike the constructor.
def parse_iso(text: str) -> DateTime
    "2024-02-29", "2024-02-29T12:30:00", also with a space for the T, with a fraction (ignored), and with
    "Z" or an offset such as "+07:00". The result is in UTC.
def time_ns() -> int
def perf_counter_ns() -> int
def monotonic_ns() -> int
def process_time() -> float
    Seconds that the processor worked for this program.
def process_time_ns() -> int
struct struct_time
def gmtime(seconds: float? = none) -> struct_time
def localtime(seconds: float? = none) -> struct_time
def mktime(t: struct_time) -> float
    Seconds since 1970 for a local time.
def asctime(t: struct_time? = none) -> str
def ctime(seconds: float? = none) -> str
def strftime(format: str, t: struct_time? = none) -> str
def strptime(text: str, format: str = "%a %b %d %H:%M:%S %Y") -> struct_time
timezone
altzone
daylight
tzname
```

### `timeit`

Python's `timeit`. Measured is a function, not the text of a program.

```
const default_number = 1000000
const default_repeat = 5
def default_timer() -> float
def timeit(stmt, setup = none, timer = none, number: int = 1000000) -> float
def repeat(stmt, setup = none, timer = none, repeat: int = 5, number: int = 1000000) -> list[float]
class Timer
    def timeit(self, number: int = 1000000) -> float
    def repeat(self, repeat: int = 5, number: int = 1000000) -> list[float]
    def autorange(self, callback = none) -> (int, float)
        How often `stmt` runs in 0.2 seconds, and the time of that
```

### `tomllib`

Reads TOML 1.0. The result is a `Json`, as from `json.loads`, with the messages of Python for wrong files.
Json has no dates: they are texts in the form of `str(datetime)`, which `datetime.fromisoformat` reads.

```
class TOMLDecodeError(ValueError)
def loads(s: str) -> Json
def load(fp) -> Json
    `fp` is a file opened with "rb", as in Python; one with text works too.
```

### `traceback`

Python's `traceback`. Only the line of the last `raise` is known, not the calls that led to it.

```
def format_exception_only(exc, value = none) -> list[str]
def format_exception(exc, value = none, tb = none, limit: int? = none, chain: bool = true) -> list[str]
def print_exception(exc, value = none, tb = none, limit: int? = none, file = none, chain: bool = true)
def format_exc(limit: int? = none, chain: bool = true, *, _error: Error? = none) -> str
    The error that is being handled: the compiler adds it.
def print_exc(limit: int? = none, file = none, chain: bool = true, *, _error: Error? = none)
```

### `types`

`SimpleNamespace(x=1, y=2)` is an object with these attributes; the compiler makes a class for the names.

```
class MappingProxyType[K, V]
    A dict that this view cannot change, but that shows what others change.
    def get(self, key: K, default = none)
    def keys(self) -> list[K]
    def values(self) -> list[V]
    def items(self) -> list[(K, V)]
    def copy(self) -> dict[K, V]
class SimpleNamespace
    The compiler puts a class of its own in place of this one wherever the program makes an object.
```

### `typing`

Names for type annotations in Python programs. WeaR writes `list[int]`, `dict[str, int]`, `int?`
and `iter[int]`. A parameter that is `Iterable[...]` takes everything that can be iterated.

```
const TYPE_CHECKING = false
```

### `unittest`

Python's `unittest`. The compiler finds the test classes and their methods (crates/wear-sema/src/unittest.rs):
it makes the suites, turns `with self.assertRaises(E)` and `with self.subTest(...)` into `try`, and lets
`setUp` run when the object of a test is made.

```
class SkipTest(Exception)
class TestCase
    Longer differences are left out; none: never.
    def tearDown(self)
    def id(self) -> str
    def addCleanup(self, function)
    def addCleanup(self, function, a)
    def addCleanup(self, function, a, b)
    def addCleanup(self, function, a, b, c)
    def doCleanups(self)
    def skipTest(self, reason: str)
    def fail(self, msg: str? = none)
    def assertTrue(self, expr, msg: str? = none)
    def assertFalse(self, expr, msg: str? = none)
    def assertEqual(self, first, second, msg: str? = none)
    def assertNotEqual(self, first, second, msg: str? = none)
    def assertListEqual(self, list1, list2, msg: str? = none)
    def assertTupleEqual(self, tuple1, tuple2, msg: str? = none)
    def assertDictEqual(self, d1, d2, msg: str? = none)
    def assertSetEqual(self, set1, set2, msg: str? = none)
    def assertSequenceEqual(self, seq1, seq2, msg: str? = none)
    def assertMultiLineEqual(self, first: str, second: str, msg: str? = none)
    def assertIs(self, expr1, expr2, msg: str? = none)
    def assertIsNot(self, expr1, expr2, msg: str? = none)
    def assertIsNone(self, obj, msg: str? = none)
    def assertIsNotNone(self, obj, msg: str? = none)
    def assertIn(self, member, container, msg: str? = none)
    def assertNotIn(self, member, container, msg: str? = none)
    def assertLess(self, a, b, msg: str? = none)
    def assertLessEqual(self, a, b, msg: str? = none)
    def assertGreater(self, a, b, msg: str? = none)
    def assertGreaterEqual(self, a, b, msg: str? = none)
    def assertAlmostEqual(self, first, second, places: int? = none, msg: str? = none, delta = none)
    def assertNotAlmostEqual(self, first, second, places: int? = none, msg: str? = none, delta = none)
    def assertCountEqual(self, first, second, msg: str? = none)
        A text for each value, because not every value can be a key.
    def assertRegex(self, text: str, expected_regex, msg: str? = none)
    def assertNotRegex(self, text: str, unexpected_regex, msg: str? = none)
    def assertLogs(self, logger = none, level: logging._Level? = none) -> _Logs
        `cm.output` has the messages as text, `cm.records` the records.
    def assertNoLogs(self, logger = none, level: logging._Level? = none) -> _Logs
class TestSuite
    def addTest(self, test)
    def addTests(self, tests)
    def countTestCases(self) -> int
    def run(self, result: TestResult) -> TestResult
class TestLoader
    def loadTestsFromTestCase(self, testCaseClass: _Suite) -> TestSuite
defaultTestLoader
class TestResult
    def stop(self)
    def wasSuccessful(self) -> bool
class TextTestRunner
    def run(self, test: TestSuite) -> TestResult
class TestProgram
def main(module: str? = "__main__", defaultTest: str? = none, argv: list[str]? = none, testRunner: TextTestRunner? = none, testLoader: TestLoader? = none, exit: bool = true,
```

### `urllib`

A package with one module; for requests there is `http`.

### `urllib.parse`

Python's `urllib.parse`: parts of URLs, percent encoding and query strings.

```
def quote(string, safe: str = "/", encoding: str = "utf-8", errors: str = "strict") -> str
    `string` may also be bytes.
def quote_plus(string, safe: str = "", encoding: str = "utf-8", errors: str = "strict") -> str
    As in forms: a space becomes "+".
def quote_from_bytes(bs: bytes, safe: str = "/") -> str
def unquote_to_bytes(string) -> bytes
def unquote(string, encoding: str = "utf-8", errors: str = "replace") -> str
def unquote_plus(string: str, encoding: str = "utf-8", errors: str = "replace") -> str
def urlencode(query: _Value, doseq: bool = false, safe: str = "", encoding: str = "utf-8", errors: str = "strict", quote_via: fn(str, str) -> str = quote_plus) -> str
    `query` is a dict or a list of pairs; the values may have several types. With `doseq` a list gives
    one `name=value` for each element.
    def quoted(x: _Value) -> str
def parse_qsl(qs: str, keep_blank_values: bool = false, strict_parsing: bool = false, encoding: str = "utf-8", errors: str = "replace", max_num_fields: int? = none, separator: str = "&") -> list[(str, str)]
def parse_qs(qs: str, keep_blank_values: bool = false, strict_parsing: bool = false, encoding: str = "utf-8", errors: str = "replace", max_num_fields: int? = none, separator: str = "&") -> dict[str, list[str]]
    {name: [value, ...]}
struct SplitResult
    def username(self) -> str?
    def password(self) -> str?
    def hostname(self) -> str?
    def port(self) -> int?
    def geturl(self) -> str
struct ParseResult
    def username(self) -> str?
    def password(self) -> str?
    def hostname(self) -> str?
    def port(self) -> int?
    def geturl(self) -> str
struct DefragResult
    def geturl(self) -> str
def urlsplit(url: str, scheme: str = "", allow_fragments: bool = true) -> SplitResult
    scheme://netloc/path?query#fragment
    const control = "".join([chr(i) for i in range(33)])
def urlparse(url: str, scheme: str = "", allow_fragments: bool = true) -> ParseResult
    Like `urlsplit`, and divides the last part of the path at ";".
def urlunsplit(components: list[str]) -> str
def urlunparse(components: list[str]) -> str
def urljoin(base: str, url: str, allow_fragments: bool = true) -> str
    The address that `url` means in a page at `base`.
def urldefrag(url: str) -> DefragResult
```

### `uuid`

Python's `uuid`. An int has 64 bits, so `int=` and `.int` do not exist; use `.bytes` or `.hex`.

```
const RESERVED_NCS = "reserved for NCS compatibility"
const RFC_4122 = "specified in RFC 4122"
const RESERVED_MICROSOFT = "reserved for Microsoft compatibility"
const RESERVED_FUTURE = "reserved for future definition"
struct UUID
    32 lower case digits.
    def bytes(self) -> bytes
    def urn(self) -> str
    def variant(self) -> str
    def version(self) -> int?
const NAMESPACE_DNS = UUID("6ba7b810-9dad-11d1-80b4-00c04fd430c8")
const NAMESPACE_URL = UUID("6ba7b811-9dad-11d1-80b4-00c04fd430c8")
const NAMESPACE_OID = UUID("6ba7b812-9dad-11d1-80b4-00c04fd430c8")
const NAMESPACE_X500 = UUID("6ba7b814-9dad-11d1-80b4-00c04fd430c8")
def uuid4() -> UUID
    A random one, from the system's source.
def uuid3(namespace: UUID, name: str) -> UUID
    The same name in the same namespace always gives the same UUID.
def uuid5(namespace: UUID, name: str) -> UUID
```

### `warnings`

Python's `warnings`: messages on stderr, each text and category once. Where the call stands is not known.

```
class WarningMessage
def warn(message, category = none, stacklevel: int = 1, source = none, *, skip_file_prefixes = none)
def formatwarning(message, category, filename: str, lineno: int, line: str? = none) -> str
def simplefilter(action: str, category = none, lineno: int = 0, append: bool = false)
def filterwarnings(action: str, message: str = "", category = none, module: str = "", lineno: int = 0, append: bool = false)
    `message` is the start of the text, as a regular expression.
def resetwarnings()
class catch_warnings
    `with catch_warnings(record=True) as caught:`; the filters are the old ones afterwards.
```

### `web`

web — the browser from WeaR: page elements, events, timers, storage, network.
Works on the js, wasm and web targets. Elements need a page: open the program with `wear serve` or build it with
`--target web`. Timers, storage and the network also work in Node.
```
import web

var count = 0
button = web.create("button", "Clicked 0 times")
web.body().add(button)

def click():
    global count
    count += 1
    button.set_text(f"Clicked {count} times")

button.on("click", click)
```


```
class Element
    One element of the page.
    def text(self) -> str
        Text content, safely escaped.
    def set_text(self, value: str)
    def html(self) -> str
        Raw HTML. Never pass text that comes from users.
    def set_html(self, value: str)
    def value(self) -> str
        Content of an input, textarea or select.
    def set_value(self, value: str)
    def checked(self) -> bool
    def set_checked(self, on: bool)
    def set_disabled(self, on: bool)
    def attr(self, name: str) -> str
    def set_attr(self, name: str, value: str) -> Element
        The following methods return the element, so that calls can be chained.
    def style(self, name: str, value: str) -> Element
    def add_class(self, name: str) -> Element
    def remove_class(self, name: str) -> Element
    def add(self, child: Element) -> Element
    def on(self, event: str, handler: fn()) -> Element
    def remove(self)
def query(selector: str) -> Element?
    First element that matches a CSS selector, or none.
def query_all(selector: str) -> list[Element]
def body() -> Element
def create(tag: str, text: str = "") -> Element
    New element that is not on the page yet: `web.body().add(web.create("p", "Hello"))`.
def on_key(handler: fn(str))
def set_title(text: str)
def url() -> str
def log(text: str)
def after(milliseconds: float, handler: fn()) -> int
    Timers. The result can be passed to `cancel`.
def every(milliseconds: float, handler: fn()) -> int
def cancel(timer: int)
def load(key: str) -> str?
    Values kept by the browser between visits. Where it keeps none (a private window, a frame with `sandbox`, no room
    left), `load` gives none and `save` does nothing.
def save(key: str, value: str)
def forget(key: str)
def fetch(url: str, done: fn(int, str))
    Network. `done` receives the HTTP status (0 = no connection) and the body.
def post(url: str, body: str, done: fn(int, str))
```

### `zlib`

The checksums of Python's `zlib`. There is no compression.

```
def crc32(data: bytes, value: int = 0) -> int
    `value` is the result for the data before these.
def adler32(data: bytes, value: int = 1) -> int
```
