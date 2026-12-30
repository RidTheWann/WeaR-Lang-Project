//! `def total(xs: Iterable[int])`: a parameter that takes everything that can be iterated.
//!
//! WeaR has no type for that. A parameter without a type does the job, because every function is
//! compiled for the types it is called with. So the annotation is only a comment, and is removed.

use crate::scan::Name;
use std::collections::HashSet;
use std::rc::Rc;
use wear_syntax::ast::*;

/// Modules that export `Iterable`.
const MODULES: [&str; 2] = ["typing", "collections/abc"];

/// Names of such types.
pub const NAMES: [&str; 11] = [
    "Iterable", "Sequence", "MutableSequence", "Collection", "Container", "Mapping", "MutableMapping", "AbstractSet", "MutableSet", "Sized", "Hashable",
];

pub fn forget(body: &mut Block) {
    // Names under which the type can be written: `Iterable`, `typing.Iterable`.
    let mut names: HashSet<Vec<Name>> = HashSet::new();
    for s in body.iter() {
        let StmtKind::Import(i) = &s.kind else { continue };
        let is_known = |path: &[Ident]| {
            let path: Vec<&str> = path.iter().map(|p| &*p.name).collect();
            MODULES.contains(&&*path.join("/"))
        };
        match i {
            Import::From { path, names: found } if is_known(path) => {
                if found.is_empty() {
                    names.extend(NAMES.iter().map(|n| vec![(*n).into()]));
                }
                for (n, alias) in found.iter().filter(|n| NAMES.contains(&&*n.0.name)) {
                    names.insert(vec![alias.as_ref().unwrap_or(n).name.clone()]);
                }
            }
            Import::Module { path, alias } if is_known(path) => {
                let at: Vec<Name> = match alias {
                    Some(a) => vec![a.name.clone()],
                    None => path.iter().map(|p| p.name.clone()).collect(),
                };
                names.extend(NAMES.iter().map(|n| at.iter().cloned().chain([Name::from(*n)]).collect::<Vec<_>>()));
            }
            _ => {}
        }
    }
    if !names.is_empty() {
        block(body, &names);
    }
}

fn block(b: &mut Block, names: &HashSet<Vec<Name>>) {
    for s in b {
        match &mut s.kind {
            StmtKind::Func(f) => function(f, names),
            StmtKind::Class(c) => methods(Rc::get_mut(c).map(|c| &mut c.methods), names),
            StmtKind::Enum(c) => methods(Rc::get_mut(c).map(|c| &mut c.methods), names),
            StmtKind::Extend(c) => methods(Rc::get_mut(c).map(|c| &mut c.methods), names),
            StmtKind::If { branches, orelse } => {
                branches.iter_mut().map(|x| &mut x.1).chain(orelse).for_each(|b| block(b, names));
            }
            StmtKind::While { body, orelse, .. } | StmtKind::For { body, orelse, .. } => {
                std::iter::once(body).chain(orelse).for_each(|b| block(b, names));
            }
            StmtKind::Try { body, handlers, orelse, finally } => {
                block(body, names);
                handlers.iter_mut().map(|h| &mut h.body).chain(orelse).chain(finally).for_each(|b| block(b, names));
            }
            _ => {}
        }
    }
}

fn methods(fs: Option<&mut Vec<Rc<FuncDef>>>, names: &HashSet<Vec<Name>>) {
    fs.into_iter().flatten().for_each(|f| function(f, names));
}

fn function(f: &mut Rc<FuncDef>, names: &HashSet<Vec<Name>>) {
    // The tree was just read, nobody else holds a part of it.
    let Some(f) = Rc::get_mut(f) else { return };
    for p in &mut f.params {
        let known = matches!(&p.ty, Some(TypeExpr { kind: TypeExprKind::Name { path, .. }, .. })
            if names.contains(&path.iter().map(|p| p.name.clone()).collect::<Vec<_>>()));
        if known {
            p.ty = None;
        }
    }
    block(&mut f.body, names);
}
