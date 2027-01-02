// WeaR runtime for JavaScript.
//
// The compiler (crates/wear-backend-js) copies only the parts a program uses. A part is a run of
// lines without a blank line; it provides the `$names` declared in column 0 and needs every other
// `$name` it mentions. Comment lines are dropped on the way. Rules for editing:
//   * no blank line inside a declaration, one blank line between parts;
//   * parts that run code when the module loads come after the parts they need;
//   * `$files` (paths for panics) is written by the compiler.
//
// Representation: int and float are Numbers, str is a string, list an Array, tuple an Array that is
// never changed, `none` is null, plain enums are their tag. `at` is a source position:
// file index * 2^20 + line, 0 = unknown.

// ------------------------------------------------------------------ panics

// Where the program last called a library function that can fail, and the error that was raised last.
const $site = { at: 0, error: null, raised: 0 };

function $where(at) {
  if (at === 0) return "";
  const file = $files[Math.floor(at / 1048576)] ?? "?";
  return file.startsWith("<std>") && $site.at !== 0 && $site.at !== at ? $where($site.at) : `${file}:${at % 1048576}`;
}

function $raising(error, at) {
  if (at < 0 && $site.error === error) return;
  $site.error = error;
  $site.raised = Math.abs(at) % 2 ** 32 || $site.at;
}

function $raisedAt(error) {
  return $site.error === error ? $where($site.raised) : "";
}

function $siteAt(error) {
  return $site.error === error ? $site.raised : 0;
}

// A bug in the WeaR program. No generated `catch` accepts it.
class $Panic extends Error {
  constructor(text, at) {
    const where = $where(at);
    super(where ? `${text}\n  at ${where}` : text);
    this.text = text;
    this.where = where;
  }
}
$Panic.prototype.name = "WearPanic";

function $panic(text, at) {
  throw new $Panic(text, at);
}

function $overflow(at) {
  return new $Panic("integer overflow: use the wasm or native target for 64-bit integers", at);
}

function $none(at) {
  throw new $Panic("value is none", at);
}

/** What a function value stands for: every `button.onClick` of one button is the same method. */
function $origin(f, name, object) {
  f.$name = name;
  f.$object = object;
  return f;
}

// `f` only converts what `inner` takes and gives: for the program it is the same function.
function $wraps(f, inner) {
  f.$inner = inner.$inner ?? inner;
  return f;
}

function $called(f, name) {
  f.$called = name;
  return f;
}

function $fnName(f) {
  return (f.$inner ?? f).$called ?? "<function>";
}

function $fnIsClass(f) {
  return String((f.$inner ?? f).$name).startsWith("class ");
}

/** The name of the function `f`, or `f` if it is a name. */
function $nameOf(f) {
  return typeof f === "string" ? f : $fnName(f);
}

function $sameFn(a, b) {
  a = a.$inner ?? a;
  b = b.$inner ?? b;
  return a === b || a.$name !== undefined && a.$name === b.$name && a.$object === b.$object;
}

function $unset(name, at) {
  throw new $Panic(`global '${name}' used before it was initialised`, at);
}

// Puts the contents of struct `v` into `old`, if there is one already.
function $put(old, v) {
  if (!old) return v;
  old.$set(v);
  return old;
}

// Position and list length of a write that is out of range.
let $index = 0;
let $length = -1;

// Turns anything thrown that is not a WeaR error into a $Panic. Inside loops, generated code throws
// the bare source position for an integer overflow and for writes to a wrong list position (which
// is then in `$index`): calls and `new` on such paths cost V8 its loop optimizations.
function $fatal(e) {
  if (e instanceof $Panic) return e;
  if (typeof e === "number") {
    if ($length < 0) return $overflow(e);
    const text = `index out of range: index ${$index}, length ${$length}`;
    $length = -1;
    return new $Panic(text, e);
  }
  const text = String(e?.message ?? e);
  if (/call stack|too much recursion/i.test(text)) return new $Panic("stack overflow (infinite recursion?)", 0);
  if (/Invalid (string|array|typed array) length|out of memory|allocation/i.test(text)) return new $Panic("out of memory", 0);
  const p = new $Panic(`JavaScript error: ${e}`, 0);
  if (e?.stack) p.stack = e.stack;
  return p;
}

// ---------------------------------------------------------------- integers

// Checks the result of an `int` operation. Kept tiny so that V8 always inlines it.
function $int(n, at) {
  if (n <= 9007199254740991 && n >= -9007199254740991) return n;
  throw $overflow(at);
}

// Same for u64, which has no negative values.
function $uint(n, at) {
  if (n <= 9007199254740991 && n >= 0) return n;
  throw $overflow(at);
}

function $div(a, b, at) {
  if (b === 0) throw new $Panic("integer division by zero", at);
  return Math.floor(a / b) + 0;
}

function $mod(a, b, at) {
  if (b === 0) throw new $Panic("integer division by zero", at);
  const r = a % b;
  return r === 0 ? 0 : r < 0 === b < 0 ? r : r + b;
}

// (a * b + c) mod m where the product may need more than 53 bits, as in random number generators.
function $mulMod(a, b, c, m, at) {
  const p = a * b;
  const n = p + c;
  if (p <= 9007199254740991 && p >= -9007199254740991 && n <= 9007199254740991 && n >= -9007199254740991) {
    return $mod(n, m, at);
  }
  if (n < 9e18 && a >= 0 && b >= 0 && c >= 0 && c <= 4503599627370496 && a < 1099511627776 && b <= 4294967296 && m > 0 && m <= 4294967296) {
    const high = Math.floor(a / 1048576);
    return ((((high * b) % m) * 1048576 + (a - high * 1048576) * b) % m + c) % m;
  }
  const exact = BigInt(a) * BigInt(b) + BigInt(c);
  if (exact !== BigInt.asIntN(64, exact)) throw $overflow(at);
  if (m === 0) throw new $Panic("integer division by zero", at);
  const r = Number(exact % BigInt(m));
  return r === 0 ? 0 : r < 0 === m < 0 ? r : r + m;
}

// The two 32-bit halves are combined separately; only the low one can be negative as an int32.
function $and(a, b) {
  if ((a | 0) === a && (b | 0) === b) return a & b;
  return (Math.floor(a / 4294967296) & Math.floor(b / 4294967296)) * 4294967296 + ((a & b) >>> 0);
}

function $or(a, b) {
  if ((a | 0) === a && (b | 0) === b) return a | b;
  return (Math.floor(a / 4294967296) | Math.floor(b / 4294967296)) * 4294967296 + ((a | b) >>> 0);
}

function $xor(a, b) {
  if ((a | 0) === a && (b | 0) === b) return a ^ b;
  return (Math.floor(a / 4294967296) ^ Math.floor(b / 4294967296)) * 4294967296 + ((a ^ b) >>> 0);
}

function $shl(a, n, at) {
  if (n >= 0 && n < 53) {
    const r = a * 2 ** n;
    if (r <= 9007199254740991 && r >= -9007199254740991) return r;
  }
  return $shlSlow(a, n, 64, at);
}

function $shlu(a, n, at) {
  if (n >= 0 && n < 53) {
    const r = a * 2 ** n;
    if (r <= 9007199254740991) return r;
  }
  return $shlSlow(a, n, -64, at);
}

// Bits shifted out of the 64-bit word are lost, so the result may fit although a * 2^n does not.
function $shlSlow(a, n, bits, at) {
  if (n < 0) throw new $Panic("negative shift count", at);
  if (n >= 64) return 0;
  const wide = BigInt(a) << BigInt(n);
  return $int(Number(bits < 0 ? BigInt.asUintN(64, wide) : BigInt.asIntN(64, wide)), at);
}

function $shr(a, n, at) {
  if (n < 0) throw new $Panic("negative shift count", at);
  if ((a | 0) === a) return a >> (n > 31 ? 31 : n);
  return n > 63 ? (a < 0 ? -1 : 0) : Math.floor(a / 2 ** n);
}

// Shifts of the types with at most 32 bits.
function $shl32(a, n, at) {
  if (n < 0) throw new $Panic("negative shift count", at);
  return n > 31 ? 0 : a << n;
}

function $shr32(a, n, at) {
  if (n < 0) throw new $Panic("negative shift count", at);
  return a >> (n > 31 ? 31 : n);
}

function $shru32(a, n, at) {
  if (n < 0) throw new $Panic("negative shift count", at);
  return n > 31 ? 0 : a >>> n;
}

// Float to integer: toward zero, limited to the range of the target, NaN is 0.
function $trunc(x, lo, hi) {
  return x >= hi ? hi : x <= lo ? lo : Math.trunc(x) + 0 || 0;
}

// ------------------------------------------------------------------ floats

function $fmod(a, b) {
  const r = a % b;
  if (r === 0) return b < 0 || Object.is(b, -0) ? -0 : 0;
  return r < 0 === b < 0 || r !== r ? r : r + b;
}

// Floor of the exact quotient: 1.0 div 0.1 is 9 although 1 / 0.1 is 10.
function $fdiv(a, b) {
  const q = a / b;
  const f = Math.floor(q);
  if (q !== f || b === 0 || a - a !== 0) return f;
  const m = a % b;
  let d = (a - m) / b;
  if (m !== 0 && b < 0 !== m < 0) d -= 1;
  let r = Math.floor(d);
  if (d - r > 0.5) r += 1;
  return r === 0 ? q * 0 : r;
}

function $pow(a, b) {
  if (a === 1 || (a === -1 && (b === Infinity || b === -Infinity))) return 1;
  return Math.pow(a, b);
}

function $roundEven(x) {
  const f = Math.floor(x), d = x - f;
  const r = d < 0.5 ? f : d > 0.5 ? f + 1 : f % 2 === 0 ? f : f + 1;
  return r === 0 && (x < 0 || Object.is(x, -0)) ? -0 : x - x === 0 ? r : x;
}

// Like repr() in Python. JavaScript finds the same shortest digits and only switches to the
// exponent form at other magnitudes.
function $float(x) {
  const m = Math.abs(x);
  if (m < 1e16 && (m >= 1e-4 || m === 0)) {
    if (x === Math.floor(x)) return x === 0 && 1 / x < 0 ? "-0.0" : x + ".0";
    return "" + x;
  }
  return $floatExp(x.toExponential());
}

function $floatExp(s) {
  if (s === "Infinity") return "inf";
  if (s === "-Infinity") return "-inf";
  if (s === "NaN") return "nan";
  return s.replace(/([+-])(\d)$/, "$10$2");
}

// Shortest digits that give the same f32.
function $float32(x) {
  const m = Math.abs(x);
  if (m === 0 || m - m !== 0) return $float(x);
  // Above a power of two the neighbours are twice as far away as below, so that the shortest
  // digits need not be the nearest ones.
  const edge = Number.isInteger(Math.log2(m));
  for (let digits = 1; digits <= 9; digits++) {
    let y = Number(m.toPrecision(digits));
    if (Math.fround(y) !== m && edge) {
      const [head, exp] = m.toExponential(digits - 1).split("e");
      const unit = `1e${Number(exp) - digits + 1}`;
      const up = Number((Number(head) * 10 ** (digits - 1) + 1).toFixed(0) + unit.slice(1));
      if (Math.fround(up) === m) y = up;
    }
    if (Math.fround(y) === m) return $float(x < 0 ? -y : y);
  }
  return $float(x);
}

// Like '%.Nf': the exact value, ties to even. toFixed rounds ties away from zero.
function $fixed(x, digits) {
  if (x - x !== 0) return x !== x ? "nan" : x < 0 ? "-inf" : "inf";
  if (digits < 0) digits = 0;
  const m = Math.abs(x), sign = x < 0 || Object.is(x, -0) ? "-" : "";
  if (m >= 1e21) return sign + BigInt(m) + (digits > 0 ? "." + "0".repeat(digits) : "");
  if (digits > 100) return sign + $fixedLong(m, digits);
  const s = m.toFixed(digits);
  // A tie needs exactly digits + 1 fractional bits.
  if (Math.abs(m * 2 ** (digits + 1)) % 2 !== 1) return sign + s;
  const last = s.charCodeAt(s.length - 1) - 48;
  return sign + (last % 2 === 0 ? s : s.slice(0, -1) + (last - 1));
}

function $fixedLong(m, digits) {
  let shift = 0;
  while (!Number.isInteger(m)) m *= 2, shift++;
  const scale = 1n << BigInt(shift), top = BigInt(m) * 10n ** BigInt(digits);
  let q = top / scale;
  const twice = (top % scale) * 2n;
  if (twice > scale || (twice === scale && q % 2n === 1n)) q++;
  const s = q.toString().padStart(digits + 1, "0");
  return s.slice(0, -digits) + "." + s.slice(-digits);
}

// ----------------------------------------------------------------- strings

// True once a string with a surrogate pair may exist. Until then code units are code points and
// every position can be used directly.
let $astral = false;

const $pairs = /[\ud800-\udbff][\udc00-\udfff]/;

// Every string that enters the program from outside passes through here.
function $text(value) {
  const s = String(value);
  if (!$astral && $pairs.test(s)) $astral = true;
  return s;
}

// Unit offset of every code point and of the end, or null when all code points are one unit.
// The answers for recently used strings are kept, so that a loop over `s[i]` scans `s` once.
function $offsets(s) {
  if (s.length < 2) return null;
  if (s === $lastText) return $lastOffsets;
  let table = s.length < 64 ? undefined : $tables.get(s);
  if (table !== undefined) {
    // The key becomes this very object: comparing it with an equal text would read both every time.
    $tables.delete(s), $tables.set(s, table);
  } else {
    table = null;
    if ($pairs.test(s)) {
      table = [];
      for (let i = 0; i < s.length; i += $width(s, i)) table.push(i);
      table.push(s.length);
    }
    if (s.length >= 64) {
      if (($tableUnits += s.length) > 4000000 || $tables.size > 100) $tables.clear(), ($tableUnits = 0);
      $tables.set(s, table);
    }
  }
  $lastText = s;
  return ($lastOffsets = table);
}
const $tables = new Map();
let $tableUnits = 0, $lastText = "  ", $lastOffsets = null;

// Units of the code point at unit offset i.
function $width(s, i) {
  if ((s.charCodeAt(i) & 0xfc00) !== 0xd800) return 1;
  return (s.charCodeAt(i + 1) & 0xfc00) === 0xdc00 ? 2 : 1;
}

function $len(s) {
  if (!$astral) return s.length;
  const t = $offsets(s);
  return t === null ? s.length : t.length - 1;
}

function $char(s, i, at) {
  if (!$astral && i >= 0 && i < s.length) return s[i];
  return $charSlow(s, i, at);
}

function $charSlow(s, i, at) {
  const t = $astral ? $offsets(s) : null, n = t === null ? s.length : t.length - 1;
  const j = i < 0 ? i + n : i;
  if (!(j >= 0 && j < n)) throw new $Panic(`index out of range: index ${i}, length ${n}`, at);
  return t === null ? s[j] : s.slice(t[j], t[j + 1]);
}

function $slice(s, lo, hi) {
  const t = $astral ? $offsets(s) : null;
  if (t === null) return s.slice(lo, hi);
  const n = t.length - 1;
  lo = lo < 0 ? Math.max(lo + n, 0) : Math.min(lo, n);
  hi = hi < 0 ? hi + n : Math.min(hi, n);
  return lo < hi ? s.slice(t[lo], t[hi]) : "";
}

// Position of a unit offset (-1 stays -1) as a number of code points.
function $position(t, unit) {
  if (t === null || unit < 0) return unit;
  let lo = 0, hi = t.length - 1;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (t[mid] < unit) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

function $find(s, part, start) {
  const t = $astral ? $offsets(s) : null, n = t === null ? s.length : t.length - 1;
  if (start < 0) start = Math.max(start + n, 0);
  if (start > n) return -1;
  return $position(t, s.indexOf(part, t === null ? start : t[start]));
}

function $rfind(s, part) {
  return $position($astral ? $offsets(s) : null, s.lastIndexOf(part));
}

// Order by code points. UTF-16 order differs only between surrogates and U+E000..U+FFFF.
function $compare(a, b) {
  if (a === b) return 0;
  if (!$astral) return a < b ? -1 : 1;
  const n = Math.min(a.length, b.length);
  for (let i = 0; i < n; i++) {
    let x = a.charCodeAt(i), y = b.charCodeAt(i);
    if (x !== y) {
      if (x >= 0xd800 && y >= 0xd800) {
        if (x < 0xe000) x += 0x10000;
        if (y < 0xe000) y += 0x10000;
      }
      return x < y ? -1 : 1;
    }
  }
  return a.length < b.length ? -1 : 1;
}

function $nextOffset(s, i) {
  return $astral ? i + $width(s, i) : i + 1;
}

function $charAtOffset(s, i) {
  return $astral && $width(s, i) === 2 ? s.slice(i, i + 2) : s[i];
}

function $ord(s, at) {
  if (s.length === 1) return s.charCodeAt(0);
  if (s.length === 2 && $width(s, 0) === 2) return s.codePointAt(0);
  throw new $Panic("ord() expects one character", at);
}

function $chr(n, at) {
  if (n >= 0 && n < 0xd800) return String.fromCharCode(n);
  if (!(n > 0xdfff && n <= 0x10ffff)) throw new $Panic(`invalid code point: ${n}`, at);
  if (n > 0xffff) $astral = true;
  return String.fromCodePoint(n);
}

function $replace(s, from, to) {
  return from === "" ? s : s.split(from).join(to);
}

function $split(s, sep, at) {
  if (sep === "") throw new $Panic("empty separator", at);
  return s.split(sep);
}

function $words(s) {
  return s.match(/[^\t-\r\x1c-\x20\x85\xa0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+/g) ?? [];
}

function $upper(s) {
  return /[^\0-\x7f]/.test(s) ? s.replace(/[a-z]+/g, (w) => w.toUpperCase()) : s.toUpperCase();
}

function $lower(s) {
  return /[^\0-\x7f]/.test(s) ? s.replace(/[A-Z]+/g, (w) => w.toLowerCase()) : s.toLowerCase();
}

function $strip(s, chars, mode) {
  let lo = 0, hi = s.length;
  if (!$pairs.test(chars)) {
    if (mode & 1) while (lo < hi && chars.includes(s[lo])) lo++;
    if (mode & 2) while (lo < hi && chars.includes(s[hi - 1])) hi--;
    return s.slice(lo, hi);
  }
  const set = new Set(chars), all = [...s];
  hi = all.length;
  if (mode & 1) while (lo < hi && set.has(all[lo])) lo++;
  if (mode & 2) while (lo < hi && set.has(all[hi - 1])) hi--;
  return all.slice(lo, hi).join("");
}

// For when the separator has to be evaluated before the list.
function $join(sep, list) {
  return list.join(sep);
}

function $repeat(s, n) {
  return n > 0 && s !== "" ? s.repeat(n) : "";
}

function $parseInt(s, at) {
  const m = /^[ \t\n\r\v\f]*([+-]?\d+(?:_\d+)*)[ \t\n\r\v\f]*$/.exec(s);
  if (m === null) return null;
  const digits = m[1].replaceAll("_", ""), n = Number(digits);
  if (Number.isSafeInteger(n)) return n + 0;
  // Exact on the other targets: refuse instead of rounding. Beyond 64 bits it is no int anywhere.
  const wide = BigInt(digits.replace("+", ""));
  if (BigInt.asIntN(64, wide) !== wide) return null;
  throw $overflow(at);
}

function $parseFloat(s) {
  const m = /^[ \t\n\r\v\f]*([+-]?)(?:(\d+(?:_\d+)*\.?(?:\d+(?:_\d+)*)?(?:e[+-]?\d+)?|\.\d+(?:_\d+)*(?:e[+-]?\d+)?)|(inf|infinity)|nan)[ \t\n\r\v\f]*$/i.exec(s);
  if (m === null) return null;
  const x = m[2] ? Number(m[2].replaceAll("_", "")) : m[3] ? Infinity : NaN;
  return m[1] === "-" ? -x : x;
}

// ------------------------------------------------------------------- lists

// Index of an element: negative ones count from the end.
function $ix(i, n, at) {
  return i >= 0 && i < n ? i : $ixSlow(i, n, at);
}

function $ixSlow(i, n, at) {
  if (i < 0 && i + n >= 0) return i + n;
  throw new $Panic(`index out of range: index ${i}, length ${n}`, at);
}

// Handles `xs[i]` that gave nothing.
function $at(xs, i, at) {
  return xs[$ixSlow(i, xs.length, at)];
}

function $pop(xs, at) {
  if (xs.length === 0) throw new $Panic("pop from empty list", at);
  return xs.pop();
}

function $removeAt(xs, i, at) {
  i = $ix(i, xs.length, at);
  return i === 0 ? xs.shift() : i === xs.length - 1 ? xs.pop() : xs.splice(i, 1)[0];
}

function $extend(xs, ys) {
  for (let i = 0, n = ys.length; i < n; i++) xs.push(ys[i]);
}

// Doubling with `concat` copies fast. Unlike `new Array(n).fill(x)` it gives an array that V8 does
// not treat as one with holes.
function $listRepeat(xs, n) {
  if (n <= 0) return [];
  let out = xs.slice();
  for (const size = xs.length * n; out.length < size; ) {
    out = out.concat(out.length * 2 <= size ? out : out.slice(0, size - out.length));
  }
  return out;
}

// A list of `n` bools that never changes its length.
function $bytes(x, n) {
  const out = new Uint8Array(Math.max(n, 0));
  return x ? out.fill(1) : out;
}

function $swap(xs, i, j) {
  const x = xs[i];
  xs[i] = xs[j];
  xs[j] = x;
}

// ---------------------------------------------------------- dicts and sets

// Keys (and values) in insertion order plus an index from key to position. Removed entries leave a
// hole, so that positions stay valid during a loop; holes disappear when new entries need room.
// The index is a Map, or a $Index for keys that are compared by value.
class $Set {
  constructor(ops) {
    this.ops = ops;
    this.index = ops === null ? new Map() : new $Index(ops);
    this.keys = [];
    this.size = 0;
    this.head = 0;
  }
  has(k) {
    return this.index.get(k) !== undefined;
  }
  add(k) {
    if (this.index.get(k) !== undefined) return;
    if (this.keys.length > 2 * this.size + 16) this.compact();
    this.index.set(k, this.keys.length);
    this.keys.push(k);
    this.size++;
  }
  remove(k) {
    const i = this.index.get(k);
    if (i === undefined) return false;
    this.index.delete(k);
    this.size--;
    this.drop(i);
    // No holes at the end, so that `popitem` finds the last entry at once.
    if (i === this.keys.length - 1) do this.pop(); while (this.keys.length > 0 && this.keys[this.keys.length - 1] === undefined);
    if (this.size === 0) this.head = 0;
    else if (i === this.head) while (this.keys[this.head] === undefined) this.head++;
    return true;
  }
  drop(i) {
    this.keys[i] = undefined;
  }
  pop() {
    this.keys.pop();
  }
  // Position of the first entry at or after i, or -1.
  next(i) {
    const keys = this.keys;
    for (i = Math.max(i, this.head); i < keys.length; i++) if (keys[i] !== undefined) return i;
    return -1;
  }
  compact() {
    const keys = this.keys;
    this.clear();
    for (let i = 0; i < keys.length; i++) if (keys[i] !== undefined) this.add(keys[i]);
  }
  clear() {
    this.index.clear();
    this.keys = [];
    this.size = 0;
    this.head = 0;
  }
  copy() {
    const out = new $Set(this.ops);
    for (let i = this.head; i < this.keys.length; i++) if (this.keys[i] !== undefined) out.add(this.keys[i]);
    return out;
  }
}

class $Dict extends $Set {
  constructor(ops) {
    super(ops);
    this.vals = [];
  }
  get(k) {
    const i = this.index.get(k);
    return i === undefined ? null : this.vals[i];
  }
  // Position of a key that must exist.
  slot(k, at, show) {
    const i = this.index.get(k);
    if (i === undefined) $noKey(k, at, show);
    return i;
  }
  at(k, at, show) {
    const i = this.index.get(k);
    if (i === undefined) $noKey(k, at, show);
    return this.vals[i];
  }
  set(k, v) {
    const i = this.index.get(k);
    if (i !== undefined) {
      this.vals[i] = v;
      return;
    }
    if (this.keys.length > 2 * this.size + 16) this.compact();
    this.index.set(k, this.keys.length);
    this.keys.push(k);
    this.vals.push(v);
    this.size++;
  }
  pop() {
    this.keys.pop();
    this.vals.pop();
  }
  drop(i) {
    this.keys[i] = undefined;
    this.vals[i] = undefined;
  }
  compact() {
    const keys = this.keys, vals = this.vals;
    this.clear();
    for (let i = 0; i < keys.length; i++) if (keys[i] !== undefined) this.set(keys[i], vals[i]);
  }
  clear() {
    super.clear();
    this.vals = [];
  }
  copy(copyValue) {
    const out = new $Dict(this.ops);
    for (let i = this.head; i < this.keys.length; i++) {
      if (this.keys[i] !== undefined) out.set(this.keys[i], copyValue ? copyValue(this.vals[i]) : this.vals[i]);
    }
    return out;
  }
}

// `show` formats the key; null for keys without a text form.
function $noKey(k, at, show = String) {
  throw new $Panic(show === null ? "key not found" : `key not found: ${show(k)}`, at);
}

// Open addressing hash table from key to position, for keys with their own `hash` and `eq`.
// Slots hold position + 1; 0 is free, -1 was removed.
class $Index {
  constructor(ops) {
    this.ops = ops;
    this.clear();
  }
  clear() {
    this.slots = new Int32Array(8);
    this.hashes = new Int32Array(8);
    this.keys = [];
    this.used = 0;
  }
  // Slot of a key, or -1.
  find(k, h) {
    const slots = this.slots, mask = slots.length - 1;
    for (let j = h & mask; slots[j] !== 0; j = (j + 1) & mask) {
      const i = slots[j];
      if (i <= 0 || this.hashes[j] !== h) continue;
      const same = this.ops.eq(this.keys[i - 1], k);
      // `__eq__` can have changed the table.
      if (this.slots !== slots || slots[j] !== i) return this.find(k, h);
      if (same) return j;
    }
    return -1;
  }
  get(k) {
    const j = this.find(k, $spread(this.ops.hash(k)));
    return j < 0 ? undefined : this.slots[j] - 1;
  }
  // Only for keys that are not present.
  set(k, i) {
    if (this.used * 3 >= this.slots.length * 2) this.grow();
    this.place($spread(this.ops.hash(k)), i + 1);
    this.keys[i] = k;
    this.used++;
  }
  place(h, value) {
    const slots = this.slots, mask = slots.length - 1;
    let j = h & mask;
    while (slots[j] !== 0) j = (j + 1) & mask;
    slots[j] = value;
    this.hashes[j] = h;
  }
  grow() {
    const slots = this.slots, hashes = this.hashes;
    let live = 0;
    for (let j = 0; j < slots.length; j++) if (slots[j] > 0) live++;
    let size = 8;
    while (size < live * 3) size *= 2;
    this.slots = new Int32Array(size);
    this.hashes = new Int32Array(size);
    this.used = live;
    for (let j = 0; j < slots.length; j++) if (slots[j] > 0) this.place(hashes[j], slots[j]);
  }
  delete(k) {
    const j = this.find(k, $spread(this.ops.hash(k)));
    this.keys[this.slots[j] - 1] = undefined;
    this.slots[j] = -1;
  }
}

// Any hash (also one written by the user, such as `return self.id`) to well mixed 32 bits.
function $spread(h) {
  h = Math.imul((h | 0) ^ Math.floor(h / 4294967296), 0x9e3779b1);
  return h ^ (h >>> 15);
}

function $set(items, ops = null) {
  const s = new $Set(ops);
  for (let i = 0; i < items.length; i++) s.add(items[i]);
  return s;
}

// items = [key, value, key, value, ...]
function $dict(items, ops = null) {
  const d = new $Dict(ops);
  for (let i = 0; i < items.length; i += 2) d.set(items[i], items[i + 1]);
  return d;
}

// ----------------------------------------------------------------- hashing

function $hashInt(n) {
  let h = (n | 0) ^ Math.imul(Math.floor(n / 4294967296), 0x5bd1e995);
  h = Math.imul(h ^ (h >>> 16), 0x85ebca6b);
  h = Math.imul(h ^ (h >>> 13), 0xc2b2ae35);
  return (h ^ (h >>> 16)) >>> 0;
}

function $hashFloat(x) {
  $hashBits[0] = x + 0;
  return $hashCombine($hashWords[0], $hashWords[1]);
}
const $hashBits = new Float64Array(1);
const $hashWords = new Uint32Array($hashBits.buffer);

function $hashText(s) {
  let h = 0x811c9dc5;
  for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 0x01000193);
  return (h ^ (h >>> 15)) >>> 0;
}

// Objects are hashed by identity: they get a number when they are used as a key.
let $lastRef = 0;
function $hashRef(o) {
  return $hashInt((o.ref$ ??= ++$lastRef));
}

// The same number for functions that are the same for `$sameFn`.
function $hashFn(f) {
  f = f.$inner ?? f;
  if (f.$name === undefined) return $hashRef(f);
  return $hashCombine($hashText(f.$name), f.$object ? $hashRef(f.$object) : 0);
}

function $refId(o) {
  return (o.ref$ ??= ++$lastRef);
}

function $hashCombine(a, b) {
  const h = Math.imul((a | 0) ^ (a / 4294967296), 0x9e3779b1) + b;
  return $hashInt(h % 9007199254740992);
}

// ------------------------------------------------------------------ system

const $node = typeof process === "object" && typeof process?.versions?.node === "string";

const $fs = $node ? process.getBuiltinModule?.("fs") : undefined;

// Node.js before 20.16 cannot load a builtin module synchronously from an ES module.
const $fileSystem = $fs ?? ($node ? await import(/* @vite-ignore */ /* webpackIgnore: true */ "node:fs") : undefined);

const $terminal = $node && !!(process.getBuiltinModule?.("tty") ?? { isatty: () => process.stdout.isTTY }).isatty(1);

// `wear test` may end the program at any time and shows what it has printed until then. Deno would ask the user.
const $tested = $node && (globalThis.Deno?.permissions.querySync({ name: "env", variable: "WEAR_TEST" }).state ?? "granted") === "granted" &&
  process.env.WEAR_TEST !== undefined;

// Output is collected and written in large pieces, at the latest when the running code returns to
// the event loop.
function $print(text) {
  if (!$pending) {
    $pending = true;
    queueMicrotask($turn);
  }
  $buffer += text;
  if ($buffer.length > 32768 || $tested || (text.endsWith("\n") && ($terminal || $watched()))) {
    const all = $buffer;
    $buffer = "";
    $write(1, all);
  }
}
let $buffer = "", $pending = false, $shown = 0;

// A page shows the output of a long calculation while it runs, a few times per second.
function $watched() {
  if (typeof globalThis.__wear_write !== "function") return false;
  const now = performance.now();
  if (now - $shown < 100) return false;
  $shown = now;
  return true;
}

// Once per turn of the event loop, however often the program flushes itself.
function $turn() {
  $pending = false;
  $flush();
}

function $flush() {
  if ($buffer !== "") {
    const all = $buffer;
    $buffer = "";
    $write(1, all);
  }
}

// The last argument of a foreign function, which may show something itself: text printed before comes first.
function $flushed(value) {
  if ($buffer !== "") $flush();
  return value;
}

function $eprint(text) {
  $flush();
  $write(2, text);
}

// fd 1 or 2. Hosts can define globalThis.__wear_write(fd, text) to receive all output.
function $write(fd, text) {
  if (typeof globalThis.__wear_write === "function") globalThis.__wear_write(fd, text);
  else if ($fs) $writeSync(fd, new TextEncoder().encode(text));
  else if ($node) (fd === 2 ? process.stderr : process.stdout).write(text);
  else $console(fd, text);
}

function $writeSync(fd, data) {
  for (let done = 0; done < data.length; ) {
    try {
      done += $fs.writeSync(fd, data, done);
    } catch (e) {
      // The other end of a non-blocking pipe is slow.
      if (e.code === "EAGAIN") $pause(1);
      // Nobody reads the output any more: stop quietly like other command line programs.
      else if (e.code === "EPIPE") process.exit(141);
      else throw e;
    }
  }
}

function $pause(milliseconds) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, milliseconds);
}

// Browser consoles only know whole lines.
function $console(fd, text) {
  const lines = ($partial[fd] + text).split("\n");
  $partial[fd] = lines.pop();
  if (lines.length > 0) (fd === 2 ? console.error : console.log)(lines.join("\n"));
}
const $partial = ["", "", ""];

function $endLines() {
  if ($partial[1] !== "") $console(1, "\n");
  if ($partial[2] !== "") $console(2, "\n");
}

// Next line of the standard input, with its line break if `keep` and there is one. Hosts can define
// globalThis.__wear_read() (string or null); browsers ask with a dialog.
function $readLine(keep) {
  $flush();
  const whole = keep ? "\n" : "";
  if (typeof globalThis.__wear_read === "function") {
    const line = globalThis.__wear_read();
    return line == null ? null : $text(line) + whole;
  }
  if (!$fileSystem) {
    if (typeof prompt !== "function") return null;
    const question = $partial[1], line = prompt(question);
    if (line != null || question !== "") $write(1, `${line ?? ""}\n`);
    return line == null ? null : $text(line) + whole;
  }
  const input = $input;
  let from = input.lo;
  for (;;) {
    const end = input.data.subarray(0, input.hi).indexOf(10, from);
    if (end >= 0 || input.eof) {
      if (end < 0 && input.lo === input.hi) return null;
      let stop = end < 0 ? input.hi : end;
      const start = input.lo;
      input.lo = end < 0 ? input.hi : end + 1;
      if (stop > start && end >= 0 && input.data[stop - 1] === 13) stop--;
      return $text(input.utf8.decode(input.data.subarray(start, stop))) + (end < 0 ? "" : whole);
    }
    from = input.hi - input.lo;
    $fill(input);
  }
}
const $input = {
  data: new Uint8Array(65536), lo: 0, hi: 0, eof: false,
  utf8: new TextDecoder("utf-8", { ignoreBOM: true }),
};

// Moves the unread bytes to the front and reads more after them.
function $fill(input) {
  const rest = input.data.subarray(input.lo, input.hi);
  if (rest.length * 2 > input.data.length) input.data = new Uint8Array(input.data.length * 2);
  input.data.set(rest);
  input.hi = rest.length;
  input.lo = 0;
  for (;;) {
    try {
      const n = $fileSystem.readSync(0, input.data, input.hi, input.data.length - input.hi, null);
      if (n === 0) input.eof = true;
      input.hi += n;
      return;
    } catch (e) {
      if (e.code === "EAGAIN") $pause(10);
      else {
        // Windows reports the end of the input as an error; a closed input is empty as well.
        input.eof = true;
        return;
      }
    }
  }
}

// Notes why a file operation failed, with the numbers of Linux. Browsers have no files.
function $fileFailed(e, result) {
  $failure = e.code === undefined && !$fileSystem ? 95 : $belowFile(e) ? 20 : $errnos[e.code] ?? 22;
  return result;
}
// Windows finds nothing at `a.txt/b`; other systems say that `a.txt` is not a folder.
function $belowFile(e) {
  if (e.code !== "ENOENT" || !e.path || globalThis.process?.platform !== "win32") return false;
  for (let at = e.path; (at = at.replace(/[\\/][^\\/]*$/, "")) !== "";) {
    const found = $fileSystem.statSync(at, { throwIfNoEntry: false });
    if (found || !/[\\/]/.test(at)) return found?.isFile() ?? false;
  }
  return false;
}
let $failure = 0;

function $fileError() {
  return $failure;
}

const $errnos = {
  EPERM: 1, ENOENT: 2, EIO: 5, EBADF: 9, EAGAIN: 11, ENOMEM: 12, EACCES: 13, EBUSY: 16, EEXIST: 17, EXDEV: 18, ENOTDIR: 20,
  EISDIR: 21, EINVAL: 22, EMFILE: 24, EFBIG: 27, ENOSPC: 28, EROFS: 30, EPIPE: 32, ENAMETOOLONG: 36, ENOTEMPTY: 39,
  ELOOP: 40, ENOTSUP: 95,
};

function $readFile(path) {
  try {
    return $text($fileSystem.readFileSync(path, "utf8"));
  } catch (e) {
    return $fileFailed(e, null);
  }
}

// how: 0 = new contents, 1 = append, 2 = the file must be new.
function $writeFile(path, text, how) {
  try {
    $fileSystem.writeFileSync(path, text, { flag: ["w", "a", "wx"][how] });
    return true;
  } catch (e) {
    return $fileFailed(e, false);
  }
}

function $readBytes(path) {
  try {
    return Array.from($fileSystem.readFileSync(path));
  } catch (e) {
    return $fileFailed(e, null);
  }
}

function $writeBytes(path, data, how) {
  return $writeFile(path, Uint8Array.from(data), how);
}

function $fileExists(path) {
  return $fileSystem?.existsSync(path) ?? false;
}

function $removeFile(path) {
  try {
    $fileSystem.unlinkSync(path);
    return true;
  } catch (e) {
    return $fileFailed(e, false);
  }
}

function $makeDir(path) {
  try {
    $fileSystem.mkdirSync(path, { recursive: true });
    return true;
  } catch (e) {
    return $fileFailed(e, false);
  }
}

function $listDir(path) {
  try {
    return $fileSystem.readdirSync(path).map($text).sort($compare);
  } catch (e) {
    return $fileFailed(e, null);
  }
}

function $args() {
  return $node ? process.argv.slice(2).map($text) : [];
}

function $env(name) {
  const value = $node ? process.env[name] : undefined;
  return value === undefined ? null : $text(value);
}

function $entropy() {
  const source = globalThis.crypto ?? ($node ? process.getBuiltinModule?.("crypto").webcrypto : undefined);
  return source ? source.getRandomValues(new Uint32Array(1))[0] : -1;
}

function $sleep(seconds) {
  $flush();
  if ($node && seconds > 0) $pause(seconds * 1000);
}

// Thrown to stop a program where there is no process to end.
class $Exit {
  constructor(code) {
    this.code = code;
  }
}

function $exit(code) {
  $flush();
  if ($node) process.exit(code);
  throw new $Exit(code);
}

// ------------------------------------------------------ start, end, callbacks

// Reports what ended the program. `uncaught` does it for errors of `Root`, the generated class Error, and ends with $exit.
function $crash(e, Root, uncaught) {
  $ended = true;
  if (uncaught && e instanceof Root) {
    try {
      uncaught(e);
    } catch (end) {
      e = end;
    }
  }
  let code = 101;
  $flush();
  if (e instanceof $Exit) code = e.code;
  else {
    const p = $fatal(e);
    $write(2, `panic: ${p.text}\n${p.where ? `  at ${p.where}\n` : ""}`);
  }
  if ($node) process.exit(code);
  $endLines();
  globalThis.__wear_exit?.(code);
}

// A page goes on after the end of the program: events, timers and frames find nothing to call any more.
let $ended = false;

// `ValueError: text`. The name comes from the prototype because an error may have a field `name`.
function $describe(e) {
  const name = Object.getPrototypeOf(e).name;
  return e.message === "" ? name : `${name}: ${e.message}`;
}

// `main` reports its uncaught errors itself.
function $run(main) {
  $depth++;
  try {
    main();
  } catch (e) {
    $crash(e);
    return;
  } finally {
    $depth--;
  }
  $flush();
  if (!$node) $endLines();
}
// Above 0 while WeaR code is running, so that errors in callbacks reach the WeaR code that waits.
let $depth = 0;

// Libraries report panics to the module that imports them.
function $runLibrary(main) {
  $depth++;
  try {
    main();
  } catch (e) {
    throw e instanceof $Exit ? e : $fatal(e);
  } finally {
    $depth--;
  }
}

// A WeaR function given to JavaScript. The same function always gives the same wrapper, which
// removeEventListener needs. `adapt` converts arguments and result; the others are for $crash.
function $callback(f, adapt, Root, uncaught) {
  let g = $callbacks.get(f);
  if (g === undefined) {
    const call = adapt(f);
    g = (...args) => {
      if ($depth > 0) return call(...args);
      if ($ended) return undefined;
      $depth++;
      try {
        return call(...args);
      } catch (e) {
        $crash(e, Root, uncaught);
      } finally {
        $depth--;
      }
    };
    $callbacks.set(f, g);
  }
  return g;
}
const $callbacks = new WeakMap();

// Runs an exported function that JavaScript called.
function $enter(call, Root) {
  $depth++;
  try {
    return call();
  } catch (e) {
    if (!(e instanceof Root)) throw e instanceof $Exit ? e : $fatal(e);
    // The stack was recorded before the message was known.
    e.stack = String(e.stack).replace(/^.*/, () => $describe(e));
    throw e;
  } finally {
    $depth--;
  }
}

// The same for programs that print, so that the output comes before what the caller prints next.
function $enterFlush(call, Root) {
  try {
    return $enter(call, Root);
  } finally {
    if ($depth === 0) $flush();
  }
}

// A foreign function whose expression may fail here, for example because it needs a browser: it is
// evaluated at the first call.
function $lazy(evaluate) {
  let f;
  return (...args) => (f ??= evaluate())(...args);
}

// Number from JavaScript to `int`.
function $toInt(value) {
  const n = Math.trunc(Number(value));
  return n - n === 0 ? $int(n + 0, 0) : 0;
}

function $toDict(value, key, val, ops) {
  const d = new $Dict(ops);
  for (const [k, v] of value instanceof Map ? value : Object.entries(value)) d.set(key(k), val(v));
  return d;
}

function $fromDict(d, key, val) {
  const out = new Map();
  for (let i = d.next(0); i >= 0; i = d.next(i + 1)) out.set(key(d.keys[i]), val(d.vals[i]));
  return out;
}

function $toSet(value, key, ops) {
  const s = new $Set(ops);
  for (const k of value) s.add(key(k));
  return s;
}

function $fromSet(s, key) {
  const out = new Set();
  for (let i = s.next(0); i >= 0; i = s.next(i + 1)) out.add(key(s.keys[i]));
  return out;
}
