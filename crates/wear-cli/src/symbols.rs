//! Names declared in a file, for the language server and the REPL.

use wear_syntax::ast::{Block, ExprKind, FuncDef, Module, StmtKind};
use wear_syntax::source::Span;

/// Symbol kinds with their numbers in the language server protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Class = 5,
    Method = 6,
    Field = 8,
    Enum = 10,
    Function = 12,
    Variable = 13,
    Constant = 14,
    Variant = 22,
    Struct = 23,
    TypeAlias = 26,
}

#[derive(Clone, Debug)]
pub struct Symbol {
    pub name: String,
    pub kind: Kind,
    /// The whole declaration.
    pub span: Span,
    /// Just the name.
    pub name_span: Span,
    pub doc: Option<String>,
    pub children: Vec<Symbol>,
}

pub fn of_module(module: &Module) -> Vec<Symbol> {
    of_block(&module.body)
}

fn of_block(body: &Block) -> Vec<Symbol> {
    let mut out: Vec<Symbol> = vec![];
    for stmt in body {
        let mut add = |name: &wear_syntax::ast::Ident, kind, doc: &Option<String>, children| {
            out.push(Symbol {
                name: name.name.to_string(),
                kind,
                span: stmt.span,
                name_span: name.span,
                doc: doc.clone(),
                children,
            })
        };
        match &stmt.kind {
            StmtKind::Func(f) => add(&f.name, Kind::Function, &f.doc, vec![]),
            StmtKind::Class(c) => {
                let mut children: Vec<Symbol> = c
                    .fields
                    .iter()
                    .map(|f| leaf(&f.name.name, Kind::Field, f.name.span))
                    .chain(c.consts.iter().map(|(name, ..)| leaf(&name.name, Kind::Constant, name.span)))
                    .collect();
                children.extend(c.methods.iter().map(|m| method(m)));
                add(&c.name, if c.is_struct { Kind::Struct } else { Kind::Class }, &c.doc, children);
            }
            StmtKind::Enum(e) => {
                let mut children: Vec<Symbol> =
                    e.variants.iter().map(|v| leaf(&v.name.name, Kind::Variant, v.name.span)).collect();
                children.extend(e.methods.iter().map(|m| method(m)));
                add(&e.name, Kind::Enum, &e.doc, children);
            }
            StmtKind::Extern(e) => add(&e.name, Kind::Function, &None, vec![]),
            StmtKind::TypeAlias { name, .. } => add(name, Kind::TypeAlias, &None, vec![]),
            StmtKind::Extend(e) => out.extend(e.methods.iter().map(|m| method(m))),
            StmtKind::Decl { target, kind, .. } => {
                let is_const = *kind == wear_syntax::ast::DeclKind::Const;
                variables(target, if is_const { Kind::Constant } else { Kind::Variable }, stmt.span, &mut out);
            }
            StmtKind::Assign { targets, .. } => {
                for target in targets {
                    variables(target, Kind::Variable, stmt.span, &mut out);
                }
            }
            _ => {}
        }
    }
    out
}

fn leaf(name: &str, kind: Kind, span: Span) -> Symbol {
    Symbol { name: name.to_string(), kind, span, name_span: span, doc: None, children: vec![] }
}

fn method(f: &FuncDef) -> Symbol {
    Symbol { span: f.span, doc: f.doc.clone(), ..leaf(&f.name.name, Kind::Method, f.name.span) }
}

/// Only the first assignment of a name counts as its declaration.
fn variables(target: &wear_syntax::ast::Expr, kind: Kind, span: Span, out: &mut Vec<Symbol>) {
    match &target.kind {
        ExprKind::Name(name) if !out.iter().any(|s| *s.name == **name) => {
            out.push(Symbol { span, ..leaf(name, kind, target.span) });
        }
        ExprKind::Tuple(items) | ExprKind::List(items) => {
            for item in items {
                variables(item, kind, span, out);
            }
        }
        ExprKind::Star(rest) => variables(rest, kind, span, out),
        _ => {}
    }
}
