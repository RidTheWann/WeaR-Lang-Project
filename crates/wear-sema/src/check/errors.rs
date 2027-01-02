//! The arguments of errors. As in Python, an error keeps whatever it is given:
//!
//! ```text
//! raise ValueError("bad")                 one text: the fields `message` and `__text`
//! raise ValueError(42)                    other values: a `__Given` of the prelude in the field `__more`
//! raise Problem("no digits", 7)
//! super().__init__("no digits", *more)    the same for `self`
//! class DiskError(Exception):             an `__init__` that says nothing to the class above:
//!     def __init__(self, what, code):     `DiskError("full", 28)` keeps ("full", 28)
//!         self.what, self.code = what, code
//! ```
//!
//! `e.args` is a tuple of texts. If the program asks for it and some error has other arguments, everything is checked
//! once more with `Checker::error_values`: there `e.args` is a tuple of `Json`, made by the functions at the end of
//! `std/json.wr`. The same for `e.code` of a SystemExit, which is a number unless the program says `sys.exit("text")`.

use super::calls::{nothing, Av, CallArg};
use super::exprs::*;
use super::spread::Piece;
use super::*;
use wear_ir::{BinOp, Builtin};
use wear_syntax::ast::{Block, ExprKind, StmtKind};

/// What an error keeps besides the fields that `Problem(message="text", code=5)` may name.
pub const HIDDEN_FIELDS: [&str; 6] = ["__text", "__given", "__more", crate::modules::CAUSE, "__bare", "__why"];

enum Given {
    Text(TExpr),
    /// A `__Given`
    More(TExpr),
}

/// What the program does with the arguments of errors, see `Checker::error_values`.
#[derive(Default, Clone, Copy)]
pub struct ErrorUse {
    /// `e.args`, and that of an error that can be a KeyError or an OSError
    reads: bool,
    reads_key: bool,
    reads_os: bool,
    /// Arguments that are more than one text, keys that are no texts, and the number and the text of the system
    values: bool,
    keys: bool,
    os: bool,
    /// `e.code` of a SystemExit, and one without a number
    reads_code: bool,
    codes: bool,
}

impl ErrorUse {
    pub fn needs_values(self) -> bool {
        self.reads && self.values || self.reads_key && self.keys || self.reads_os && self.os || self.reads_code && self.codes
    }
}

impl<'a> Checker<'a> {
    fn is_error(&self, d: DeclId) -> bool {
        self.d.error_class.is_some_and(|e| self.d.is_a(d, e))
    }

    /// Nothing between the class and `Error` says which arguments it takes.
    pub(super) fn takes_anything(&self, ty: Ty) -> bool {
        let Some(d) = self.d_of(ty).filter(|d| self.is_error(*d)) else { return false };
        let free = |d: DeclId| {
            let t = self.d.ty(d);
            let typed = t.fields.iter().any(|f| f.ty.is_some() && !HIDDEN_FIELDS.contains(&&*f.name));
            !typed && !t.methods.contains_key("__init__") && !t.methods.contains_key("__is_data")
        };
        std::iter::successors(Some(d), |d| self.d.ty(*d).base_decl).all(|d| Some(d) == self.d.error_class || free(d))
    }

    fn pieces_of(args: Vec<CallArg<'a>>) -> Vec<Piece<'a>> {
        let mut out = vec![];
        for a in args {
            match a.value {
                Av::Rest(..) => out.push(Piece::All(a.value)),
                Av::Pack(ps, _) => out.extend(ps),
                _ => out.push(Piece::One(a.value)),
            }
        }
        out
    }

    /// None after a mistake in them.
    fn given(&mut self, pieces: Vec<Piece<'a>>, out: &mut TBlock, span: Span) -> Option<Given> {
        let tuple = if pieces.iter().all(|p| matches!(p, Piece::One(_))) {
            let mut values = vec![];
            for p in &pieces {
                let Piece::One(v) = p else { return None };
                let x = self.av(v, None);
                let x = self.require_value(x);
                if matches!(x.kind, TK::Error) {
                    return None;
                }
                values.push(x);
            }
            if let ([x], true) = (&values[..], values.first().is_some_and(|x| self.kind(x.ty) == TyK::Str)) {
                let text = self.hold(x.clone(), out);
                return Some(Given::Text(text));
            }
            let ty = self.t.tuple(values.iter().map(|x| x.ty).collect());
            TExpr::new(TK::TupleLit(values), ty, span)
        } else {
            let list = self.pack(pieces, None, span);
            if matches!(list.kind, TK::Error) {
                return None;
            }
            self.prelude_call("tuple", vec![list], span)
        };
        let std = self.cxr().env.is_std;
        self.errors.values |= !std;
        let more = if self.error_values && !std { self.json_call("__error_items", vec![tuple], span) } else { self.prelude_call("__given", vec![tuple], span) };
        (!matches!(more.kind, TK::Error)).then_some(Given::More(more))
    }

    /// `ValueError("bad")`, `Problem("no digits", 7)`. None for classes that say which arguments they take.
    pub(super) fn error_object(&mut self, ty: Ty, args: &mut Vec<CallArg<'a>>, span: Span) -> Option<TExpr> {
        if args.is_empty() || args.iter().any(|a| a.name.is_some()) || !self.takes_anything(ty) {
            return None;
        }
        let failed = TExpr { ty, ..TExpr::error(span) };
        let mut setup = vec![];
        let Some(given) = self.given(Self::pieces_of(std::mem::take(args)), &mut setup, span) else { return Some(failed) };
        if let Given::More(_) = given {
            self.errors.keys |= self.d_of(ty).is_some_and(|d| &*self.d.ty(d).name == "KeyError");
        }
        let Some((more, mut values, _)) = self.field_args(ty, vec![], span) else { return Some(failed) };
        setup.extend(more);
        for (value, (name, ty)) in values.iter_mut().zip(self.fields(ty)) {
            let new = match (&*name, &given) {
                // `message = "..."` in the class stays what it is.
                ("message", Given::Text(t)) if matches!(&value.kind, TK::Str(s) if s.is_empty()) => t.clone(),
                ("__text", Given::Text(t)) => t.clone(),
                ("__more", Given::More(x)) => x.clone(),
                ("__given", _) => boolean(true, span),
                _ => continue,
            };
            *value = self.coerce(new, ty, &Why::Value);
        }
        let c = self.ctor(ty, None, span);
        self.mark_constructed(ty, span);
        Some(block(setup, TExpr::new(TK::Call(c, values), ty, span)))
    }

    /// `super().__init__("no digits", 7)` in such a class; `me` has the type `base`.
    pub(super) fn error_init(&mut self, me: &TExpr, base: Ty, args: &mut Vec<CallArg<'a>>, span: Span) -> Option<TExpr> {
        if args.is_empty() || args.iter().any(|a| a.name.is_some()) || !self.takes_anything(base) {
            return None;
        }
        let mut out = vec![];
        let Some(given) = self.given(Self::pieces_of(std::mem::take(args)), &mut out, span) else { return Some(TExpr::error(span)) };
        self.keep_given(me, base, given, &mut out, span);
        let count = self.fields(base).len() as u32;
        self.flow().fields.extend(0..count);
        Some(TExpr::new(TK::Block(out, nothing(span).boxed()), UNIT, span))
    }

    /// Writes them into the error `e` of type `ty`.
    fn keep_given(&mut self, e: &TExpr, ty: Ty, given: Given, out: &mut TBlock, span: Span) {
        for (i, (name, ty)) in self.fields(ty).into_iter().enumerate() {
            let place = TExpr::new(TK::Field(e.clone().boxed(), i as u32), ty, span);
            let new = match (&*name, &given) {
                ("message" | "__text", Given::Text(t)) => t.clone(),
                ("__more", Given::More(x)) => x.clone(),
                ("__given", _) => boolean(true, span),
                _ => continue,
            };
            let value = self.coerce(new, ty, &Why::Value);
            let set = TStmt { kind: TS::Assign(place.clone(), value), span };
            // `self.message = message` in front of `super().__init__(f"...")` is a field of the program.
            let set = match &*name {
                "message" => {
                    let empty = builtin(Builtin::StrLen, vec![place], INT, span);
                    TStmt { kind: TS::If(binary(BinOp::Eq, empty, int_lit(0, span)), vec![set], vec![]), span }
                }
                _ => set,
            };
            out.push(set);
        }
    }

    /// The `__init__` of an error class does not hand its arguments on: how many of them the error keeps itself. In Python
    /// an OSError keeps none then.
    pub(super) fn lost_args(&self, ty: Ty, init: FnId, args: &[CallArg<'a>]) -> Option<usize> {
        let d = self.d_of(ty).filter(|d| self.is_error(*d) && !self.is_std_mod(self.d.ty(*d).module))?;
        let known = |a: &&CallArg| a.name.is_none() && !matches!(a.value, Av::Rest(..) | Av::Maybe(..));
        let n = args.iter().filter(known).count();
        let hidden = args.iter().any(|a| matches!(a.value, Av::Rest(..)));
        if (n == 0 && !hidden) || self.d.has_field(d, "args") || self.is_os_error(d) || self.hands_on(init) {
            return None;
        }
        Some(if hidden { usize::MAX } else { n })
    }

    /// The method or the ones it calls get to the `__init__` of `Error`.
    fn hands_on(&self, init: FnId) -> bool {
        let f = self.d.func(init);
        if self.is_std_mod(f.module) {
            return true;
        }
        let crate::decls::FnOwner::Type(d) = f.owner else { return true };
        if !calls_init(&f.def.body) {
            return false;
        }
        let above = self.d.ty(d).base_decl.and_then(|b| self.d.find_method(b, "__init__"));
        above.is_none_or(|(_, fs)| fs.iter().any(|f| self.hands_on(*f)))
    }

    /// `made` is the call that makes an error of type `ty` with the arguments `args` for the parameters of `init`.
    /// The error keeps the first `count` of them.
    pub(super) fn with_lost_args(&mut self, ty: Ty, init: FnId, count: usize, args: Vec<TExpr>, made: impl FnOnce(Vec<TExpr>) -> TExpr, span: Span) -> TExpr {
        let mut out = vec![];
        let args: Vec<TExpr> = args.into_iter().map(|a| self.hold(a, &mut out)).collect();
        let stars: Vec<(bool, bool)> = self.d.func(init).params().iter().map(|p| (p.star, p.named || p.rest)).collect();
        let mut pieces = vec![];
        for (i, (a, (star, named))) in args.iter().zip(stars).enumerate() {
            match (star, named) {
                (true, _) if i < count => pieces.push(Piece::All(Av::Rest(a.clone(), false))),
                (false, false) if i < count => pieces.push(Piece::One(Av::T(a.clone()))),
                _ => {}
            }
        }
        let (s, e) = self.temp("e", made(args));
        out.push(s);
        match self.given(pieces, &mut out, span) {
            Some(given) => self.keep_given(&e, ty, given, &mut out, span),
            None => return TExpr { ty, ..TExpr::error(span) },
        }
        block(out, e)
    }

    /// `e.args` and the `e.code` of a SystemExit, where they are more than the fields of the library.
    pub(super) fn error_part(&mut self, o: &TExpr, ty: Ty, name: &str) -> Option<TExpr> {
        if !matches!(name, "args" | "code") || self.cxr().env.is_std {
            return None;
        }
        let d = self.d_of(ty).filter(|d| self.is_error(*d))?;
        let class = self.d.ty(d).name.clone();
        let call = if name == "args" {
            let (_, owner) = self.getter(ty, name)?;
            if self.d_of(owner) != self.d.error_class {
                return None;
            }
            self.errors.reads = true;
            self.errors.reads_key |= matches!(&*class, "KeyError" | "LookupError" | "Error");
            self.errors.reads_os |= &*class == "Error" || self.is_os_error(d);
            "__error_args"
        } else {
            if &*class != "SystemExit" {
                return None;
            }
            self.errors.reads_code = true;
            "__exit_code"
        };
        if !self.error_values {
            return None;
        }
        let top = self.error_type();
        let e = self.upcast_to(o.clone(), top);
        Some(self.json_call(call, vec![e], o.span))
    }

    fn is_os_error(&self, d: DeclId) -> bool {
        std::iter::successors(Some(d), |d| self.d.ty(*d).base_decl).any(|d| &*self.d.ty(d).name == "OSError")
    }

    /// `OSError(2, "No such file")`, also in the library
    pub(super) fn note_os_error(&mut self, ty: Ty, args: usize) {
        self.errors.os |= args > 1 && self.d_of(ty).is_some_and(|d| self.is_error(d) && self.is_os_error(d));
    }

    /// `d[k]`, `del d[k]`, `s.remove(k)`: the KeyError has the text of a key that is no text itself.
    pub(super) fn note_key(&mut self, key: Ty) {
        self.errors.keys |= !matches!(self.t.kind_ref(key), TyK::Str);
    }

    /// `SystemExit(code)`: a number, a text, none or a value of any kind.
    pub(super) fn exit_object(&mut self, ty: Ty, args: &mut [CallArg<'a>], span: Span) -> Option<TExpr> {
        let d = self.d_of(ty)?;
        if &*self.d.ty(d).name != "SystemExit" || !self.is_error(d) {
            return None;
        }
        let Some(a) = args.first_mut() else {
            self.errors.codes = true;
            return None;
        };
        let x = self.av(&a.value, None);
        if self.is_json(x.ty) {
            return Some(self.json_call("__exit_with", vec![x], span));
        }
        self.errors.codes |= matches!(self.kind(x.ty), TyK::Str | TyK::NoneT | TyK::Optional(_));
        a.value = Av::T(x);
        None
    }
}

/// `super().__init__(...)` or `Base.__init__(self, ...)`
fn calls_init(b: &Block) -> bool {
    fn expr(e: &ast::Expr) -> bool {
        let mut found = match &e.kind {
            ExprKind::Call { callee, .. } => matches!(&callee.kind, ExprKind::Attr { name, .. } if &*name.name == "__init__"),
            _ => false,
        };
        scan::each_child(e, &mut |x| found |= expr(x));
        found
    }
    b.iter().any(|s| {
        !matches!(s.kind, StmtKind::Func(_)) && scan::stmt_exprs(s).any(expr) || scan::child_blocks(s).any(calls_init)
    })
}
