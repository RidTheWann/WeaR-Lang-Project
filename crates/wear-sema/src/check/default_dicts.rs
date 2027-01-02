//! A `defaultdict` where a `dict` is written:
//!
//! ```text
//! def bump(counts: dict[str, int], k: str): counts[k] += 1
//! bump(defaultdict(int), "a")
//! ```
//!
//! As a plain dict it would lose its default. So the program is checked once more, and this time the annotation
//! `dict[str, int]` of `counts` stands for a `defaultdict`. A plain dict that gets there too becomes one without a
//! default, see `defaultdict.__from__`.

use super::*;
use ast::{TypeExpr, TypeExprKind};

impl<'a> Checker<'a> {
    /// A value of the type `ty` gets to a place with the annotation `te`, whose type is `to`.
    pub(super) fn keeps_default(&mut self, ty: Ty, to: Ty, te: Option<&TypeExpr>) {
        let (Some(te), Some(class)) = (te, self.default_dict) else { return };
        self.look_for_defaults(ty, to, te, class);
    }

    fn look_for_defaults(&mut self, ty: Ty, to: Ty, te: &TypeExpr, class: DeclId) {
        let (from, to) = (self.t.get(ty), self.t.get(to));
        let (TypeExprKind::Name { args, .. }, false) = (&te.kind, matches!(to, TyK::Optional(_))) else {
            let (TyK::Optional(b), TypeExprKind::Optional(te)) = (to, &te.kind) else { return };
            let a = if let TyK::Optional(a) = from { a } else { ty };
            return self.look_for_defaults(a, b, te, class);
        };
        let pairs = match (from, to) {
            (TyK::Nom(d, parts), TyK::Dict(k, v)) if d == class => {
                self.defaults_at.push(te.span);
                vec![(parts[0], k), (parts[1], v)]
            }
            (TyK::Dict(a, b), TyK::Dict(k, v)) => vec![(a, k), (b, v)],
            (TyK::List(a), TyK::List(b)) => vec![(a, b)],
            (TyK::Nom(d, a), TyK::Nom(e, b)) if d == e => a.iter().copied().zip(b.iter().copied()).collect(),
            _ => return,
        };
        for ((a, b), te) in pairs.into_iter().zip(args) {
            self.look_for_defaults(a, b, te, class);
        }
    }

    /// The same for the field number `index` of `class`.
    pub(super) fn field_keeps_default(&mut self, ty: Ty, class: Ty, index: u32) {
        let Some((owner, own)) = self.field_decl(class, index).filter(|_| self.default_dict.is_some()) else { return };
        let &TyK::Nom(d, _) = self.t.kind_ref(owner) else { return };
        let te = self.d.ty(d).fields.get(own).and_then(|f| f.ty);
        let Some(to) = self.fields(class).get(index as usize).map(|f| f.1) else { return };
        self.keeps_default(ty, to, te);
    }

    /// The annotation of a result, if it may matter here.
    pub(super) fn written_result(&self, te: Option<&TypeExpr>) -> Option<Rc<TypeExpr>> {
        te.filter(|_| self.default_dict.is_some()).map(|t| Rc::new(t.clone()))
    }

    /// What the annotation at `at` means, if its type is `t` otherwise.
    pub(super) fn with_default(&mut self, t: Ty, at: Span) -> Ty {
        match (self.t.get(t), self.default_dict.filter(|_| self.is_placed(at))) {
            (TyK::Dict(k, v), Some(d)) => self.t.mk(TyK::Nom(d, Rc::from([k, v]))),
            _ => t,
        }
    }
}

/// The class behind `defaultdict`, if the program uses `collections`.
pub(super) fn class_of(loaded: &Loaded, d: &Decls) -> Option<DeclId> {
    let is = |t: &crate::decls::TypeDecl| &*t.name == "defaultdict" && loaded.mods[t.module.0 as usize].is_std;
    d.types.iter().position(is).map(|i| DeclId(i as u32))
}
