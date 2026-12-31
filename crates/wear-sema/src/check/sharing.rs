//! `d = {"x": xs, "n": "s"}` and `xs.append(3)` behind it: a list or dict of plain values is copied when it is put
//! into a `Json`, one of `Json` is not. So a list that still changes behind that place gets elements of any kind,
//! and the program sees the changes on both sides, as in Python.

use super::*;
use wear_syntax::ast::{Expr, ExprKind, LambdaBody, StmtKind};

/// Methods that change the list or dict itself.
const CHANGES: [&str; 11] = ["append", "extend", "insert", "remove", "pop", "clear", "sort", "reverse", "update", "setdefault", "popitem"];

/// What happens to a name in a piece of code.
#[derive(Clone, Copy, PartialEq)]
enum Fate {
    /// The list it stands for changes.
    Changed,
    /// It gets another value first, or the function ends.
    Over,
    Open,
}

/// The expression means the list: a variable, or a field of that name.
struct Place<'n> {
    name: &'n str,
    field: bool,
}

impl Place<'_> {
    fn is(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Name(n) => !self.field && **n == *self.name,
            ExprKind::Attr { name, .. } => self.field && *name.name == *self.name,
            _ => false,
        }
    }

    fn part(&self, e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Index { obj, .. } | ExprKind::Slice { obj, .. } if self.is(obj))
    }

    /// `xs.append(1)` somewhere in the expression.
    fn changed_in(&self, e: &Expr) -> bool {
        let here = match &e.kind {
            ExprKind::Call { callee, .. } => {
                matches!(&callee.kind, ExprKind::Attr { obj, name, .. } if CHANGES.contains(&&*name.name) && self.is(obj))
            }
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => self.changed_anywhere(b),
            _ => false,
        };
        let mut found = here;
        scan::each_child(e, &mut |c| found = found || self.changed_in(c));
        found
    }

    fn after(&self, b: &[ast::Stmt]) -> Fate {
        b.iter().map(|s| self.fate(s)).find(|f| *f != Fate::Open).unwrap_or(Fate::Open)
    }

    fn fate(&self, s: &ast::Stmt) -> Fate {
        if scan::stmt_exprs(s).into_iter().any(|e| self.changed_in(e)) {
            return Fate::Changed;
        }
        let blocks = || scan::child_blocks(s).into_iter().map(|b| self.after(b)).collect::<Vec<_>>();
        match &s.kind {
            StmtKind::Assign { targets, .. } if targets.iter().any(|t| self.part(t)) => Fate::Changed,
            StmtKind::Assign { targets, .. } if targets.iter().any(|t| self.is(t)) => Fate::Over,
            StmtKind::Decl { target, .. } if self.is(target) => Fate::Over,
            StmtKind::AugAssign { target, .. } if self.is(target) || self.part(target) => Fate::Changed,
            StmtKind::Del(e) if self.part(e) => Fate::Changed,
            StmtKind::Return(_) | StmtKind::Raise(..) => Fate::Over,
            StmtKind::If { orelse, .. } => {
                let all = blocks();
                match all.contains(&Fate::Changed) {
                    true => Fate::Changed,
                    false if orelse.is_some() && all.iter().all(|f| *f == Fate::Over) => Fate::Over,
                    false => Fate::Open,
                }
            }
            _ if blocks().contains(&Fate::Changed) => Fate::Changed,
            _ => Fate::Open,
        }
    }

    /// In any order, for code that runs at another time.
    fn changed_anywhere(&self, b: &ast::Block) -> bool {
        b.iter().any(|s| {
            self.fate(s) == Fate::Changed || self.in_functions(s) || scan::child_blocks(s).into_iter().any(|b| self.changed_anywhere(b))
        })
    }

    /// The functions and methods that the statement defines change it.
    fn in_functions(&self, s: &ast::Stmt) -> bool {
        let body = |f: &ast::FuncDef| {
            let mut own = f.params.iter().any(|p| *p.name.name == *self.name);
            if !own && !self.field {
                let locals = scan::plain_locals(&f.body, &[], false);
                let mut shared = vec![];
                scan::declared_globals(&f.body, &mut shared);
                own = locals.contains_key(self.name) && !shared.iter().any(|n| *n.name == *self.name);
            }
            (self.field || !own) && self.changed_anywhere(&f.body)
        };
        match &s.kind {
            StmtKind::Func(f) => body(f),
            StmtKind::Class(c) => c.methods.iter().any(|m| body(m)),
            StmtKind::Enum(c) => c.methods.iter().any(|m| body(m)),
            StmtKind::Extend(c) => c.methods.iter().any(|m| body(m)),
            _ => false,
        }
    }

    /// What becomes of it behind the place `at`; `None` if that is not in the block.
    fn behind(&self, b: &ast::Block, at: Span) -> Option<Fate> {
        let has = |s: Span| s.lo <= at.lo && at.hi <= s.hi;
        for (i, s) in b.iter().enumerate() {
            let inside = scan::child_blocks(s).into_iter().find_map(|b| self.behind(b, at));
            let is_loop = matches!(s.kind, StmtKind::While { .. } | StmtKind::For { .. });
            let mut fate = match inside {
                Some(f) => f,
                None if !scan::stmt_exprs(s).into_iter().any(|e| has(e.span)) => continue,
                None if matches!(&s.kind, StmtKind::Assign { targets, .. } if targets.iter().any(|t| self.is(t))) => Fate::Over,
                None => Fate::Open,
            };
            if is_loop && fate == Fate::Open {
                // The next round.
                fate = match scan::child_blocks(s).first().map(|b| self.after(b)) {
                    Some(Fate::Changed) => Fate::Changed,
                    _ => Fate::Open,
                };
            }
            return Some(if fate == Fate::Open { self.after(&b[i + 1..]) } else { fate });
        }
        None
    }
}

/// The value at the place `at` gets into something that the statement stores: `d = {"x": xs}`, `rows.append(xs)`.
/// `json.dumps(xs)` and `xs == j` only look at it. `field`: a variable is not enough.
fn is_stored(b: &ast::Block, at: Span, field: bool) -> bool {
    fn within(e: &Expr, at: Span) -> bool {
        if e.span == at {
            return true;
        }
        let mut parts = vec![];
        match &e.kind {
            ExprKind::Call { callee, args } => match &callee.kind {
                ExprKind::Attr { name, .. } if CHANGES.contains(&&*name.name) => parts.extend(args.iter().map(|a| &a.value)),
                _ => return false,
            },
            ExprKind::List(_) | ExprKind::Tuple(_) | ExprKind::Dict(_) | ExprKind::Cond { .. } | ExprKind::Or(..) | ExprKind::And(..) => {
                scan::each_child(e, &mut |c| parts.push(c))
            }
            _ => return false,
        }
        parts.into_iter().any(|e| within(e, at))
    }
    b.iter().any(|s| {
        let far = |t: &Expr| !field || !matches!(t.kind, ExprKind::Name(_));
        match &s.kind {
            StmtKind::Assign { targets, value } => targets.iter().any(far) && within(value, at),
            StmtKind::Decl { target, value: Some(value), .. } => far(target) && within(value, at),
            StmtKind::AugAssign { target, value, .. } => far(target) && within(value, at),
            StmtKind::Expr(e) => within(e, at),
            _ => scan::child_blocks(s).into_iter().any(|b| is_stored(b, at, field)),
        }
    })
}

impl<'a> Checker<'a> {
    /// `e` is about to become a `Json`. If it is a list or dict that changes later, its elements become `Json` first.
    pub(super) fn share(&mut self, e: &TExpr, json: Ty) {
        let (TyK::List(item) | TyK::Dict(_, item)) = self.t.get(e.ty) else { return };
        if self.cxr().env.is_std || self.is_json(item) || !self.changes_later(e) {
            return;
        }
        if self.t.open_var(item).is_some() {
            self.t.unify(item, json);
        } else if !self.widen(json, item, &Why::Element, e.span) && !self.is_hopeless(e.span) {
            self.warn_of_copy(e.span);
        }
    }

    fn changes_later(&mut self, e: &TExpr) -> bool {
        let loaded = self.loaded;
        let mods = &loaded.mods;
        let InstKind::Fn(f) = self.insts[self.cxr().inst.ix()].kind else {
            let InstKind::Module(m) = self.insts[self.cxr().inst.ix()].kind else { return false };
            let body = &mods[m.0 as usize].ast.body;
            let TK::Global(g) = e.kind else { return false };
            let place = Place { name: &self.d.globals[g.ix()].name, field: false };
            return is_stored(body, e.span, false) && (place.behind(body, e.span) == Some(Fate::Changed) || body.iter().any(|s| place.in_functions(s)));
        };
        let def = self.d.func(f).def;
        let body = &def.body;
        match &e.kind {
            TK::Var(v) if is_stored(body, e.span, false) => {
                let place = Place { name: &self.cxr().vars[v.ix()].name, field: false };
                place.behind(body, e.span) == Some(Fate::Changed) || body.iter().any(|s| place.in_functions(s))
            }
            TK::Field(o, i) if is_stored(body, e.span, true) => {
                let Some((c, k)) = self.field_decl(o.ty, *i) else { return false };
                let Some(d) = self.d_of(c) else { return false };
                let place = Place { name: &self.d.ty(d).fields[k].name, field: true };
                mods.iter().filter(|m| !m.is_std).any(|m| place.changed_anywhere(&m.ast.body))
            }
            _ => false,
        }
    }

    fn warn_of_copy(&mut self, span: Span) {
        self.floats.entry(format!("copy {}", span.lo)).or_insert_with(|| {
            Diag::warning(
                span,
                "this value is copied into a `Json`: what changes in it later is not seen there",
                "nilai ini disalin ke dalam `Json`: perubahan sesudahnya tidak terlihat di sana",
            )
            .help("change it first, or let it hold `Json` values: `xs: list[Json] = []`", "ubah dulu, atau biarkan isinya bertipe `Json`: `xs: list[Json] = []`")
        });
    }
}
