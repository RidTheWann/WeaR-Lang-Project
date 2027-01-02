//! `asdict(s)`, `astuple(s)` and `replace(s, name="n")` with `s: Shape`, where the object may be a `Circle`: the fields
//! are those of the class that it has.

use super::calls::CallArg;
use super::*;

impl<'a> Checker<'a> {
    /// The class `ty` or one below it is a data class.
    pub(super) fn may_be_data(&mut self, ty: Ty) -> bool {
        if self.find_method(ty, "__is_data", Some(0)).is_some() {
            return true;
        }
        self.is_class(ty) && self.classes_below(ty).into_iter().any(|t| self.find_method(t, "__is_data", Some(0)).is_some() && self.may_have_objects(t))
    }

    /// The type of `x` with the classes below it, a class before those below it: all with another set of fields than
    /// the one above, or `all` of them.
    pub(super) fn data_kinds(&mut self, ty: Ty, all: bool) -> Vec<Ty> {
        if !self.is_class(ty) {
            return vec![ty];
        }
        let mut out = vec![ty];
        for class in self.classes_below(ty) {
            let above = out.iter().rev().copied().find(|t| self.is_subtype(class, *t)).unwrap_or(ty);
            let is_data = |s: &mut Self, t| s.find_method(t, "__is_data", Some(0)).is_some();
            let differs = all || is_data(self, class) != is_data(self, above) || self.data_fields(class) != self.data_fields(above);
            if differs && self.may_have_objects(class) {
                out.push(class);
            }
        }
        out
    }

    /// What `make` gives for the class that `x` has. It gets the type that the values need: `mixed` if they differ
    /// between the classes.
    pub(super) fn by_data_class(
        &mut self,
        x: TExpr,
        func: &str,
        all: bool,
        span: Span,
        mut make: impl FnMut(&mut Self, TExpr, Option<Ty>) -> TExpr,
    ) -> TExpr {
        let kinds = self.data_kinds(x.ty, all);
        if kinds.len() == 1 && self.find_method(x.ty, "__is_data", Some(0)).is_some() {
            return make(self, x, None);
        }
        let as_kind = |x: &TExpr, t: Ty| if t == x.ty { x.clone() } else { TExpr::new(TK::Downcast(x.clone().boxed()), t, span) };
        let before = self.moment();
        let mut mixed = None;
        loop {
            let mut made = vec![];
            for t in &kinds {
                let r = match self.find_method(*t, "__is_data", Some(0)) {
                    Some(_) => make(self, as_kind(&x, *t), mixed),
                    None => self.raise_type(&format!("{func}() should be called on dataclass instances"), span),
                };
                made.push((*t, r));
            }
            let mut types: Vec<Ty> = made.iter().map(|m| self.concrete(m.1.ty)).collect();
            types.retain(|t| !matches!(self.t.kind_ref(*t), TyK::Never));
            types.dedup();
            if types.len() > 1 && mixed.is_none() && !all {
                mixed = self.mixed_type();
                if mixed.is_some() {
                    self.go_back(&before);
                    continue;
                }
            }
            let (_, base) = made.remove(0);
            return self.choose_by_class(vec![], x, made, base, span);
        }
    }

    /// `replace(s, r=2)`, where only some classes have `r`: Python's error for the others.
    pub(super) fn no_such_field(&mut self, x: &TExpr, args: &[CallArg<'a>]) -> Option<String> {
        let known: Vec<Name> = match self.find_method(x.ty, "__init__", None) {
            Some((f, _)) => self.d.func(f).def.params.iter().skip(1).map(|p| p.name.name.clone()).collect(),
            None => self.data_fields(x.ty).into_iter().map(|f| f.0).collect(),
        };
        let wrong = args.iter().filter_map(|a| a.name).find(|n| !known.contains(&n.name))?;
        Some(format!("{}.__init__() got an unexpected keyword argument '{}'", self.python_name(x.ty), wrong.name))
    }
}
