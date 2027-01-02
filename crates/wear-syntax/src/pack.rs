//! Syntax trees as bytes.
//!
//! Almost every program uses only a small part of the standard library, so its modules are not parsed again for every
//! program: the build script of `wear-sema` writes their trees down with [`pack`], and the compiler has the bytes and
//! reads them back with [`Packed::read`]. The body of a function is read when something looks at it for the first time,
//! see [`Code`].
//!
//! A module begins with the names in it, the tree has only their numbers. Numbers take seven bits per byte, and the place
//! of something is the distance from the place before it.

use crate::ast::*;
use crate::map::HashMap;
use crate::name::{Name, Names};
use crate::scan::Facts;
use crate::source::{FileId, Span};
use std::borrow::Cow;
use std::rc::Rc;
use std::sync::OnceLock;

/// A module of the library as the build script has left it.
pub struct Packed {
    /// `os/path` for `os.path`
    pub name: &'static str,
    pub text: &'static str,
    bytes: &'static [u8],
    /// The names in it, and where the rest begins. They are looked up once per process.
    names: OnceLock<(Vec<Name>, usize)>,
}

/// The body of a function in a [`Packed`] module.
#[derive(Clone, Copy)]
pub(crate) struct Place {
    of: &'static Packed,
    at: usize,
    file: FileId,
}

/// Something that can be written down and read again.
pub trait Pack: Sized {
    fn pack(&self, w: &mut Writer);
    fn unpack(r: &mut Reader) -> Self;
}

/// Writes down something that comes from the file `file`.
pub fn pack<T: Pack>(what: &T, file: FileId) -> Vec<u8> {
    let mut w = Writer { numbers: HashMap::default(), names: vec![], out: vec![], last: 0, file };
    what.pack(&mut w);
    let rest = std::mem::take(&mut w.out);
    w.number(w.names.len() as u64);
    for n in std::mem::take(&mut w.names) {
        w.text(&n);
    }
    w.out.extend(rest);
    w.out
}

impl Packed {
    /// `bytes` are what [`pack`] has made.
    pub const fn new(name: &'static str, text: &'static str, bytes: &'static [u8]) -> Packed {
        Packed { name, text, bytes, names: OnceLock::new() }
    }

    /// The whole module, which is the file `file` now.
    pub fn read<T: Pack>(&'static self, file: FileId) -> T {
        T::unpack(&mut self.reader(self.names().1, file))
    }

    fn reader(&'static self, at: usize, file: FileId) -> Reader {
        Reader { of: self, names: &self.names().0, at, last: 0, file }
    }

    fn names(&'static self) -> &'static (Vec<Name>, usize) {
        self.names.get_or_init(|| {
            let mut r = Reader { of: self, names: &[], at: 0, last: 0, file: FileId(0) };
            let mut all = Names::lock();
            let names = (0..r.number()).map(|_| all.get(r.text())).collect();
            (names, r.at)
        })
    }
}

impl Place {
    pub(crate) fn read(self) -> Block {
        Pack::unpack(&mut self.of.reader(self.at, self.file))
    }
}

pub struct Writer {
    numbers: HashMap<Name, u32>,
    names: Vec<Name>,
    out: Vec<u8>,
    /// Where the thing before this one begins.
    last: u32,
    file: FileId,
}

impl Writer {
    fn number(&mut self, mut n: u64) {
        while n >= 0x80 {
            self.out.push(n as u8 | 0x80);
            n >>= 7;
        }
        self.out.push(n as u8);
    }

    fn text(&mut self, s: &str) {
        self.number(s.len() as u64);
        self.out.extend(s.as_bytes());
    }
}

pub struct Reader {
    of: &'static Packed,
    names: &'static [Name],
    at: usize,
    last: u32,
    file: FileId,
}

impl Reader {
    #[inline]
    fn byte(&mut self) -> u8 {
        let b = self.of.bytes[self.at];
        self.at += 1;
        b
    }

    #[inline]
    fn number(&mut self) -> u64 {
        let b = self.byte();
        if b < 0x80 { b as u64 } else { self.long(b) }
    }

    fn long(&mut self, first: u8) -> u64 {
        let (mut n, mut shift) = (first as u64 & 0x7f, 7);
        loop {
            let b = self.byte();
            n |= (b as u64 & 0x7f) << shift;
            if b < 0x80 {
                return n;
            }
            shift += 7;
        }
    }

    fn text(&mut self) -> &'static str {
        let len = self.number() as usize;
        let bytes = &self.of.bytes[self.at..self.at + len];
        self.at += len;
        std::str::from_utf8(bytes).unwrap_or_default()
    }
}

impl Pack for bool {
    fn pack(&self, w: &mut Writer) {
        w.out.push(*self as u8);
    }
    fn unpack(r: &mut Reader) -> bool {
        r.byte() != 0
    }
}

impl Pack for u64 {
    fn pack(&self, w: &mut Writer) {
        w.number(*self);
    }
    fn unpack(r: &mut Reader) -> u64 {
        r.number()
    }
}

impl Pack for usize {
    fn pack(&self, w: &mut Writer) {
        w.number(*self as u64);
    }
    fn unpack(r: &mut Reader) -> usize {
        r.number() as usize
    }
}

impl Pack for f64 {
    fn pack(&self, w: &mut Writer) {
        w.out.extend(self.to_le_bytes());
    }
    fn unpack(r: &mut Reader) -> f64 {
        f64::from_le_bytes(std::array::from_fn(|_| r.byte()))
    }
}

impl Pack for Name {
    fn pack(&self, w: &mut Writer) {
        let n = *w.numbers.entry(*self).or_insert_with(|| {
            w.names.push(*self);
            w.names.len() as u32 - 1
        });
        w.number(n as u64);
    }
    #[inline]
    fn unpack(r: &mut Reader) -> Name {
        r.names[r.number() as usize]
    }
}

impl Pack for Span {
    fn pack(&self, w: &mut Writer) {
        assert_eq!(self.file, w.file, "a tree from two files");
        let d = self.lo.wrapping_sub(w.last) as i32;
        // The sign is the lowest bit.
        w.number((d << 1 ^ d >> 31) as u32 as u64);
        w.number((self.hi - self.lo) as u64);
        w.last = self.lo;
    }
    #[inline]
    fn unpack(r: &mut Reader) -> Span {
        let d = r.number() as u32;
        let lo = r.last.wrapping_add(d >> 1 ^ (d & 1).wrapping_neg());
        r.last = lo;
        Span { file: r.file, lo, hi: lo + r.number() as u32 }
    }
}

impl Pack for String {
    fn pack(&self, w: &mut Writer) {
        w.text(self);
    }
    fn unpack(r: &mut Reader) -> String {
        r.text().to_string()
    }
}

impl Pack for Cow<'static, str> {
    fn pack(&self, w: &mut Writer) {
        w.text(self);
    }
    fn unpack(r: &mut Reader) -> Cow<'static, str> {
        r.text().into()
    }
}

impl Pack for Rc<str> {
    fn pack(&self, w: &mut Writer) {
        w.text(self);
    }
    fn unpack(r: &mut Reader) -> Rc<str> {
        r.text().into()
    }
}

impl<T: Pack> Pack for Option<T> {
    fn pack(&self, w: &mut Writer) {
        self.is_some().pack(w);
        self.iter().for_each(|x| x.pack(w));
    }
    fn unpack(r: &mut Reader) -> Option<T> {
        bool::unpack(r).then(|| T::unpack(r))
    }
}

impl<T: Pack> Pack for Vec<T> {
    fn pack(&self, w: &mut Writer) {
        self.len().pack(w);
        self.iter().for_each(|x| x.pack(w));
    }
    fn unpack(r: &mut Reader) -> Vec<T> {
        (0..usize::unpack(r)).map(|_| T::unpack(r)).collect()
    }
}

impl<T: Pack> Pack for Box<T> {
    fn pack(&self, w: &mut Writer) {
        (**self).pack(w);
    }
    fn unpack(r: &mut Reader) -> Box<T> {
        Box::new(T::unpack(r))
    }
}

impl<T: Pack> Pack for Rc<T> {
    fn pack(&self, w: &mut Writer) {
        (**self).pack(w);
    }
    fn unpack(r: &mut Reader) -> Rc<T> {
        Rc::new(T::unpack(r))
    }
}

impl<A: Pack, B: Pack> Pack for (A, B) {
    fn pack(&self, w: &mut Writer) {
        self.0.pack(w);
        self.1.pack(w);
    }
    fn unpack(r: &mut Reader) -> (A, B) {
        (A::unpack(r), B::unpack(r))
    }
}

impl<A: Pack, B: Pack, C: Pack> Pack for (A, B, C) {
    fn pack(&self, w: &mut Writer) {
        self.0.pack(w);
        self.1.pack(w);
        self.2.pack(w);
    }
    fn unpack(r: &mut Reader) -> (A, B, C) {
        (A::unpack(r), B::unpack(r), C::unpack(r))
    }
}

/// The length comes first, so that the reader can go on behind the body without reading it.
impl Pack for Code {
    fn pack(&self, w: &mut Writer) {
        let (before, last) = (std::mem::take(&mut w.out), std::mem::take(&mut w.last));
        (**self).pack(w);
        let body = std::mem::replace(&mut w.out, before);
        w.last = last;
        body.len().pack(w);
        w.out.extend(body);
    }
    fn unpack(r: &mut Reader) -> Code {
        let len = usize::unpack(r);
        let place = Place { of: r.of, at: r.at, file: r.file };
        r.at += len;
        Code::packed(place)
    }
}

/// The parts of a type in the order in which they are written. For an `enum` the number of the variant comes first.
macro_rules! packed {
    (struct $t:ident { $($f:ident),* }) => {
        impl Pack for $t {
            fn pack(&self, w: &mut Writer) {
                $(self.$f.pack(w);)*
            }
            fn unpack(r: &mut Reader) -> $t {
                $(let $f = Pack::unpack(r);)*
                $t { $($f),* }
            }
        }
    };
    (enum $t:ident { $($n:literal $v:ident $(($($p:ident),*))? $({ $($f:ident),* })?,)* }) => {
        impl Pack for $t {
            fn pack(&self, w: &mut Writer) {
                match self {
                    $($t::$v $(($($p),*))? $({ $($f),* })? => {
                        w.out.push($n);
                        $($($p.pack(w);)*)?
                        $($($f.pack(w);)*)?
                    })*
                }
            }
            fn unpack(r: &mut Reader) -> $t {
                match r.byte() {
                    $($n => {
                        $($(let $p = Pack::unpack(r);)*)?
                        $($(let $f = Pack::unpack(r);)*)?
                        $t::$v $(($($p),*))? $({ $($f),* })?
                    })*
                    n => panic!(concat!("the library has a ", stringify!($t), " with the number {}"), n),
                }
            }
        }
    };
}

packed!(struct Facts { changed, used, globals, lambda_writes, exits });
packed!(struct Ident { name, span });
packed!(struct Stmt { span, kind });
packed!(struct Handler { span, types, name, body });
packed!(struct MatchArm { span, patterns, guard, body });
packed!(struct Pattern { span, kind });
packed!(struct FuncDef { span, decorators, export, is_async, name, generics, cls, params, ret, doc, body });
packed!(struct Param { name, ty, default, star, named, rest });
packed!(struct Decorator { span, expr });
packed!(struct ClassDef { span, decorators, is_struct, protocol, name, generics, base, more, unsaid, options, doc, fields, consts, methods });
packed!(struct FieldDef { name, ty, default });
packed!(struct EnumDef { span, name, generics, doc, variants, methods });
packed!(struct VariantDef { name, fields, also });
packed!(struct ExternDef { span, name, params, ret, c, js });
packed!(struct ExtendDef { span, ty, methods });
packed!(struct TypeExpr { span, kind });
packed!(struct Expr { span, kind });
packed!(struct Arg { name, value });

packed!(enum DeclKind { 0 Bare, 1 Var, 2 Const, });
packed!(enum StmtKind {
    0 Expr(e),
    1 Decl { kind, target, ty, value },
    2 Assign { targets, value },
    3 AugAssign { op, target, value },
    4 If { branches, orelse },
    5 While { cond, body, orelse },
    6 For { target, iter, body, orelse },
    7 Match { subject, arms },
    8 Return(e),
    9 Yield(e),
    10 YieldFrom(e),
    11 Break,
    12 Continue,
    13 Pass,
    14 Raise(e, cause),
    15 Try { body, handlers, orelse, finally },
    16 Del(e),
    17 Assert { cond, msg },
    18 Global(names),
    19 Nonlocal(names),
    20 Import(i),
    21 Func(f),
    22 Class(c),
    23 Enum(e),
    24 Extern(e),
    25 Extend(e),
    26 TypeAlias { name, generics, ty },
    27 Alias { name, target },
});
packed!(enum PatternKind {
    0 Wildcard,
    1 Name(n),
    2 Literal(e),
    3 Variant { path, args, value },
    4 Tuple(ps),
    5 List(ps),
    6 Rest(n),
    7 Field(n, p),
    8 Dict(ps),
    9 Or(ps),
    10 As(p, n),
});
packed!(enum Import {
    0 Module { path, alias },
    1 File { path, span },
    2 From { path, names },
});
packed!(enum TypeExprKind {
    0 Name { path, args },
    1 Optional(t),
    2 Func { params, ret },
    3 Tuple(ts),
    4 Weak(t),
});
packed!(enum ExprKind {
    0 Int(n),
    1 Float(x),
    2 Str(s),
    3 FString(parts),
    4 Bool(b),
    5 None,
    6 Name(n),
    7 List(es),
    8 Tuple(es),
    9 Set(es),
    10 Dict(es),
    11 Star(e),
    12 Walrus { name, value },
    13 ListComp { elt, clauses },
    14 SetComp { elt, clauses },
    15 DictComp { key, value, clauses },
    16 GenExp { elt, clauses },
    17 Unary(op, e),
    18 Binary(op, a, b),
    19 Compare(a, more),
    20 And(a, b),
    21 Or(a, b),
    22 Not(e),
    23 Cond { cond, then, other },
    24 Coalesce(a, b),
    25 Unwrap(e),
    26 Call { callee, args },
    27 Attr { obj, name, optional },
    28 Index { obj, index },
    29 Slice { obj, lo, hi, step },
    30 Lambda { params, body },
    31 Await(e),
    32 AsyncIter(e),
});
packed!(enum LambdaBody { 0 Expr(e), 1 Block(b), });
packed!(enum FPart {
    0 Lit(s),
    1 Expr { expr, spec },
    2 Computed { expr, spec },
});
packed!(enum CompClause { 0 For { target, iter }, 1 If(e), });
packed!(enum UnOp { 0 Neg, 1 Pos, 2 BitNot, });
packed!(enum BinOp { 0 Add, 1 Sub, 2 Mul, 3 Div, 4 FloorDiv, 5 Mod, 6 Pow, 7 BitAnd, 8 BitOr, 9 BitXor, 10 Shl, 11 Shr, });
packed!(enum CmpOp { 0 Eq, 1 Ne, 2 Lt, 3 Le, 4 Gt, 5 Ge, 6 In, 7 NotIn, 8 Is, 9 IsNot, });

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parse_module, ParseOptions};

    /// Every kind of statement, expression, pattern and type comes back as it was, and so do all places.
    #[test]
    fn reads_what_was_written() {
        let text = r#"
import math, os.path as p
from a.b import c as d, e
import "lib.wr"
@frozen
class Point[T](Base, Other, key="x"):
    """Text"""
    const MAX: int = 1_000_000_000_000
    x: float = -1.5
    names = ["a", ("b",), {1, 2}, {"k": none, **more}]
    @property
    async def size(self, *args: int, sep: str? = ", ", **rest) -> list[fn(int, weak T) -> (int, str)]:
        """Says how big
        it is."""
        global counter
        for i, (a, b) in enumerate(xs): yield a if b else not c
        else: pass
        async for x in xs:
            yield from [await f(*x, k=1) for y in x if y > 1 and y <= 2 or y in z]
        while true:
            if (n := next(it)) is none: break
            elif n ?? 3: continue
            else: del d[1:2, 3]
        try: x[1:], y.w = a[::2], b?.z!
        except (A, B) as e: raise e from cause
        except: raise
        else: x += 1
        finally: assert x != 1, f"{x:>{w}} {y:.2f} {{}} {z}"
        match self:
            case Point(x=0, y=[1, *_, "b"]) | {"k": (v, _), **r} if v: return lambda a, b=1: a ** b
            case [a, b] as pair: return
            case Config.LIMIT | none | -3: var t: int = x => { return ~x << 2 }
def outer():
    def inner():
        nonlocal n
        n = {k: v for k, v in a} | {x for x in b} ^ (c for c in d)
struct S: a: int
enum Shape:
    Circle(r: float)
    Empty
    def area(self): return 0
extern def now() -> float:
    c "c_now"
    js "() => 1"
extend list[T]:
    def first(self): return self[0]
type Grid = list[list[int]]
alias cetak = print
"#;
        let mut map = crate::source::SourceMap::new();
        map.add("other", "");
        let file = map.add("m", text);
        let (module, diags) = parse_module(&map, file, &ParseOptions::default());
        assert!(diags.is_empty(), "{}", diags[0].render(&map, crate::diag::Lang::En, false));
        let packed: &Packed = Box::leak(Box::new(Packed::new("m", "", pack(&module.body, file).leak())));
        let again: Block = packed.read(file);
        assert_eq!(format!("{again:#?}"), format!("{:#?}", module.body));
        let moved: Block = packed.read(FileId(7));
        assert_eq!(format!("{moved:?}"), format!("{again:?}").replace("FileId(1)", "FileId(7)"));
    }

    #[test]
    fn numbers_of_every_length() {
        let all: Vec<u64> = (0..64).flat_map(|i| [1 << i, (1 << i) - 1, u64::MAX >> i]).collect();
        let packed: &Packed = Box::leak(Box::new(Packed::new("m", "", pack(&all, FileId(0)).leak())));
        assert_eq!(packed.read::<Vec<u64>>(FileId(0)), all);
    }
}
