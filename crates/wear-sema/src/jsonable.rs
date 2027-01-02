//! `json.dumps(x, default=f)` and `cls=E`: `f` gets values of any type, so it is called where the values are
//! turned into JSON, by an object with a method for every type:
//!
//! ```text
//! json.dumps({"n": 1, "t": now}, default=str)
//!     =>  json.dumps({"n": _with(1, json.default0()), "t": _with(now, json.default0())})
//! ```
//!
//! `asdict(x)` inside may have fields that are no JSON: `_with(x, _Data(...))`.

use crate::argparse::{expr, field};
use crate::decorate::{blocks_mut, call, exprs_mut, ident, method, name, named_type, param, parts_mut, rewrite_expr, stmt};
use crate::imported::{self, Imported};
use crate::modules::ModId;
use crate::scan::{self, Name};
use wear_syntax::map::{HashMap, HashSet};
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::source::Span;

const LIB: &str = "json.lib";

struct Pass {
    json: Imported,
    data: Option<Imported>,
    /// Variables of the functions around
    locals: Vec<Name>,
    made: Vec<Stmt>,
    used: bool,
}

pub fn run(ast: &mut Module, imports: &mut HashMap<Span, ModId>) {
    let Some((json, module, at)) = imported::find(ast, imports, "json", &["dumps", "dump"]) else { return };
    let data = imported::find(ast, imports, "dataclasses", &["asdict"]).map(|d| d.0);
    let mut pass = Pass { json, data, locals: vec![], made: vec![], used: false };
    pass.block(&mut ast.body);
    if pass.used {
        ast.body.extend(pass.made);
        imported::add(ast, imports, "json", LIB, module, at);
    }
}

impl Pass {
    fn block(&mut self, b: &mut Block) {
        for s in b {
            exprs_mut(s, &mut |e| self.expr(e));
            match &mut s.kind {
                StmtKind::Func(f) => self.function(f),
                StmtKind::Class(c) => Rc::make_mut(c).methods.iter_mut().for_each(|m| self.function(m)),
                _ => blocks_mut(s, &mut |b| self.block(b)),
            }
        }
    }

    fn function(&mut self, f: &mut Rc<FuncDef>) {
        let f = Rc::make_mut(f);
        let n = self.locals.len();
        let params: Vec<Name> = f.params.iter().map(|p| p.name.name.clone()).collect();
        self.locals.extend(scan::plain_locals(&f.body, &params, false).into_keys());
        self.locals.extend(params);
        self.locals.extend(f.body.iter().filter_map(|s| if let StmtKind::Func(g) = &s.kind { Some(g.name.name.clone()) } else { None }));
        self.block(&mut f.body);
        self.locals.truncate(n);
    }

    fn expr(&mut self, e: &mut Expr) {
        parts_mut(e, &mut |x| self.expr(x));
        if let ExprKind::Lambda { body: LambdaBody::Block(b), .. } = &mut e.kind {
            self.block(Rc::make_mut(b));
        }
        let span = e.span;
        let ExprKind::Call { callee, args } = &mut e.kind else { return };
        if !matches!(self.json.real(callee), Some("dumps" | "dump")) || args.is_empty() || args[0].name.is_some() {
            return;
        }
        let named = |args: &mut Vec<Arg>, n: &str| args.iter().position(|a| a.name.as_ref().is_some_and(|a| &*a.name == n)).map(|i| args.remove(i).value);
        let (default, class) = (named(args, "default"), named(args, "cls"));
        let encoder = match (default, class) {
            (Some(Expr { kind: ExprKind::None, .. }), None) | (None, Some(Expr { kind: ExprKind::None, .. })) | (None, None) => return,
            (Some(f), _) => self.encoder(f, span),
            (None, Some(c)) => call(c, vec![], span),
        };
        self.used = true;
        self.value(&mut args[0].value, &encoder);
    }

    /// Displays may mix types, so each of their values is turned into JSON for itself.
    fn value(&mut self, e: &mut Expr, encoder: &Expr) {
        let spread = |x: &Expr| matches!(x.kind, ExprKind::Star(_));
        match &mut e.kind {
            ExprKind::Dict(items) if items.iter().all(|(k, _)| k.is_some()) => return items.iter_mut().for_each(|(_, v)| self.value(v, encoder)),
            ExprKind::List(items) | ExprKind::Tuple(items) if !items.iter().any(spread) => return items.iter_mut().for_each(|x| self.value(x, encoder)),
            ExprKind::Str(_) | ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::None => return,
            _ => {}
        }
        let span = e.span;
        let lib = |n: &str| field(name(LIB, span), n, span);
        let mut encoder = encoder.clone();
        if self.dataclass(e) {
            encoder = call(lib("_Data"), vec![encoder], span);
        }
        let x = std::mem::replace(e, expr(ExprKind::None, span));
        *e = call(lib("_with"), vec![x, encoder], span);
    }

    /// Whether the value was `asdict(x)` or `[asdict(x) for ...]`, which leaves `x`
    fn dataclass(&self, e: &mut Expr) -> bool {
        match &mut e.kind {
            ExprKind::ListComp { elt, .. } => self.dataclass(elt),
            ExprKind::DictComp { value, .. } => self.dataclass(value),
            ExprKind::Call { callee, args } if args.len() == 1 && self.data.as_ref().is_some_and(|d| d.real(callee) == Some("asdict")) => {
                *e = args.remove(0).value;
                true
            }
            _ => false,
        }
    }

    /// An object with the method `default`. Variables of the functions around become its fields.
    fn encoder(&mut self, mut f: Expr, at: Span) -> Expr {
        let free = scan::free_in_expr(&f);
        let mut seen = HashSet::default();
        let kept: Vec<Name> = self.locals.iter().filter(|n| free.contains(*n) && seen.insert((*n).clone())).cloned().collect();
        rewrite_expr(&mut f, &mut |e| {
            if let ExprKind::Name(n) = &e.kind {
                if kept.contains(n) {
                    e.kind = expr(ExprKind::Attr { obj: Box::new(name("self", e.span)), name: ident(n.clone(), e.span), optional: false }, e.span).kind;
                }
            }
        });
        let class = format!("json.default{}", self.made.len());
        let types: Vec<String> = (0..kept.len()).map(|i| format!("T{i}")).collect();
        let body = vec![stmt(StmtKind::Return(Some(call(f, vec![name("json.value", at)], at))), at)];
        let made = ClassDef {
            name: ident(class.as_str(), at),
            generics: types.iter().map(|t| ident(t.as_str(), at)).collect(),
            is_struct: true,
            base: None,
            more: vec![],
            unsaid: vec![],
            options: vec![],
            protocol: false,
            fields: kept.iter().zip(&types).map(|(n, t)| FieldDef { name: ident(n.clone(), at), ty: Some(named_type(t, at)), default: None }).collect(),
            consts: vec![],
            methods: vec![method("default", vec![param("self", None, at), param("json.value", None, at)], None, body, at)],
            decorators: vec![],
            doc: None,
            span: at,
        };
        self.made.push(stmt(StmtKind::Class(Rc::new(made)), at));
        call(name(&class, at), kept.iter().map(|n| name(n, at)).collect(), at)
    }
}
