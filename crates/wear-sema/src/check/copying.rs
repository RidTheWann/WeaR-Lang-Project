//! What the module `copy` cannot say about a type itself: its parts and its subclasses.

use super::exprs::*;
use super::*;
use wear_ir::{BinOp, Builtin};
use wear_syntax::ast::Ident;

impl<'a> Checker<'a> {
    /// Values of the type never change, so a copy is the value itself.
    pub(super) fn is_lasting(&mut self, ty: Ty, seen: &mut Vec<Ty>) -> bool {
        let ty = self.concrete(ty);
        if seen.contains(&ty) {
            return true;
        }
        seen.push(ty);
        let parts = match self.t.get(ty) {
            TyK::List(_) | TyK::Dict(..) | TyK::Set(_) | TyK::Weak(_) | TyK::Step(_) => return false,
            TyK::Tuple(ts) => ts.to_vec(),
            TyK::Optional(t) => vec![t],
            TyK::Nom(d, _) => match self.d.ty(d).kind {
                TypeKind::Class => return false,
                // `bytes` keeps a list that nobody changes.
                TypeKind::Struct if self.d.scopes[0].get("bytes").and_then(|e| e.ty) == Some(d) => return true,
                TypeKind::Struct => self.fields(ty).into_iter().map(|f| f.1).collect(),
                TypeKind::Enum => self.payload_types(ty),
            },
            _ => return true,
        };
        parts.into_iter().all(|t| self.is_lasting(t, seen))
    }

    /// Is `ty` a list, set or dict of such values?
    pub(super) fn is_flat(&mut self, ty: Ty) -> bool {
        let parts = match self.t.get(ty) {
            TyK::List(t) | TyK::Set(t) => vec![t],
            TyK::Dict(k, v) => vec![k, v],
            _ => return false,
        };
        parts.into_iter().all(|t| self.is_lasting(t, &mut vec![]))
    }

    /// `__clone(x)`: a new object with the fields of `x`, whose class is its static type.
    pub(super) fn clone_object(&mut self, x: TExpr, span: Span) -> TExpr {
        let ty = self.concrete(x.ty);
        if !self.is_class(ty) {
            return x;
        }
        let (mut out, x) = self.hoist(TExpr { ty, ..x }, "x");
        let (make, new) = self.temp("new", TExpr::new(TK::New, ty, span));
        out.push(make);
        for (i, (_, t)) in self.fields(ty).into_iter().enumerate() {
            let place = |o: &TExpr| TExpr::new(TK::Field(o.clone().boxed(), i as u32), t, span);
            let mut value = place(&x);
            // The containers inside a `Counter` or `deque` are not known to the program: they belong to one object.
            let owner = self.field_decl(ty, i as u32).map(|f| f.0);
            if matches!(owner.map(|o| self.t.get(o)), Some(TyK::Nom(d, _)) if self.is_std_mod(self.d.ty(d).module)) {
                let copy = match self.t.get(t) {
                    TyK::List(_) => Some(Builtin::ListCopy),
                    TyK::Dict(..) => Some(Builtin::DictCopy),
                    TyK::Set(_) => Some(Builtin::SetCopy),
                    _ => None,
                };
                if let Some(copy) = copy {
                    value = builtin(copy, vec![value], t, span);
                }
            }
            out.push(TStmt { kind: TS::Assign(place(&new), value), span });
        }
        block(out, new)
    }

    /// `__refill(x, v)`: every field of the object gets the value of `v.copy(field)`.
    pub(super) fn refill(&mut self, x: TExpr, v: TExpr, span: Span) -> TExpr {
        let ty = self.concrete(x.ty);
        let (mut out, x) = self.hoist(TExpr { ty, ..x }, "x");
        for (i, (name, t)) in self.fields(ty).into_iter().enumerate() {
            if self.is_lasting(t, &mut vec![]) {
                continue;
            }
            let value = self.field_of(x.clone(), &Ident { name, span }, span, None);
            let value = self.copy_part(value, &v, span);
            let value = self.coerce(value, t, &Why::Value);
            let place = TExpr::new(TK::Field(x.clone().boxed(), i as u32), t, span);
            out.push(TStmt { kind: TS::Assign(place, value), span });
        }
        block(out, TExpr::new(TK::Zero, UNIT, span))
    }

    fn copy_part(&mut self, x: TExpr, v: &TExpr, span: Span) -> TExpr {
        if self.is_lasting(x.ty, &mut vec![]) { x } else { self.method_call_typed(v.clone(), "copy", vec![x], span) }
    }

    /// `__parts(x, v)`: a tuple, struct, enum or optional with `v.copy(part)` for every part; for an object
    /// `v.object(x)`, where the static type of `x` is its class.
    pub(super) fn copy_parts(&mut self, x: TExpr, v: TExpr, span: Span) -> TExpr {
        let ty = self.concrete(x.ty);
        let (mut out, x) = self.hoist(TExpr { ty, ..x }, "x");
        let (more, v) = self.hoist(v, "v");
        out.extend(more);
        let part = |kind: TK, t: Ty| TExpr::new(kind, t, span);
        let r = match self.t.get(ty) {
            TyK::Optional(t) => {
                let new = self.copy_part(unwrap(x.clone(), t, false), &v, span);
                let new = self.coerce(new, ty, &Why::Value);
                part(TK::Cond(is_none(x.clone()).boxed(), part(TK::None, ty).boxed(), new.boxed()), ty)
            }
            TyK::Tuple(ts) => {
                let parts = ts.iter().enumerate().map(|(i, t)| {
                    let p = part(TK::TupleField(x.clone().boxed(), i as u32), *t);
                    self.copy_part(p, &v, span)
                });
                let parts = parts.collect();
                part(TK::TupleLit(parts), ty)
            }
            TyK::Nom(d, _) => match self.d.ty(d).kind {
                TypeKind::Class => self.copy_by_class(x, &v, span),
                TypeKind::Struct => {
                    let mut parts = vec![];
                    for (i, (name, t)) in self.fields(ty).into_iter().enumerate() {
                        let p = match self.t.get(t) {
                            TyK::Weak(_) => part(TK::Field(x.clone().boxed(), i as u32), t),
                            _ => self.field_of(x.clone(), &Ident { name, span }, span, None),
                        };
                        parts.push(if matches!(self.t.kind_ref(t), TyK::Weak(_)) { p } else { self.copy_part(p, &v, span) });
                    }
                    part(TK::StructLit(parts), ty)
                }
                TypeKind::Enum => {
                    let mut r = x.clone();
                    let any = self.is_json(ty);
                    for i in 0..self.d.ty(d).variants.len() {
                        let types = self.variant_fields(ty, i);
                        if types.iter().all(|t| self.is_lasting(*t, &mut vec![])) {
                            continue;
                        }
                        let mut parts = vec![];
                        for (k, t) in types.into_iter().enumerate() {
                            let p = part(TK::EnumField(x.clone().boxed(), i as u32, k as u32), t);
                            parts.push(if any { self.method_call_typed(v.clone(), "inside", vec![p], span) } else { self.copy_part(p, &v, span) });
                        }
                        let tag = part(TK::EnumTag(x.clone().boxed()), INT);
                        let test = part(TK::Binary(BinOp::Eq, tag.boxed(), int_lit(i as i128, span).boxed()), BOOL);
                        r = part(TK::Cond(test.boxed(), part(TK::EnumLit(i as u32, parts), ty).boxed(), r.boxed()), ty);
                    }
                    r
                }
            },
            _ => {
                let shown = self.show(ty);
                self.err(span, format!("a value of type `{shown}` cannot be copied"), format!("nilai bertipe `{shown}` tidak bisa disalin"));
                TExpr::error(span)
            }
        };
        block(out, r)
    }

    /// An object or a set in a value of any kind; functions are not copied.
    fn copy_held(&mut self, x: TExpr, v: &TExpr, span: Span) -> TExpr {
        let ty = x.ty;
        let mut r = x.clone();
        for t in self.held() {
            let Some(owner) = self.held_type(t) else { continue };
            let sub = TExpr::new(TK::Downcast(x.clone().boxed()), owner, span);
            let new = self.method_call_typed(v.clone(), "held", vec![sub], span);
            let new = self.coerce(new, ty, &Why::Value);
            let test = TExpr::new(TK::IsInstance(x.clone().boxed(), owner), BOOL, span);
            r = TExpr::new(TK::Cond(test.boxed(), new.boxed(), r.boxed()), ty, span);
        }
        r
    }

    fn copy_by_class(&mut self, x: TExpr, v: &TExpr, span: Span) -> TExpr {
        let ty = self.t.zonk(x.ty);
        if self.json_entry("_Thing").and_then(|e| e.ty).is_some_and(|t| matches!(self.t.kind_ref(ty), &TyK::Nom(d, _) if d == t)) {
            return self.copy_held(x, v, span);
        }
        // The classes nearest to `ty` come first in the list and are asked last.
        let below = self.classes_below(ty);
        let mut r = self.method_call_typed(v.clone(), "object", vec![x.clone()], span);
        for t in below {
            let new = if self.has_objects(t) {
                let sub = TExpr::new(TK::Downcast(x.clone().boxed()), t, span);
                let new = self.method_call_typed(v.clone(), "object", vec![sub], span);
                self.coerce(new, ty, &Why::Value)
            } else {
                let text = format!("cannot copy a {}: the types of its fields are not known", self.show(t));
                self.coerce(builtin(Builtin::Panic, vec![str_lit(&text, span)], NEVER, span), ty, &Why::Value)
            };
            let test = TExpr::new(TK::IsInstance(x.clone().boxed(), t), BOOL, span);
            r = TExpr::new(TK::Cond(test.boxed(), new.boxed(), r.boxed()), ty, span);
        }
        r
    }
}
