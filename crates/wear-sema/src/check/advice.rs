//! Longer advice for programs that are fine in Python but mean something else here.

use super::*;
use wear_syntax::ast::ExprKind;

impl<'a> Checker<'a> {
    /// `{"name": "A", "age": 3}` describes one thing with different properties: that is a struct.
    pub(super) fn struct_for(&mut self, kvs: &'a [(Option<ast::Expr>, ast::Expr)]) -> Option<(String, String)> {
        let mut fields = vec![];
        let mut values = vec![];
        for (k, v) in kvs {
            let ExprKind::Str(name) = &k.as_ref()?.kind else { return None };
            let word = name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_alphanumeric() || c == '_');
            let n = self.cxr().diags.len();
            let ty = self.value(v, None).ty;
            let ty = self.settle(ty);
            self.cx().diags.truncate(n);
            if !word || self.t.has_error(ty) || self.t.has_vars(ty) || *self.t.kind_ref(ty) == TyK::NoneT {
                return None;
            }
            fields.push(format!("{name}: {}", self.show(ty)));
            values.push(match &v.kind {
                ExprKind::Str(s) => format!("{s:?}"),
                ExprKind::Int(i) => i.to_string(),
                ExprKind::Float(f) => format!("{f:?}"),
                ExprKind::Bool(b) => b.to_string(),
                _ => "...".into(),
            });
        }
        (fields.len() <= 8).then(|| (fields.join("; "), values.join(", ")))
    }
}
