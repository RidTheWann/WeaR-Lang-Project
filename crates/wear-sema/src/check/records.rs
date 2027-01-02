//! `{"count": len(xs), "mean": sum(xs) / len(xs)}`: a dict with a name for every value is a record, and its `5` has to
//! stay a `5`, not become a `5.0`. So the values of such a dict are of any kind.
//!
//! A dict is a record if its literal holds ints and floats, if it holds ints and the program puts a float into it,
//! `cost = {"food": 0, "rent": 0}`, `cost["food"] += 2.5`, or if the ints and floats get into it under names that stand in
//! the program, `stats["count"] = 3`, `stats["mean"] = 2.5`. A dict with a declared type holds what that type says, and
//! lists of ints and floats stay lists of floats, because that is fast and nearly always meant.
//!
//! Where a function wants a `dict[str, float]`, this helps nobody: then the program is compiled without it, see `plain`.

use super::*;
use crate::ty::Origin;
use wear_syntax::map::{HashMap, HashSet};
use wear_ir::{FloatKind, IntKind};

#[derive(Default)]
pub struct Records {
    /// Dict literals that are records.
    known: HashSet<Span>,
    /// The int literals in dict literals.
    ints: HashMap<Span, Span>,
    /// Dict literals with values of the type `int`.
    literals: HashSet<Span>,
    /// There is a record.
    pub used: bool,
    /// Do not look for them.
    pub plain: bool,
}

/// Slot of the values of a dict literal, see `late::Site`.
pub(super) const VALUES: u32 = 1;

impl<'a> Checker<'a> {
    fn has_records(&self) -> bool {
        !self.strict && !self.records.plain && !self.cxr().env.is_std && self.pass <= widen::MAX_PASSES
    }

    /// The type is `int` or an int literal (false) or `float` (true).
    fn is_float(&self, t: Ty) -> Option<bool> {
        if self.t.open_lit(t) {
            return Some(false);
        }
        match self.t.get(t) {
            TyK::Int(IntKind::I64) => Some(false),
            TyK::Float(FloatKind::F64) => Some(true),
            _ => None,
        }
    }

    /// The type of the values if the dict literal at `span` is a record.
    pub(super) fn record_values(&mut self, span: Span) -> Option<Ty> {
        if !self.has_records() || !self.records.known.contains(&span) {
            return None;
        }
        self.records.used = true;
        self.program_json()
    }

    /// Nobody declared that the values of the dict literal have the type `t`.
    pub(super) fn is_open_number(&self, t: Ty) -> bool {
        self.has_records() && self.is_float(t).is_some() && (self.t.open_lit(t) || self.is_inferred(t))
    }

    /// The values of the types `a` and `b` stand in the dict literal at `span`. True: it is a new record.
    pub(super) fn makes_record(&mut self, a: Ty, b: Ty, span: Span) -> bool {
        let differ = matches!((self.is_float(a), self.is_float(b)), (Some(x), Some(y)) if x != y);
        self.has_records() && differ && self.records.known.insert(span)
    }

    /// A dict literal with values of the type `t`, which are at `at`.
    pub(super) fn note_ints(&mut self, t: Ty, at: &[Span], span: Span) {
        if self.has_records() && self.is_float(t) == Some(false) {
            self.records.literals.insert(span);
            self.records.ints.extend(at.iter().map(|a| (*a, span)));
        }
    }

    /// The literal of the dict whose values have the type `t`.
    fn literal_of(&self, t: Ty) -> Option<Span> {
        if let Some(v) = self.t.lit_var(t) {
            let origins: &[Origin] = &self.t.vars[v as usize].origins;
            return origins.iter().find_map(|o| self.records.ints.get(&o.span)).copied();
        }
        let root = self.t.root(t)?;
        self.sites.iter().find(|s| s.0.2 == VALUES && self.records.literals.contains(&s.0.1) && self.t.root(s.1) == Some(root)).map(|s| s.0.1)
    }

    /// `place = value`, where the place is an entry of a dict. True: the next round knows more.
    pub(super) fn store_number(&mut self, place: &TExpr, value: Ty) -> bool {
        let TK::DictIndex(_, key) = &place.kind else { return false };
        if !self.has_records() {
            return false;
        }
        let (Some(old), Some(new)) = (self.is_float(place.ty), self.is_float(value)) else { return false };
        if old == new {
            return false;
        }
        if let Some(at) = self.literal_of(place.ty).filter(|_| new) {
            self.start_again |= self.records.known.insert(at);
            return true;
        }
        if !matches!(key.kind, TK::Str(_)) {
            return false;
        }
        let Some(json) = self.program_json() else { return false };
        let place = place.ty;
        self.make_type(place, json, key.span) && {
            self.records.used = true;
            true
        }
    }

    /// `[{"qty": 4, "price": 3}, {"qty": 2, "price": 2.5}]`: as the second one is a record, the first one is one, too.
    pub(super) fn same_record(&mut self, a: Ty, b: Ty) -> bool {
        if !self.has_records() {
            return false;
        }
        for (x, y) in [(a, b), (b, a)] {
            match (self.t.get(x), self.t.get(y)) {
                (TyK::Dict(_, v), TyK::Dict(_, w)) if self.is_json(v) && self.is_float(w) == Some(false) => {
                    if let Some(at) = self.literal_of(w) {
                        self.start_again |= self.records.known.insert(at);
                        return true;
                    }
                }
                (TyK::List(v), TyK::List(w)) | (TyK::Optional(v), TyK::Optional(w)) => return self.same_record(v, w),
                (TyK::Optional(v), _) => return self.same_record(v, y),
                _ => {}
            }
        }
        false
    }
}
