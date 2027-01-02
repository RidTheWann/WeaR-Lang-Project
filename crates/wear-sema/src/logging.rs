//! `logger.exception("...")` and `exc_info=True` of Python's `logging` show the error that is being handled.
//! So do `print_exc()` and `format_exc()` of `traceback`. Such calls get it as an argument, because there is no
//! function that asks for it:
//!
//! ```text
//! except ValueError:                =>  except ValueError as logging.error:
//!     log.exception("bad")                  log.exception("bad", exc_info=logging.error)
//! ```
//!
//! `getattr(logging, name)` gives the level with this name.

use crate::argparse::{expr, field};
use crate::decorate::{blocks_mut, exprs_mut, ident, name, parts_mut};
use crate::imported::{self, Imported};
use crate::modules::ModId;
use crate::scan::Name;
use wear_syntax::map::HashMap;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

const ERROR: &str = "logging.error";
const TRACE: &[&str] = &["print_exc", "format_exc"];
const METHODS: &[&str] = &["debug", "info", "warning", "warn", "error", "critical", "fatal", "log", "exception"];

struct Pass {
    lib: Imported,
    trace: Imported,
    /// The program has its own `exception`.
    own: bool,
    /// Variable of the `except` around, and whether it is used.
    caught: Option<(Name, bool)>,
}

pub fn run(ast: &mut Module, imports: &HashMap<Span, ModId>) {
    let of = |library: &str, star: &[&str]| imported::find(ast, imports, library, star).map(|f| f.0);
    let (lib, trace) = (of("logging", &[]), of("traceback", TRACE));
    if lib.is_none() && trace.is_none() {
        return;
    }
    // A function of the program with this name is not the one of the library.
    let own = lib.is_none() || defines(&ast.body, "exception");
    Pass { lib: lib.unwrap_or_default(), trace: trace.unwrap_or_default(), own, caught: None }.block(&mut ast.body);
}

fn defines(b: &Block, wanted: &str) -> bool {
    b.iter().any(|s| match &s.kind {
        StmtKind::Func(f) => &*f.name.name == wanted,
        StmtKind::Class(c) => c.methods.iter().any(|m| &*m.name.name == wanted),
        _ => false,
    })
}

impl Pass {
    fn block(&mut self, b: &mut Block) {
        for s in b {
            if let StmtKind::Try { handlers, .. } = &mut s.kind {
                for h in handlers {
                    let own = h.name.as_ref().map_or(ERROR.into(), |n| n.name.clone());
                    let outer = self.caught.replace((own, false));
                    self.block(&mut h.body);
                    let used = std::mem::replace(&mut self.caught, outer);
                    if used.is_some_and(|u| u.1) && h.name.is_none() {
                        h.name = Some(ident(ERROR, h.span));
                    }
                }
            }
            exprs_mut(s, &mut |e| self.expr(e));
            match &mut s.kind {
                StmtKind::Func(f) => self.block(&mut Rc::make_mut(f).body),
                StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| self.block(&mut Rc::make_mut(m).body)),
                // The handlers are done.
                StmtKind::Try { body, orelse, finally, .. } => {
                    self.block(body);
                    orelse.iter_mut().chain(finally.iter_mut()).for_each(|b| self.block(b));
                }
                _ => blocks_mut(s, &mut |b| self.block(b)),
            }
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        parts_mut(e, &mut |x| self.expr(x));
        let span = e.span;
        match &mut e.kind {
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => self.block(Rc::make_mut(b)),
            ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Name(n) if &**n == "getattr") => {
                let of_module = matches!(args.first(), Some(Arg { value: Expr { kind: ExprKind::Name(n), .. }, .. }) if self.lib.modules.contains(n));
                if of_module && args.len() > 1 {
                    let module = args.remove(0).value;
                    e.kind = expr(ExprKind::Call { callee: Box::new(field(module, "_level_named", span)), args: std::mem::take(args) }, span).kind;
                }
            }
            ExprKind::Call { callee, args } if self.trace.real(callee).is_some_and(|n| TRACE.contains(&n)) => {
                if let Some((error, used)) = &mut self.caught {
                    args.push(Arg { name: Some(ident("_error", span)), value: name(error, span) });
                    *used = true;
                }
            }
            ExprKind::Call { callee, args } if !self.own => {
                let called = match &callee.kind {
                    ExprKind::Attr { name, .. } => &name.name,
                    ExprKind::Name(n) => n,
                    _ => return,
                };
                let (Some((error, used)), true) = (&mut self.caught, METHODS.contains(&&**called)) else { return };
                let place = args.iter_mut().find(|a| a.name.as_ref().is_some_and(|n| &*n.name == "exc_info"));
                match place {
                    Some(a) if matches!(a.value.kind, ExprKind::Bool(true)) => a.value = name(error, span),
                    None if &**called == "exception" => args.push(Arg { name: Some(ident("exc_info", span)), value: name(error, span) }),
                    _ => return,
                }
                *used = true;
            }
            _ => {}
        }
    }
}
