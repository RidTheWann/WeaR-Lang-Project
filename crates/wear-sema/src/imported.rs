//! How a module of the program imports one of the library, for the passes that know that library.

use crate::decorate::{ident, stmt};
use crate::modules::ModId;
use crate::scan::Name;
use wear_syntax::map::{HashMap, HashSet};
use wear_syntax::ast::*;
use wear_syntax::source::Span;

#[derive(Default)]
pub struct Imported {
    pub modules: HashSet<Name>,
    /// Local name to name in the library.
    pub names: HashMap<Name, Name>,
}

impl Imported {
    /// The name in the library behind an expression like `argparse.Action` or `Action`.
    pub fn real<'e>(&'e self, e: &'e Expr) -> Option<&'e str> {
        match &e.kind {
            ExprKind::Name(n) => self.names.get(n).map(|n| &**n),
            ExprKind::Attr { obj, name, .. } => match &obj.kind {
                ExprKind::Name(m) if self.modules.contains(m) => Some(&name.name),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn real_type<'e>(&'e self, path: &'e [Ident]) -> Option<&'e str> {
        match path {
            [n] => self.names.get(&n.name).map(|n| &**n),
            [m, n] if self.modules.contains(&m.name) => Some(&n.name),
            _ => None,
        }
    }
}

/// The imports of `library` in this module, with the place of the last one. `star` are the names of
/// `from library import *` that matter to the caller.
pub fn find(ast: &Module, imports: &HashMap<Span, ModId>, library: &str, star: &[&str]) -> Option<(Imported, ModId, Span)> {
    let mut lib = Imported::default();
    let mut found = None;
    for s in &ast.body {
        let StmtKind::Import(i) = &s.kind else { continue };
        let (Import::Module { path, .. } | Import::From { path, .. }) = i else { continue };
        let Some(&m) = imports.get(&s.span) else { continue };
        if path.len() != 1 || &*path[0].name != library {
            continue;
        }
        found = Some((m, s.span));
        match i {
            Import::Module { alias, .. } => {
                lib.modules.insert(alias.as_ref().unwrap_or(&path[0]).name.clone());
            }
            Import::From { names, .. } if !names.is_empty() => {
                lib.names.extend(names.iter().map(|(n, alias)| (alias.as_ref().unwrap_or(n).name.clone(), n.name.clone())));
            }
            _ => lib.names.extend(star.iter().map(|n| (Name::new(n), Name::new(n)))),
        }
    }
    found.map(|(m, at)| (lib, m, at))
}

/// Imports the library once more, under a name that the program cannot use.
pub fn add(ast: &mut Module, imports: &mut HashMap<Span, ModId>, library: &str, alias: &str, module: ModId, at: Span) {
    // The position must differ from that of every other import.
    let here = Span { hi: at.lo, ..at };
    imports.insert(here, module);
    ast.body.insert(0, stmt(StmtKind::Import(Import::Module { path: vec![ident(library, here)], alias: Some(ident(alias, here)) }), here));
}
