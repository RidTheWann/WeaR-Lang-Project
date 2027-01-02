//! Puts tiny functions of the library into their callers.
//!
//! Most of the library is a thin layer over builtins: `xs.pop()`, `ord(c)`, `s.split(sep)`. Without
//! the call in between the backends recognise more patterns, the C compiler has less to do, and a
//! panic shows the line of the program instead of a line of the library.

use crate::draft::Draft;
use crate::walk::{walk_expr, Visit};
use wear_ir::uses::Use;
use wear_ir::*;
use wear_syntax::source::{FileId, Span};

/// Nodes a function may have to be copied.
const SIZE: usize = 8;

/// `is_std` tells which files belong to the library.
pub fn inline(d: &mut Draft, is_std: &dyn Fn(FileId) -> bool) {
    let Draft { program: p, uses, .. } = d;
    let small = |f: &Func| if is_std(f.span.file) { small_body(f) } else { None };
    let mut v = Inliner { small: p.funcs.iter().map(small).collect(), changed: false, locals: vec![] };
    // Wrappers of wrappers: once for each level.
    for _ in 0..4 {
        let mut changed = vec![];
        for (i, f) in p.funcs.iter_mut().enumerate() {
            if !uses.of(i).iter().any(|u| matches!(u, Use::Call(f) if v.small[f.0 as usize].is_some())) {
                continue;
            }
            v.locals.clear();
            v.locals.extend(f.locals.iter().map(|l| !l.boxed && !l.mutated));
            v.changed = false;
            v.block(&mut f.body);
            if v.changed {
                changed.push(i);
            }
        }
        if changed.is_empty() {
            break;
        }
        for f in changed {
            uses.update(p, f);
            v.small[f] = small(&p.funcs[f]);
        }
    }
}

/// What the function returns, if it does nothing but compute it with operations of the language.
fn small_body(f: &Func) -> Option<Expr> {
    if f.is_closure || f.self_inout || !f.captures.is_empty() || f.locals.len() != f.params.len() {
        return None;
    }
    if f.locals.iter().any(|l| l.mutated || l.boxed) {
        return None;
    }
    let [Stmt { kind: StmtKind::Return(Some(e)) | StmtKind::Expr(e), .. }] = &f.body[..] else { return None };
    let mut size = 0;
    (e.ty == f.ret && !matches!(e.kind, ExprKind::Local(_)) && is_small(e, &mut size)).then(|| e.clone())
}

fn is_small(e: &Expr, size: &mut usize) -> bool {
    use ExprKind::*;
    *size += 1;
    *size <= SIZE
        && match &e.kind {
            Int(_) | Float(_) | Bool(_) | Str(_) | None | Local(_) => true,
            // These end the program; the caller may rely on the call to do so.
            Builtin(wear_ir::Builtin::Exit | wear_ir::Builtin::Panic, _) => false,
            Builtin(_, args) => args.iter().all(|a| is_small(a, size)),
            Some(a) | Unary(_, a) | Cast(a) => is_small(a, size),
            Binary(_, a, b) => is_small(a, size) && is_small(b, size),
            _ => false,
        }
}

struct Inliner {
    small: Vec<Option<Expr>>,
    changed: bool,
    /// Locals of the function at hand that never change.
    locals: Vec<bool>,
}

impl Inliner {
    /// Gives the same whenever it is evaluated.
    fn is_fixed(&self, e: &Expr) -> bool {
        match e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::None => true,
            ExprKind::Local(l) => self.locals[l.0 as usize],
            _ => false,
        }
    }

    /// The arguments may take the places of the parameters: each is evaluated once and in the same
    /// order as before, unless that makes no difference.
    fn fits(&self, body: &Expr, args: &[Expr]) -> bool {
        let used = uses(body);
        let open: Vec<usize> = (0..args.len()).filter(|&i| !self.is_fixed(&args[i])).collect();
        match open[..] {
            [] => true,
            // One argument with possible effects: nothing in the body may come before it.
            [i] => used.iter().filter(|&&u| u == i).count() == 1 && first_open(body, i),
            // Several: only when they are all operands of the outermost operation.
            _ => {
                let ExprKind::Builtin(_, operands) = &body.kind else { return false };
                let plain = |o: &Expr| matches!(o.kind, ExprKind::Local(_)) || is_literal(o);
                let order: Vec<usize> = used.iter().copied().filter(|u| open.contains(u)).collect();
                operands.iter().all(plain) && order == open
            }
        }
    }
}

fn is_literal(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::None)
}

/// Indices of the parameters in evaluation order.
fn uses(e: &Expr) -> Vec<usize> {
    struct Uses(Vec<usize>);
    impl Visit for Uses {
        fn expr(&mut self, e: &mut Expr) {
            if let ExprKind::Local(l) = e.kind {
                self.0.push(l.0 as usize);
            }
            walk_expr(self, e);
        }
    }
    let mut v = Uses(vec![]);
    v.expr(&mut e.clone());
    v.0
}

/// Is parameter `i` evaluated before any operation takes place?
fn first_open(e: &Expr, i: usize) -> bool {
    match &e.kind {
        ExprKind::Local(l) => l.0 as usize == i,
        ExprKind::Some(a) | ExprKind::Unary(_, a) | ExprKind::Cast(a) => first_open(a, i),
        ExprKind::Builtin(_, args) => first_operand(args.iter(), i),
        ExprKind::Binary(_, a, b) => first_operand([&**a, &**b].into_iter(), i),
        _ => false,
    }
}

fn first_operand<'e>(operands: impl Iterator<Item = &'e Expr>, i: usize) -> bool {
    for o in operands {
        if first_open(o, i) {
            return true;
        }
        if !is_literal(o) && !matches!(o.kind, ExprKind::Local(_)) {
            return false;
        }
    }
    false
}

impl Visit for Inliner {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        let ExprKind::Call(f, args) = &mut e.kind else { return };
        let f = f.0 as usize;
        let Some(body) = &self.small[f] else { return };
        if !self.fits(body, args) {
            return;
        }
        let mut body = body.clone();
        fill(&mut body, args, e.span);
        *e = body;
        self.changed = true;
    }
}

fn fill(body: &mut Expr, args: &[Expr], at: Span) {
    struct Fill<'a>(&'a [Expr], Span);
    impl Visit for Fill<'_> {
        fn expr(&mut self, e: &mut Expr) {
            if let ExprKind::Local(l) = e.kind {
                *e = self.0[l.0 as usize].clone();
                return;
            }
            e.span = self.1;
            walk_expr(self, e);
        }
    }
    Fill(args, at).expr(body);
}
