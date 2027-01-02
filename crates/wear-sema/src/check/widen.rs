//! Types that turn out to be too narrow.
//!
//! `shapes = []` becomes a list of circles with `shapes.append(Circle(1))`, and
//! `shapes.append(Square(2))` then shows that it was meant to be a list of shapes. The type that
//! the place creates (`late::Site`) is made wider, and the code that has seen the narrow one is
//! checked again.

use super::infer::Why;
use wear_syntax::ast::{Expr, ExprKind};
use super::*;

/// Passes over the whole program; more than any sane program needs.
pub(super) const MAX_PASSES: u32 = 24;

/// The type of the elements in a list or dict that a function of the library has just made.
const ITEMS_SLOT: u32 = 903;

impl<'a> Checker<'a> {
    /// The type comes from a place without a declared type.
    pub(super) fn is_inferred(&self, t: Ty) -> bool {
        self.t.root(t).is_some_and(|r| self.first_site(r).is_some())
    }

    /// `parts = line.split(",")` and later `parts[1] = int(parts[1])`: the call has made a new list, so its elements may
    /// get another type, as those of a list literal do.
    pub(super) fn own_items(&mut self, x: TExpr, callee: &Expr, want: Option<Ty>, span: Span) -> TExpr {
        const FRESH: [&str; 14] =
            ["split", "rsplit", "splitlines", "groupdict", "findall", "readlines", "listdir", "copy", "list", "sorted", "dict", "daftar", "kamus", "fromkeys"];
        let name = match &callee.kind {
            ExprKind::Name(n) => n,
            ExprKind::Attr { name, .. } => &name.name,
            _ => return x,
        };
        if self.strict || self.cxr().env.is_std || !FRESH.contains(&&**name) {
            return x;
        }
        if matches!(&x.kind, TK::Call(i, _) if matches!(self.insts[i.ix()].kind, InstKind::Fn(f) if !self.d.func(f).is_std)) {
            return x;
        }
        let (key, item) = match self.t.get(x.ty) {
            TyK::List(t) => (None, t),
            TyK::Dict(k, t) => (Some(k), t),
            _ => return x,
        };
        let simple = |s: &Self, t: Ty| matches!(s.t.kind_ref(t), TyK::Str | TyK::Int(_));
        // `m.groupdict()` has `str?`
        let inner = if let &TyK::Optional(t) = self.t.kind_ref(item) { t } else { item };
        if !simple(self, inner) || self.t.root(item).is_some() || self.t.root(inner).is_some() {
            return x;
        }
        let own = match want.map(|w| self.t.get(w)) {
            None => {
                let own = self.open(span, ITEMS_SLOT);
                if self.t.open_var(own).is_some() {
                    self.t.unify(own, item);
                }
                own
            }
            // The variable knows already what comes into it.
            Some(TyK::List(t) | TyK::Dict(_, t)) if self.t.root(t).is_none_or(|v| self.t.open_var(t) != Some(v)) => t,
            Some(_) => return x,
        };
        let ty = match key {
            Some(k) => self.t.dict(k, own),
            None => self.t.list(own),
        };
        if self.t.zonk(own) == self.t.zonk(item) {
            return TExpr { ty, ..x };
        }
        // Another round knows what else the program puts there.
        if self.is_json(own) {
            let made = self.json_call("__mixed_copy", vec![x], span);
            return if matches!(made.kind, TK::Error) { made } else { TExpr { ty, ..made } };
        }
        if self.t.shallow(own) == FLOAT && matches!(self.t.kind_ref(item), TyK::Int(_)) {
            let made = self.prelude_call(crate::rebind::FLOATS, vec![x], span);
            return TExpr { ty, ..made };
        }
        x
    }

    /// The first place whose type has to do with this variable.
    fn first_site(&self, root: u32) -> Option<usize> {
        // Of joined variables the oldest one stays, so mostly it is the one that this place made.
        let i = self.sites.partition_point(|s| s.2.end <= root);
        if self.sites.get(i).is_some_and(|s| s.2.contains(&root)) {
            return Some(i);
        }
        self.sites.iter().position(|s| self.t.mentions(s.1, root))
    }

    /// A method and one that overrides it return different types. True when those that do not
    /// declare their result can return a type that covers both.
    pub(super) fn widen_results(&mut self, base: InstId, over: InstId) -> bool {
        let [a, b] = [base, over].map(|i| self.insts[i.ix()].ret);
        let Some(all) = self.join_types(a, b).or_else(|| self.mixed_results(a, b, over)) else { return false };
        let mut found = vec![];
        for i in [base, over] {
            let inst = &self.insts[i.ix()];
            let (InstKind::Fn(f), ret, trace) = (&inst.kind, inst.ret, inst.trace) else { return false };
            let def = self.d.func(*f).def;
            if self.t.zonk(ret) == self.t.zonk(all) || i == over && self.is_class_result(ret) && self.upcast_ret(ret, all) {
                continue;
            }
            // `return none` alone makes the result optional.
            let ty = match self.t.get(all) {
                TyK::Optional(t) if crate::scan::returns_none(&def.body) => t,
                _ => all,
            };
            let site = (trace, def.name.span, 0);
            let Some(k) = self.learned(ty).filter(|_| def.ret.is_none()) else { return false };
            if self.widened.get(&site).is_some_and(|old| self.t.show(old.known.ty) == self.t.show(k.known.ty)) {
                return false;
            }
            found.push((site, k));
        }
        if found.is_empty() || self.pass > MAX_PASSES {
            return false;
        }
        for (site, k) in found {
            self.widened.insert(site, k.clone());
            self.hints.insert(site, k);
        }
        self.start_again = true;
        true
    }

    fn is_class_result(&self, t: Ty) -> bool {
        match self.t.get(t) {
            TyK::Optional(t) => self.is_class(t),
            _ => self.is_class(t),
        }
    }

    /// Types of the elements of two lists, two dicts, ...
    fn parts_of_both(&self, a: Ty, b: Ty) -> Option<Vec<(Ty, Ty)>> {
        Some(match (self.t.get(a), self.t.get(b)) {
            (TyK::List(a), TyK::List(b)) | (TyK::Set(a), TyK::Set(b)) => vec![(a, b)],
            (TyK::Dict(k, v), TyK::Dict(l, w)) => vec![(k, l), (v, w)],
            (TyK::Tuple(a), TyK::Tuple(b)) if a.len() == b.len() => a.iter().copied().zip(b.iter().copied()).collect(),
            _ => return None,
        })
    }

    /// The common type of two containers whose elements are objects, too.
    fn join_deep(&mut self, a: Ty, b: Ty) -> Option<Ty> {
        let one = |s: &mut Self, a: Ty, b: Ty| match s.is_class(a) && s.is_class(b) || s.parts_of_both(a, b).is_some() {
            true => s.join_deep(a, b),
            false => (s.t.zonk(a) == s.t.zonk(b)).then_some(a),
        };
        Some(match (self.t.get(a), self.t.get(b)) {
            (TyK::List(a), TyK::List(b)) => {
                let t = one(self, a, b)?;
                self.t.list(t)
            }
            (TyK::Set(a), TyK::Set(b)) => {
                let t = one(self, a, b)?;
                self.t.set(t)
            }
            (TyK::Dict(k, a), TyK::Dict(l, b)) => {
                let (k, t) = (one(self, k, l)?, one(self, a, b)?);
                self.t.dict(k, t)
            }
            _ => self.join_types(a, b)?,
        })
    }

    /// `Loop([Print("a")])` and `Loop([Print("b"), Skip()])`: both lists are lists of `Node`. A list
    /// of circles is not a list of shapes, so the places that create them have to agree.
    fn widen_parts(&mut self, parts: &[(Ty, Ty)], span: Span) -> bool {
        let mut done = false;
        for &(a, b) in parts {
            if self.t.zonk(a) == self.t.zonk(b) {
                continue;
            }
            if let Some(inner) = self.parts_of_both(a, b) {
                if !self.widen_parts(&inner, span) {
                    return false;
                }
                done = true;
                continue;
            }
            // `{"user": "ana"}` and `{"user": "bo", "price": 2.5}` for the same function
            let dynamic = self.is_json(a) && self.can_be_any(b) || self.is_json(b) && self.can_be_any(a);
            if !dynamic && (!self.is_class_result(a) || !self.is_class_result(b)) {
                return false;
            }
            let Some(all) = self.join_types(a, b) else { return false };
            for (from, to) in [(a, b), (b, a)] {
                if self.t.zonk(to) != self.t.zonk(all) && !self.widen(from, to, &Why::Element, span) {
                    return false;
                }
            }
            done = true;
        }
        done
    }

    /// `return deco` where `deco` was checked for the class `Square`, and other calls use it for all kinds of `Shape`:
    /// it has to take what they give, and they get what it returns.
    fn widen_takers(&mut self, from: Ty, to: Ty, span: Span) -> bool {
        let (TyK::Func(ps, r), TyK::Func(qs, s)) = (self.t.get(from), self.t.get(to)) else { return false };
        if ps.is_empty() || ps.len() != qs.len() {
            return false;
        }
        let mut done = false;
        for (from, to) in qs.iter().copied().zip(ps.iter().copied()).chain([(r, s)]) {
            let of_class = |s: &Self, t: Ty| s.is_class(if let &TyK::Func(_, r) = s.t.kind_ref(t) { r } else { t });
            if self.t.zonk(from) != self.t.zonk(to) && of_class(self, from) && of_class(self, to) {
                done |= self.widen(from, to, &Why::Element, span);
            }
        }
        done
    }

    /// `return s[0]` with an int and `return (s[0] + s[1]) / 2`: Python would show the int without a fraction.
    fn note_floats(&mut self, name: &str, from: Ty, span: Span) {
        if self.cxr().env.is_std {
            return;
        }
        let (a, b) = if matches!(self.t.kind_ref(from), TyK::Float(_)) { ("float", "int") } else { ("int", "float") };
        self.floats.entry(name.into()).or_insert_with(|| {
            let d = Diag::warning(
                span,
                format!("`{name}` returns `{a}` here but `{b}` in another place: every result is a `float`"),
                format!("`{name}` mengembalikan `{a}` di sini tetapi `{b}` di tempat lain: semua hasilnya menjadi `float`"),
            );
            // A lambda has no place for a type.
            if name == "lambda" {
                return d;
            }
            d.help(
                "write `-> float` behind the parameters if that is meant",
                "tulis `-> float` di belakang parameter jika memang itu maksudnya",
            )
        });
    }

    /// `if k not in row: return "?"` and then `return row[k]`: as nobody declared a `str`, the place is for any kind
    /// of value. So is a variable: `port = 80`, `port = config["port"]`.
    pub(super) fn takes_any(&mut self, from: Ty, to: Ty, why: &Why, span: Span) -> bool {
        if self.same_record(from, to) {
            return true;
        }
        let plain = matches!(self.t.kind_ref(to), TyK::Str | TyK::Int(_) | TyK::Float(_) | TyK::Bool);
        let any = match why {
            Why::Return(_) | Why::Element | Why::Field(_) | Why::Part => self.is_any_text(from, to) || plain && !self.strict && self.is_json(from),
            Why::Arg { .. } => self.is_any_text(from, to),
            Why::Assign(_) => !self.strict && !self.cxr().env.is_std && plain && self.is_json(from),
            _ => false,
        };
        // `reduce(lambda total, row: total + row["n"], rows, 0)`: the parameter gets an int first.
        let any = any || self.is_json(from) && matches!(why, Why::Arg { .. }) && !self.strict && self.t.root(to).is_some_and(|r| self.is_lambda_param(r));
        any && self.is_inferred(to) && self.widen(from, to, why, span) || self.takes_numbers(from, to, why, span)
    }

    /// A value of any kind where a `str` is expected, or a tuple with one.
    fn is_any_text(&self, from: Ty, to: Ty) -> bool {
        match (self.t.get(from), self.t.get(to)) {
            (TyK::Tuple(xs), TyK::Tuple(ys)) if xs.len() == ys.len() => xs.iter().zip(ys.iter()).any(|(a, b)| self.is_any_text(*a, *b)),
            (_, k) => k == TyK::Str && self.is_json(from),
        }
    }

    /// The function without a declared result gives a value of any kind here, and `to` elsewhere: then that is its type
    /// from the next round on. `first`: nothing gave this `to` in this round yet, so it is only a guess.
    pub(super) fn gives_any(&mut self, from: Ty, to: Ty, first: bool, why: &Why, span: Span) -> bool {
        if self.strict || !first && self.cxr().env.is_std && !self.got_any() || !self.became_any(from, to) {
            return false;
        }
        let root = self.t.root(to).filter(|r| first && !self.t.mentions(from, *r));
        match root.and_then(|r| Some((r, self.first_site(r)?))) {
            Some((root, site)) if !self.is_hopeless(span) && self.pass <= MAX_PASSES => {
                let new = self.t.zonk(from);
                self.new_type(root, site, new, span);
                true
            }
            _ => self.widen(from, to, why, span),
        }
    }

    /// A value of any kind, or something with one in it, where there was a plain type: `(Json, int)` and `(str, int)`.
    pub(super) fn became_any(&self, from: Ty, to: Ty) -> bool {
        let pairs = |xs: &[Ty], ys: &[Ty]| xs.len() == ys.len() && xs.iter().zip(ys.iter()).any(|(a, b)| self.became_any(*a, *b));
        match (self.t.get(from), self.t.get(to)) {
            (TyK::Optional(a), TyK::Optional(b)) | (TyK::List(a), TyK::List(b)) | (TyK::Set(a), TyK::Set(b)) => self.became_any(a, b),
            (TyK::Dict(k, a), TyK::Dict(l, b)) => pairs(&[k, a], &[l, b]),
            (TyK::Tuple(xs), TyK::Tuple(ys)) => pairs(&xs, &ys),
            (TyK::Nom(d, xs), TyK::Nom(e, ys)) if d == e => pairs(&xs, &ys),
            (_, TyK::Var(_) | TyK::Error) => false,
            _ => self.is_json(from) && !self.is_json(to),
        }
    }

    /// An earlier round found out the type parameters of the call at `call`, `T = int`, from an argument that holds
    /// values of any kind now: the next round finds them out again.
    pub(super) fn forget_guess(&mut self, from: Ty, to: Ty, call: Span) -> bool {
        if self.pass > MAX_PASSES || !self.became_any(from, to) {
            return false;
        }
        let trace = self.trace();
        let here = |s: &super::late::Site| s.0 == trace && s.1 == call;
        let guesses = self.hints.len();
        self.hints.retain(|s, _| !here(s));
        self.widened.retain(|s, _| !here(s));
        let found = self.hints.len() < guesses;
        self.start_again |= found;
        found
    }

    /// A value of type `from` does not fit where `to` is expected. True when `to` comes from a
    /// place without a declared type and can be one that both fit.
    pub(super) fn widen(&mut self, from: Ty, to: Ty, why: &Why, span: Span) -> bool {
        // A plain variable becomes a float because of a later value only if nothing else helps (`Checker::grow`),
        // and optional only if the function tests it for none.
        let any = match why {
            Why::Field(_) | Why::Element | Why::Key | Why::Arg { .. } => true,
            Why::Assign(_) | Why::Return(_) | Why::Part | Why::Mixed => false,
            Why::Value | Why::Index | Why::Step => return false,
        };
        match (self.t.get(from), self.t.get(to)) {
            (TyK::Error | TyK::Never | TyK::Unit, _) | (TyK::NoneT, TyK::Optional(_)) => return false,
            (TyK::NoneT | TyK::Optional(_), k) if !any && !matches!(k, TyK::Optional(_)) => {
                // One path of a function without a declared result may give none, and so may one part of a list.
                if !matches!(why, Why::Return(_) | Why::Part) && !matches!(why, Why::Assign(n) if self.may_be_none(n, to)) {
                    return false;
                }
            }
            (TyK::Optional(a), TyK::Optional(b)) => return self.widen(a, b, why, span),
            (_, TyK::Optional(b)) if self.t.root(b).is_some() || self.t.root(to).is_none() => return self.widen(from, b, why, span),
            (TyK::Int(_) | TyK::Float(_), TyK::Int(_) | TyK::Float(_)) if !any => {
                let grows = match why {
                    Why::Return(_) => !self.strict,
                    Why::Assign(_) => {
                        self.may_grow |= !self.strict && self.t.shallow(from) == FLOAT;
                        self.grow
                    }
                    _ => false,
                };
                if !grows {
                    return false;
                }
            }
            _ => {}
        }
        let pairs = self.parts_of_both(from, to);
        if pairs.as_ref().is_some_and(|p| self.widen_parts(p, span)) {
            return true;
        }
        if self.widen_takers(from, to, span) {
            return true;
        }
        let Some(root) = self.t.root(to) else {
            if matches!(why, Why::Element | Why::Arg { .. }) {
                self.ask_caller(from, to);
            }
            return false;
        };
        let old = match self.t.lit_var(to) {
            Some(v) => {
                let origins = self.t.vars[v as usize].origins.clone();
                self.t.literal_type(origins)
            }
            None => self.t.shallow(to),
        };
        let Some(first) = self.first_site(root) else { return false };
        let new = self.join_deep(old, from).or_else(|| self.better_steps(old, from)).or_else(|| {
            // A variable holds values of all kinds only if several variables do not help.
            let variable = matches!(why, Why::Assign(_));
            if variable && self.typed_store {
                return None;
            }
            self.may_mix |= variable && !self.strict && self.can_be_any(old) && self.can_be_any(from);
            (!variable || self.mix).then(|| self.mixed(old, from, span)).flatten()
        });
        // `return f()` with an unknown result and an end without `return`: `T?` for a T that is the same `T?` would go on for ever.
        let Some(new) = new.filter(|t| !self.t.mentions(*t, root)) else { return false };
        if self.t.shallow(new) == self.t.shallow(old) || self.is_hopeless(span) || self.pass > MAX_PASSES {
            return false;
        }
        if let Why::Return(name) = why {
            match self.t.get(new) {
                TyK::Float(_) => self.note_floats(name, from, span),
                // With a third type every value keeps its own.
                _ => drop(self.floats.remove(&**name)),
            }
        }
        self.joined += u32::from(matches!(why, Why::Assign(_)) && self.is_class_result(new));
        self.new_type(root, first, new, span);
        true
    }

    fn is_lambda_param(&self, root: u32) -> bool {
        self.lambdas.iter().any(|l| matches!(l.src, LamSrc::Lambda { .. }) && l.params.iter().any(|t| self.t.root(*t) == Some(root)))
    }

    /// Several functions in a dict or a list have this type for a parameter or for their results.
    fn is_shared_root(&self, root: u32) -> bool {
        let mut shared = self.lambdas.iter().filter(|l| l.params.iter().chain([&l.ret]).any(|t| self.t.root(*t) == Some(root))).map(|l| l.span);
        let first = shared.next();
        shared.any(|s| Some(s) != first)
    }

    /// `{"get": fetch, "drop": delete}` where `delete` has no result: its calls give none.
    pub(super) fn value_or_none(&mut self, value: Ty, to: Ty, span: Span) -> bool {
        if self.strict || self.cxr().env.is_std || !self.can_be_any(value) || self.pass > MAX_PASSES || self.is_hopeless(span) {
            return false;
        }
        let Some(root) = self.t.root(to).filter(|r| self.is_shared_root(*r)) else { return false };
        let Some(site) = self.first_site(root) else { return false };
        let value = self.concrete(value);
        if self.t.mentions(value, root) {
            return false;
        }
        let new = if matches!(self.t.kind_ref(value), TyK::NoneT) { return false } else { self.t.optional(value) };
        self.new_type(root, site, new, span);
        true
    }

    /// `OPS["+"](2, 3)` and `OPS["+"](2.5, 1)`: the parameter takes both, as an int and as a float. And
    /// `{"+": lambda a, b: a + b, "/": lambda a, b: a / b}`: every function keeps the type of its result.
    fn takes_numbers(&mut self, from: Ty, to: Ty, why: &Why, span: Span) -> bool {
        if !matches!(why, Why::Arg { .. } | Why::Return(_)) || self.strict || self.cxr().env.is_std {
            return false;
        }
        let kinds = [from, to].map(|t| self.t.shallow(t) == FLOAT);
        let numbers = [from, to].iter().all(|t| self.t.open_lit(*t) || matches!(self.t.kind_ref(*t), TyK::Int(_) | TyK::Float(_)));
        if !numbers || kinds[0] == kinds[1] || !self.t.root(to).is_some_and(|r| self.is_shared_root(r)) {
            return false;
        }
        let Some(json) = self.program_json() else { return false };
        self.make_type(to, json, span)
    }

    /// `iter[(int, int?)]` where an earlier round saw `iter[(int, int)]`.
    fn better_steps(&mut self, old: Ty, new: Ty) -> Option<Ty> {
        let (a, b) = (self.iter_elem(old)?, self.iter_elem(new)?);
        self.covers(b, a).then_some(new)
    }

    /// Each value of type `part` is one of type `all`, apart from how it is stored.
    fn covers(&mut self, all: Ty, part: Ty) -> bool {
        match (self.t.get(all), self.t.get(part)) {
            (TyK::Tuple(xs), TyK::Tuple(ys)) if xs.len() == ys.len() => xs.iter().zip(ys.iter()).all(|(x, y)| self.covers(*x, *y)),
            (TyK::Optional(_), TyK::NoneT) => true,
            (TyK::Optional(x), TyK::Optional(y)) => self.covers(x, y),
            (TyK::Optional(x), _) => self.covers(x, part),
            _ => self.is_json(all) || self.t.zonk(all) == self.t.zonk(part),
        }
    }

    pub(super) fn ask_caller(&mut self, from: Ty, to: Ty) {
        let id = self.cxr().inst;
        let wish = (self.t.zonk(to), self.t.zonk(from));
        let inst = &mut self.insts[id.ix()];
        if matches!(inst.kind, InstKind::Fn(_)) && !inst.wider.contains(&wish) {
            inst.wider.push(wish);
        }
    }

    /// After a call of `i` with arguments of the types `params`: a list or a dict among them may have to hold more.
    pub(super) fn widen_args(&mut self, i: InstId, params: &[Ty], span: Span) {
        for (to, from) in self.insts[i.ix()].wider.clone() {
            let mut found = vec![];
            params.iter().for_each(|p| self.elements_like(*p, to, &mut found));
            let known = found.iter().rev().find(|t| self.t.root(**t).is_some()).or(found.last());
            if known.copied().is_some_and(|t| self.widen(from, t, &Why::Element, span)) {
                return;
            }
        }
    }

    /// The types of the elements in `t` that are `want`.
    fn elements_like(&mut self, t: Ty, want: Ty, out: &mut Vec<Ty>) {
        let parts = match self.t.get(t) {
            TyK::List(a) | TyK::Set(a) => vec![a],
            TyK::Dict(k, v) => vec![k, v],
            TyK::Optional(a) => return self.elements_like(a, want, out),
            // `q.extend([node.left, None])` for a deque
            TyK::Nom(d, args) if self.is_std_mod(self.d.ty(d).module) => args.to_vec(),
            _ => return,
        };
        for p in parts {
            if self.t.zonk(p) == want {
                out.push(p);
            }
            self.elements_like(p, want, out);
        }
    }

    /// `ty`, a type found out by the compiler, becomes `new`. False if the program has declared it.
    pub(super) fn make_type(&mut self, ty: Ty, new: Ty, span: Span) -> bool {
        let Some(root) = self.t.root(ty) else { return false };
        let Some(first) = self.first_site(root) else { return false };
        if self.is_hopeless(span) || self.pass > MAX_PASSES {
            return false;
        }
        self.new_type(root, first, new, span);
        true
    }

    fn new_type(&mut self, root: u32, first: usize, new: Ty, span: Span) {
        self.t.rebind(root, new);
        for i in first..self.sites.len() {
            let (site, ty, _) = self.sites[i];
            if self.t.mentions(ty, root) {
                if let Some(k) = self.learned(ty) {
                    self.widened.insert(site, k.clone());
                    self.hints.insert(site, k);
                }
            }
        }
        match self.ctxs.iter().rposition(|c| c.first_site <= first) {
            Some(c) => {
                self.outdated |= self.is_json(new);
                self.again_from(c, span)
            }
            // The code that created it is done: everything starts again.
            None => self.start_again = true,
        }
    }
}
