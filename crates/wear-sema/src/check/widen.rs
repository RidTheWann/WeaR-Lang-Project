//! Types that turn out to be too narrow.
//!
//! `shapes = []` becomes a list of circles with `shapes.append(Circle(1))`, and
//! `shapes.append(Square(2))` then shows that it was meant to be a list of shapes. The type that
//! the place creates (`late::Site`) is made wider, and the code that has seen the narrow one is
//! checked again.

use super::infer::Why;
use super::*;

/// Passes over the whole program; more than any sane program needs.
const MAX_PASSES: u32 = 24;

impl<'a> Checker<'a> {
    /// The type comes from a place without a declared type.
    pub(super) fn is_inferred(&self, t: Ty) -> bool {
        self.t.root(t).is_some_and(|r| self.sites.iter().any(|s| self.t.mentions(s.1, r)))
    }

    /// A value of type `from` does not fit where `to` is expected. True when `to` comes from a
    /// place without a declared type and can be one that both fit.
    pub(super) fn widen(&mut self, from: Ty, to: Ty, why: &Why, span: Span) -> bool {
        // A plain variable does not become a float or optional because of a later value.
        let any = match why {
            Why::Field(_) | Why::Element | Why::Arg { .. } => true,
            Why::Assign(_) | Why::Return(_) | Why::Part => false,
            Why::Value | Why::Index => return false,
        };
        match (self.t.get(from), self.t.get(to)) {
            (TyK::Error | TyK::Never | TyK::Unit, _) | (TyK::NoneT, TyK::Optional(_)) => return false,
            (TyK::NoneT | TyK::Optional(_), k) if !any && !matches!(k, TyK::Optional(_)) => return false,
            (TyK::Optional(a), TyK::Optional(b)) => return self.widen(a, b, why, span),
            (_, TyK::Optional(b)) => return self.widen(from, b, why, span),
            (TyK::Int(_) | TyK::Float(_), TyK::Int(_) | TyK::Float(_)) if !any => return false,
            _ => {}
        }
        let Some(root) = self.t.root(to) else { return false };
        let old = match self.t.lit_var(to) {
            Some(v) => {
                let origins = self.t.vars[v as usize].origins.clone();
                self.t.literal_type(origins)
            }
            None => self.t.shallow(to),
        };
        let Some(first) = self.sites.iter().position(|s| self.t.mentions(s.1, root)) else { return false };
        let Some(new) = self.join_types(old, from) else { return false };
        if self.t.shallow(new) == self.t.shallow(old) || self.is_hopeless(span) || self.pass > MAX_PASSES {
            return false;
        }
        self.t.rebind(root, new);
        for i in first..self.sites.len() {
            let (site, ty) = self.sites[i];
            if self.t.mentions(ty, root) {
                if let Some(k) = self.learned(ty) {
                    self.widened.insert(site, k.clone());
                    self.hints.insert(site, k);
                }
            }
        }
        match self.ctxs.iter().rposition(|c| c.first_site <= first) {
            Some(c) => self.again_from(c, span),
            // The code that created it is done: everything starts again.
            None => self.start_again = true,
        }
        true
    }
}
