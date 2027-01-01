//! A list or dict that gets into a `Json` under one name and is changed under another one, see `aliases.rs`.

use super::*;
use crate::aliases::Aliases;
use crate::ways::Key;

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
        let mut elems = vec![];
        self.plain_elements_in(ty, &mut elems);
        if elems.is_empty() {
            self.copies.remove(&e.span);
            return false;
        }
        let placed = self.placed.contains(&e.span);
        if !placed && !self.is_changed_later(e.span) {
            if self.aliases().placed.contains_key(&e.span) {
                self.copied.push(e.span);
            }
            return false;
        }
        self.may_share |= !placed;
        if if placed { self.share_placed } else { self.share } {
            if elems.iter().all(|t| self.make_type(*t, json, e.span)) {
                self.copies.remove(&e.span);
                return true;
            }
            // `def log(data): history.append({"data": data})`: the caller has made the list.
            elems.iter().for_each(|t| self.ask_caller(json, *t));
        }
        let shown = self.show(ty);
        self.copies.entry(e.span).or_insert_with(|| {
            Diag::warning(
                e.span,
                format!("this `{shown}` is copied into a value of the type `Json`: what happens to it later is not seen there"),
                format!("`{shown}` ini disalin ke nilai bertipe `Json`: perubahan sesudahnya tidak terlihat di sana"),
            )
            .help("change it before this line", "ubahlah sebelum baris ini")
        });
        false
    }

    /// The types of the elements that are no `Json` yet, of a list, set or dict or of those in a tuple.
    fn plain_elements_in(&mut self, ty: Ty, out: &mut Vec<Ty>) {
        let elem = match self.t.get(ty) {
            TyK::List(t) | TyK::Set(t) => t,
            TyK::Dict(k, t) if self.t.open_var(k).is_none() => t,
            TyK::Optional(t) => return self.plain_elements_in(t, out),
            TyK::Tuple(ts) => return ts.iter().for_each(|t| self.plain_elements_in(*t, out)),
            _ => return,
        };
        if !self.is_json(elem) && self.can_be_any(elem) {
            out.push(elem);
        }
    }

    /// `seen = {}` gets into a `Json` before anything is known about its keys: only those that it gets later say how.
    pub(super) fn waits_for_keys(&mut self, e: &TExpr, to: Ty) -> bool {
        let TyK::Dict(k, _) = self.t.get(e.ty) else { return false };
        self.t.open_var(k).is_some() && self.is_json(to) && self.is_changed_later(e.span) && self.put_off(k, e.span)
    }

    fn is_changed_later(&mut self, at: Span) -> bool {
        self.aliases().changed_later.contains(&at)
    }

    fn aliases(&mut self) -> Rc<Aliases> {
        let loaded = self.loaded;
        let find = || Rc::new(crate::aliases::find(loaded.mods.iter().filter(|m| !m.is_std).map(|m| &m.ast.body)));
        self.aliases.get_or_insert_with(find).clone()
    }

    /// `player["inv"]["potion"] -= 1`: the value of `o`, here `player["inv"]`, changes. Or its identity matters.
    pub(super) fn changes_inside(&mut self, o: &TExpr) {
        if !self.is_json(o.ty) || self.strict || self.cxr().env.is_std {
            return;
        }
        let keys = self.aliases().ways.get(&o.span).cloned().unwrap_or_else(|| vec![Key::Any]);
        for k in keys {
            if !self.inner_changes.contains(&k) {
                self.inner_changes.push(k);
            }
        }
    }

    /// The copies that are noticed: what was put under the key `"inv"` changes under such a key.
    pub fn unshared(&mut self) -> HashSet<Span> {
        if self.copied.is_empty() || self.inner_changes.is_empty() {
            return HashSet::new();
        }
        let aliases = self.aliases();
        let noticed = |at: &&Span| aliases.placed.get(at).is_some_and(|place| self.inner_changes.iter().any(|k| k.may_be(place)));
        self.copied.iter().filter(noticed).copied().collect()
    }
}
