//! Types in the line of classes above a class, see `linear`: a link stands for the class it was made from.

use super::*;

impl<'a> Checker<'a> {
    pub(super) fn d_of(&self, t: Ty) -> Option<DeclId> {
        if let TyK::Nom(d, _) = self.t.kind_ref(t) { Some(*d) } else { None }
    }

    /// The type of an object whose line has this type: the class that a link was made for.
    pub fn visible(&mut self, t: Ty) -> Ty {
        let TyK::Nom(d, args) = self.t.get(t) else { return t };
        let Some(l) = self.d.ty(d).link else { return t };
        let own = self.d.ty(l.of).generics.len();
        self.t.mk(TyK::Nom(l.class, args[own..].to_vec().into()))
    }

    /// The class that a link stands for.
    pub fn real_type(&mut self, t: Ty) -> Ty {
        let TyK::Nom(d, args) = self.t.get(t) else { return t };
        let Some(l) = self.d.ty(d).link else { return t };
        let own = self.d.ty(l.of).generics.len();
        self.t.mk(TyK::Nom(l.of, args[..own].to_vec().into()))
    }

    /// Everything that the class is a subtype of: itself, the classes above it, and those that links among them stand for.
    pub fn types_above(&mut self, class: Ty) -> Vec<Ty> {
        let mut all = vec![];
        let mut at = Some(class);
        while let Some(c) = at {
            let c = self.t.zonk(c);
            all.push(c);
            all.extend(Some(self.real_type(c)).filter(|real| *real != c));
            at = self.base_type(c);
        }
        all
    }

    /// The type that `d`, or the link that stands for it, has in the line of `class`.
    pub fn in_line(&mut self, class: Ty, d: DeclId) -> Option<Ty> {
        let mut at = class;
        loop {
            let &TyK::Nom(c, _) = self.t.kind_ref(at) else { return None };
            if c == d || self.d.real(c) == d {
                return Some(at);
            }
            at = self.base_type(at)?;
        }
    }

    /// What a test for `target` finds out about an object of type `ty` when neither class inherits from the
    /// other: the class that inherits from both, or `target` if there are several.
    pub fn sideways(&mut self, ty: Ty, target: Ty) -> Option<Ty> {
        let (TyK::Nom(a, _), TyK::Nom(b, _)) = (self.t.get(ty), self.t.get(target)) else { return None };
        if !self.is_class(ty) || !self.is_class(target) || self.d.is_a(a, b) || self.d.is_a(b, a) {
            return None;
        }
        match self.d.below_both(a, b)[..] {
            [] => None,
            [one] if self.d.ty(one).generics.is_empty() => Some(self.t.mk(TyK::Nom(one, Rc::from([])))),
            _ => Some(target),
        }
    }

    /// Types of all classes above, as the program names them.
    fn above(&mut self, d: DeclId, args: &[Ty], out: &mut Vec<(DeclId, Ty)>) {
        let t = self.d.ty(d);
        let (module, direct) = (t.module, t.direct.clone());
        let env: Vec<(Name, Ty)> = t.generics.iter().cloned().zip(args.iter().copied()).collect();
        for (b, te) in direct {
            if out.iter().any(|x| x.0 == b) {
                continue;
            }
            let ty = self.lower_type_in(te, module, &env);
            if self.t.oversized(ty) {
                continue;
            }
            out.push((b, ty));
            if let TyK::Nom(_, args) = self.t.get(ty) {
                self.above(b, &args, out);
            }
        }
    }

    /// The type of `next`, the class above `d` in the line that a class with several base classes has.
    pub(super) fn next_in_line(&mut self, d: DeclId, args: &[Ty], next: DeclId) -> Ty {
        let (class, rest) = match self.d.ty(d).link {
            Some(l) => (l.class, &args[self.d.ty(l.of).generics.len()..]),
            None => (d, args),
        };
        let mut types = vec![];
        self.above(class, rest, &mut types);
        let real = self.d.real(next);
        let Some(ty) = types.iter().find(|t| t.0 == real).map(|t| t.1) else { return ERROR };
        match (self.t.get(ty), next == real) {
            (TyK::Nom(_, own), false) => {
                let all: Vec<Ty> = own.iter().chain(rest).copied().collect();
                self.t.mk(TyK::Nom(next, all.into()))
            }
            _ => ty,
        }
    }

    /// A field that several base classes have is one field, with one type.
    pub(super) fn same_fields(&mut self, class: Ty) {
        let TyK::Nom(d, args) = self.t.get(class) else { return };
        let mut above = vec![];
        self.above(d, &args, &mut above);
        let own = self.fields(class);
        for (_, base) in above {
            for (name, t) in self.fields(base) {
                let Some(have) = own.iter().find(|f| f.0 == name).map(|f| f.1) else { continue };
                if self.t.unify(have, t) || self.t.has_error(have) || self.t.has_error(t) {
                    continue;
                }
                let (c, span) = (self.d.ty(d).name.clone(), self.d.ty(d).span);
                let (b, have, t) = (self.show(base), self.show(have), self.show(t));
                self.diag(
                    Diag::error(
                        span,
                        format!("the base classes of `{c}` have a field `{name}` of different types: it is `{t}` in `{b}`, and `{have}` in another one"),
                        format!("kelas-kelas induk `{c}` punya atribut `{name}` dengan tipe berbeda: `{t}` di `{b}`, dan `{have}` di kelas lain"),
                    )
                    .help("give one of the fields another name", "beri salah satu atribut nama lain"),
                );
            }
        }
    }
}
