//! Generic traversal of the IR in evaluation order.

use crate::hir::*;

pub enum Node<'a> {
    Expr(&'a Expr),
    Block(&'a [Stmt]),
}

/// Calls `f` for every direct child of an expression.
pub fn expr_children<'a>(e: &'a Expr, f: &mut (impl FnMut(Node<'a>) + ?Sized)) {
    use ExprKind::*;
    match &e.kind {
        Int(_) | Float(_) | Bool(_) | Str(_) | None | Local(_) | Global(_) | FuncRef(_) | CurrentClosure
        | Closure { .. } | New(_) => {}
        Some(a) | Unary(_, a) | Cast(a) | Upcast(a) | Downcast(a) | IsInstance(a, _) | IsNone(a) | Field(a, _)
        | TupleField(a, _) | EnumTag(a) | EnumField(a, _, _) => f(Node::Expr(a)),
        Unwrap { expr, .. } => f(Node::Expr(expr)),
        Binary(_, a, b) | And(a, b) | Or(a, b) | DictIndex(a, b) => {
            f(Node::Expr(a));
            f(Node::Expr(b));
        }
        Index { list, index, .. } => {
            f(Node::Expr(list));
            f(Node::Expr(index));
        }
        Cond(a, b, c) => {
            f(Node::Expr(a));
            f(Node::Expr(b));
            f(Node::Expr(c));
        }
        Block(stmts, value) => {
            f(Node::Block(stmts));
            f(Node::Expr(value));
        }
        Call(_, args) | CallVirtual(_, args) | CallExtern(_, args) | Builtin(_, args) | StructLit(_, args)
        | EnumLit(_, _, args) | TupleLit(args) | ListLit(args) | SetLit(args) => {
            args.iter().for_each(|a| f(Node::Expr(a)));
        }
        CallClosure(callee, args) => {
            f(Node::Expr(callee));
            args.iter().for_each(|a| f(Node::Expr(a)));
        }
        DictLit(pairs) => {
            for (k, v) in pairs {
                f(Node::Expr(k));
                f(Node::Expr(v));
            }
        }
    }
}

/// Calls `f` for every direct child of a statement.
pub fn stmt_children<'a>(s: &'a Stmt, f: &mut (impl FnMut(Node<'a>) + ?Sized)) {
    match &s.kind {
        StmtKind::Let(_, value) => value.iter().for_each(|e| f(Node::Expr(e))),
        StmtKind::Assign(a, b) | StmtKind::OpAssign(a, _, b) | StmtKind::StrAppend(a, b) => {
            f(Node::Expr(a));
            f(Node::Expr(b));
        }
        StmtKind::Expr(e) | StmtKind::Raise(e) => f(Node::Expr(e)),
        StmtKind::If(c, a, b) => {
            f(Node::Expr(c));
            f(Node::Block(a));
            f(Node::Block(b));
        }
        StmtKind::Loop { cond, body, step } => {
            f(Node::Expr(cond));
            f(Node::Block(body));
            f(Node::Block(step));
        }
        StmtKind::ForRange { start, end, body, .. } => {
            f(Node::Expr(start));
            f(Node::Expr(end));
            f(Node::Block(body));
        }
        StmtKind::Break | StmtKind::Continue => {}
        StmtKind::Return(value) => value.iter().for_each(|e| f(Node::Expr(e))),
        StmtKind::Try { body, catches, finally } => {
            f(Node::Block(body));
            catches.iter().for_each(|c| f(Node::Block(&c.body)));
            finally.iter().for_each(|b| f(Node::Block(b)));
        }
        StmtKind::Print { parts, .. } => parts.iter().for_each(|e| f(Node::Expr(e))),
        StmtKind::Block(b) => f(Node::Block(b)),
    }
}

/// Visits every expression below (and including) `node`, parents first.
pub fn each_expr<'a>(node: Node<'a>, f: &mut dyn FnMut(&'a Expr)) {
    match node {
        Node::Expr(e) => {
            f(e);
            expr_children(e, &mut |n| each_expr(n, f));
        }
        Node::Block(b) => b.iter().for_each(|s| stmt_children(s, &mut |n| each_expr(n, f))),
    }
}

/// Visits every statement below `node`, also those inside `Block` expressions.
pub fn each_stmt<'a>(node: Node<'a>, f: &mut dyn FnMut(&'a Stmt)) {
    match node {
        Node::Expr(e) => expr_children(e, &mut |n| each_stmt(n, f)),
        Node::Block(b) => {
            for s in b {
                f(s);
                stmt_children(s, &mut |n| each_stmt(n, f));
            }
        }
    }
}
