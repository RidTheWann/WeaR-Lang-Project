//! Visitor over the final IR.

use wear_ir::*;

/// Override the methods for the nodes of interest and call the `walk_*` function to go on inside.
/// Children are visited in evaluation order.
pub trait Visit {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
    }
    fn stmt(&mut self, s: &mut Stmt) {
        walk_stmt(self, s);
    }
    fn block(&mut self, b: &mut Block) {
        b.iter_mut().for_each(|s| self.stmt(s));
    }
}

pub fn walk_expr<V: Visit + ?Sized>(v: &mut V, e: &mut Expr) {
    use ExprKind::*;
    match &mut e.kind {
        Int(_) | Float(_) | Bool(_) | Str(_) | None | Local(_) | Global(_) | FuncRef(_) | CurrentClosure | Closure { .. } | New(_) => {}
        Some(a)
        | Unary(_, a)
        | Cast(a)
        | Upcast(a)
        | Downcast(a)
        | IsInstance(a, _)
        | IsNone(a)
        | Unwrap { expr: a, .. }
        | Field(a, _)
        | TupleField(a, _)
        | EnumTag(a)
        | EnumField(a, _, _) => v.expr(a),
        Binary(_, a, b) | And(a, b) | Or(a, b) | Index { list: a, index: b, .. } | DictIndex(a, b) => {
            v.expr(a);
            v.expr(b);
        }
        Cond(a, b, c) => {
            v.expr(a);
            v.expr(b);
            v.expr(c);
        }
        Block(ss, x) => {
            v.block(ss);
            v.expr(x);
        }
        Call(_, xs)
        | CallVirtual(_, xs)
        | CallExtern(_, xs)
        | Builtin(_, xs)
        | StructLit(_, xs)
        | EnumLit(_, _, xs)
        | TupleLit(xs)
        | ListLit(xs)
        | SetLit(xs) => xs.iter_mut().for_each(|x| v.expr(x)),
        CallClosure(f, xs) => {
            v.expr(f);
            xs.iter_mut().for_each(|x| v.expr(x));
        }
        DictLit(kvs) => kvs.iter_mut().for_each(|(k, x)| {
            v.expr(k);
            v.expr(x);
        }),
    }
}

pub fn walk_stmt<V: Visit + ?Sized>(v: &mut V, s: &mut Stmt) {
    use StmtKind::*;
    match &mut s.kind {
        Let(_, x) => x.iter_mut().for_each(|x| v.expr(x)),
        Assign(p, x) | OpAssign(p, _, x) | StrAppend(p, x) => {
            v.expr(p);
            v.expr(x);
        }
        Expr(x) | Raise(x) => v.expr(x),
        If(c, a, b) => {
            v.expr(c);
            v.block(a);
            v.block(b);
        }
        Loop { cond, body, step } => {
            v.expr(cond);
            v.block(body);
            v.block(step);
        }
        ForRange { start, end, body, .. } => {
            v.expr(start);
            v.expr(end);
            v.block(body);
        }
        Break | Continue => {}
        Return(x) => x.iter_mut().for_each(|x| v.expr(x)),
        Try { body, catches, finally } => {
            v.block(body);
            catches.iter_mut().for_each(|c| v.block(&mut c.body));
            finally.iter_mut().for_each(|b| v.block(b));
        }
        Print { parts, .. } => parts.iter_mut().for_each(|x| v.expr(x)),
        Block(b) => v.block(b),
    }
}
