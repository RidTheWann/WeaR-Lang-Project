//! A list or dict that gets into a `Json` under one name and is changed under another one, see `aliases.rs`.

use super::*;

impl<'a> Checker<'a> {
    /// `e` gets into a place for values of any kind. True if its elements have got that type, too: now both are one list.
    pub(super) fn shares(&mut self, e: &TExpr, to: Ty) -> bool {
        let json = match self.t.get(to) {
            TyK::Optional(t) => t,
            _ => to,
        };
        if !self.is_json(json) || self.strict || self.cxr().env.is_std || !matches!(e.kind, TK::Var(_) | TK::Global(_) | TK::Field(..)) {
            return false;
        }
        let ty = self.concrete(e.ty);
        let elem = match self.t.get(ty) {
            TyK::List(t) | TyK::Set(t) => t,
            TyK::Dict(k, t) if self.t.open_var(k).is_none() => t,
            _ => return false,
        };
        if self.is_json(elem) || !self.can_be_any(elem) || !self.is_changed_later(e.span) {
            return false;
        }
        self.may_share = true;
        if self.share && self.make_type(elem, json, e.span) {
            return true;
        }
        let shown = self.show(ty);
        self.mixtures.entry(e.span).or_insert_with(|| {
            Diag::warning(
                e.span,
                format!("this `{shown}` is copied into a value of the type `Json`: what happens to it later is not seen there"),
                format!("`{shown}` ini disalin ke nilai bertipe `Json`: perubahan sesudahnya tidak terlihat di sana"),
            )
            .help("change it before this line", "ubahlah sebelum baris ini")
        });
        false
    }

    /// `seen = {}` gets into a `Json` before anything is known about its keys: only those that it gets later say how.
    pub(super) fn waits_for_keys(&mut self, e: &TExpr, to: Ty) -> bool {
        let TyK::Dict(k, _) = self.t.get(e.ty) else { return false };
        self.t.open_var(k).is_some() && self.is_json(to) && self.is_changed_later(e.span) && self.put_off(k, e.span)
    }

    fn is_changed_later(&mut self, at: Span) -> bool {
        let loaded = self.loaded;
        let found = self.changed_later.get_or_insert_with(|| {
            crate::aliases::changed_later(loaded.mods.iter().filter(|m| !m.is_std).map(|m| &m.ast.body))
        });
        found.contains(&at)
    }
}
