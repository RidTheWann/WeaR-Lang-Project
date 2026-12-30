//! Longer advice for programs that are fine in Python but mean something else here.

use super::*;
use wear_ir::BinOp;
use wear_syntax::ast::ExprKind;

/// What stops a program instead of raising an error.
#[derive(Clone, Copy, PartialEq)]
enum Stop {
    Key,
    Index,
    Zero,
}

impl Stop {
    fn reason(self) -> (&'static str, &'static str) {
        match self {
            Stop::Key => ("a missing key stops the program", "kunci yang tidak ada menghentikan program"),
            Stop::Index => ("an index out of range stops the program", "indeks di luar batas menghentikan program"),
            Stop::Zero => ("`div` and `%` by zero stop the program, and `/` gives inf", "`div` dan `%` dengan nol menghentikan program, dan `/` memberi inf"),
        }
    }

    fn help(self) -> (&'static str, &'static str) {
        match self {
            Stop::Key => (
                "test `if k in d` first, or use `d.get(k)`, which gives none, or `d.get(k, default)`",
                "periksa dulu dengan `if k in d`, atau pakai `d.get(k)` yang memberi none, atau `d.get(k, nilai_lain)`",
            ),
            Stop::Index => (
                "compare the index with the length first, for example `if i < len(xs)`",
                "bandingkan dulu indeks dengan panjangnya, misalnya `if i < len(xs)`",
            ),
            Stop::Zero => ("test the divisor first, for example `if b != 0`", "periksa dulu pembaginya, misalnya `if b != 0`"),
        }
    }
}

impl<'a> Checker<'a> {
    fn class_named(&self, t: Ty, name: &str) -> bool {
        matches!(self.t.kind_ref(t), TyK::Nom(d, _) if self.d.scopes[0].get(name).and_then(|e| e.ty) == Some(*d))
    }

    /// Python raises errors for wrong indices, missing keys and divisions by zero. Here they are
    /// panics, so an `except` for them never runs unless some code raises the error itself.
    pub(super) fn check_except(&mut self, types: &[Ty], body: &TBlock, span: Span) {
        let mut stops = vec![];
        let mut raises = false;
        body.iter().for_each(|s| self.stops_in_stmt(s, &mut stops, &mut raises));
        for t in types {
            let own = [("KeyError", Stop::Key), ("IndexError", Stop::Index), ("ZeroDivisionError", Stop::Zero)];
            match own.into_iter().find(|(n, _)| self.class_named(*t, n)) {
                Some((_, s)) if !raises => self.never_runs(span, s, *t),
                Some((_, s)) => self.excepts.push((span, s as u8, *t)),
                None if raises => {}
                None => {
                    if let (Some(s), true) = (stops.first(), self.class_named(*t, "Error")) {
                        self.never_runs(span, *s, *t);
                    }
                }
            }
        }
    }

    fn never_runs(&mut self, span: Span, s: Stop, t: Ty) {
        let ((en, id), (help_en, help_id)) = (s.reason(), s.help());
        let shown = self.show(t);
        self.diag(
            Diag::warning(
                span,
                format!("this `except` never runs: {en}, no `{shown}` is raised"),
                format!("`except` ini tidak pernah berjalan: {id}, tidak ada `{shown}`"),
            )
            .help(help_en, help_id),
        );
    }

    /// At the end of the program: is there code that raises the errors?
    pub(super) fn report_excepts(&mut self) {
        for (span, s, t) in std::mem::take(&mut self.excepts) {
            let mut made = vec![];
            for i in &self.insts {
                if let InstKind::Ctor { class, .. } = i.kind {
                    made.push(class);
                }
            }
            if !made.into_iter().any(|c| self.is_subtype(c, t)) {
                let s = [Stop::Key, Stop::Index, Stop::Zero][s as usize];
                self.never_runs(span, s, t);
            }
        }
    }

    fn stops_in_stmt(&self, s: &TStmt, stops: &mut Vec<Stop>, raises: &mut bool) {
        *raises |= matches!(s.kind, TS::Raise(_));
        let (mut parts, mut blocks) = (vec![], vec![]);
        walk_stmt(s, &mut |x| parts.push(x), &mut |b| blocks.push(b));
        parts.into_iter().for_each(|x| self.stops_in(x, stops, raises));
        blocks.into_iter().flatten().for_each(|s| self.stops_in_stmt(s, stops, raises));
    }

    fn stops_in(&self, e: &TExpr, stops: &mut Vec<Stop>, raises: &mut bool) {
        let (mut parts, mut stmts) = (vec![], vec![]);
        walk_expr(e, &mut |x| parts.push(x), &mut |s| stmts.push(s));
        parts.into_iter().for_each(|x| self.stops_in(x, stops, raises));
        stmts.into_iter().for_each(|s| self.stops_in_stmt(s, stops, raises));
        match &e.kind {
            TK::Call(..) | TK::CallMethod(..) | TK::CallClosure(..) | TK::CallExtern(..) | TK::Error => *raises = true,
            TK::ToStr(x) | TK::Repr(x) | TK::Hash(x) | TK::Cmp(_, x, _) => *raises |= self.may_run_code(x.ty, 0),
            TK::DictIndex(..) => stops.push(Stop::Key),
            TK::Index(..) => stops.push(Stop::Index),
            TK::Binary(BinOp::Div | BinOp::FloorDiv | BinOp::Mod, ..) => stops.push(Stop::Zero),
            _ => {}
        }
    }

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
            if !word || self.t.has_error(ty) || self.t.has_vars(ty) || self.t.get(ty) == TyK::NoneT {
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
