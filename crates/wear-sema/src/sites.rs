//! Lets panics and uncaught errors inside the library name the line of the program that led there.
//!
//! Before a statement of the program calls a library function that can fail, its position is put
//! into a variable of the runtime (`SiteSet`). A panic at a position inside the library shows that
//! one instead. `SiteRaise` remembers where an error was raised, for the report about an error that
//! nobody caught.

use crate::draft::Draft;
use crate::walk::{walk_expr, Visit};
use wear_ir::uses::{Use, Uses};
use wear_ir::*;
use wear_syntax::source::{FileId, SourceMap, Span};

pub fn is_std(map: &SourceMap, file: FileId) -> bool {
    map.files.get(file.0 as usize).is_some_and(|f| f.path.starts_with("<std>"))
}

pub fn sites(d: &mut Draft, map: &SourceMap) {
    let Draft { program: p, uses, .. } = d;
    let std: Vec<bool> = p.funcs.iter().map(|f| is_std(map, f.span.file)).collect();
    let fails = failing(p, uses, &std);
    let virtuals: Vec<bool> = (0..p.slots.len())
        .map(|s| p.classes.iter().any(|c| c.vtable[s].is_some_and(|f| std[f.0 as usize] && fails[f.0 as usize])))
        .collect();
    let inout: Vec<bool> = p.funcs.iter().map(|f| f.self_inout).collect();
    let risky = |u: &Use| match u {
        Use::Call(f) => fails[f.0 as usize],
        Use::Virtual(s) => virtuals[s.0 as usize],
        _ => false,
    };
    for (i, f) in p.funcs.iter_mut().enumerate() {
        if uses.raises(i) || !std[i] && (uses.blocks(i) || uses.of(i).iter().any(risky)) {
            let mut m = Marker { map, inout: &inout, std: &std, fails: &fails, virtuals: &virtuals, in_std: std[i], locals: &mut f.locals, caught: vec![] };
            m.block(&mut f.body);
        }
    }
}

/// The library raises an error of type `Error?`, which it has kept from before, such as that of a task: its position stays
/// if it is still known.
const KEEP: i128 = -(1 << 40);

/// `file << 20 | line`, the form in which the runtimes keep positions.
fn position(map: &SourceMap, span: Span) -> i128 {
    if span.file.0 as usize >= map.files.len() {
        return 0;
    }
    ((span.file.0 as i128) << 20) | map.line_col(span.file, span.lo).0 as i128
}

fn unit(kind: ExprKind, span: Span) -> Stmt {
    Stmt { kind: StmtKind::Expr(Expr { kind, ty: TypeTable::UNIT, span }), span }
}

fn number(v: i128, span: Span) -> Expr {
    Expr { kind: ExprKind::Int(v), ty: TypeTable::INT, span }
}

// ------------------------------------------------------------ what can fail

/// Library functions that can end in a panic or raise an error.
fn failing(p: &mut Program, uses: &Uses, std: &[bool]) -> Vec<bool> {
    struct Scan<'a> {
        types: &'a TypeTable,
        fails: bool,
    }
    impl Visit for Scan<'_> {
        fn expr(&mut self, e: &mut Expr) {
            use wear_ir::Builtin::*;
            if let ExprKind::Cond(has, entry, other) = &mut e.kind {
                if let (ExprKind::Builtin(DictHas, a), ExprKind::DictIndex(d, k)) = (&has.kind, &entry.kind) {
                    let local = |e: &Expr| if let ExprKind::Local(l) = e.kind { Some(l) } else { None };
                    let same = |a: &Expr, b: &Expr| local(a).is_some() && local(a) == local(b);
                    if same(&a[0], d) && same(&a[1], k) {
                        // `d[k] if k in d else other`, the way `dict.get` is written.
                        return self.expr(other);
                    }
                }
            }
            let int = matches!(self.types.get(e.ty), Type::Int(_));
            self.fails |= match &e.kind {
                ExprKind::Index { unchecked, .. } => !unchecked,
                ExprKind::DictIndex(..) => true,
                ExprKind::Unwrap { checked, .. } => *checked,
                ExprKind::Builtin(b, _) => {
                    matches!(b, StrIndex | StrSplit | StrOrd | StrChr | ListPop | ListRemoveAt | Panic)
                }
                ExprKind::Binary(op, a, b) if int => match op {
                    BinOp::FloorDiv | BinOp::Mod => !matches!(b.kind, ExprKind::Int(n) if n != 0),
                    BinOp::Shl | BinOp::Shr => !matches!(b.kind, ExprKind::Int(_)),
                    // Overflow. Steps by a constant do not get there.
                    BinOp::Mul => true,
                    BinOp::Add | BinOp::Sub => !matches!((&a.kind, &b.kind), (ExprKind::Int(_), _) | (_, ExprKind::Int(_))),
                    _ => false,
                },
                _ => false,
            };
            walk_expr(self, e);
        }
    }
    let mut fails = vec![false; p.funcs.len()];
    for (i, f) in p.funcs.iter_mut().enumerate().filter(|(i, _)| std[*i]) {
        let mut s = Scan { types: &p.types, fails: f.raises };
        s.block(&mut f.body);
        fails[i] = s.fails;
    }
    loop {
        let mut changed = false;
        for i in (0..fails.len()).filter(|i| std[*i]) {
            if !fails[i] && uses.of(i).iter().any(|u| matches!(u, Use::Call(f) if fails[f.0 as usize])) {
                fails[i] = true;
                changed = true;
            }
        }
        if !changed {
            return fails;
        }
    }
}

// ------------------------------------------------------------------- marking

struct Marker<'a> {
    map: &'a SourceMap,
    inout: &'a [bool],
    std: &'a [bool],
    fails: &'a [bool],
    virtuals: &'a [bool],
    in_std: bool,
    locals: &'a mut Vec<Local>,
    /// Variables of the `except` clauses around.
    caught: Vec<LocalId>,
}

/// Calls in an expression: `risky` ones into the library, and others, which may move the mark.
#[derive(Default)]
struct Found {
    risky: Option<Span>,
    lines: usize,
    other: bool,
}

impl Marker<'_> {
    fn set(&self, span: Span) -> Stmt {
        let at = number(position(self.map, span), span);
        unit(ExprKind::Builtin(Builtin::SiteSet, vec![at]), span)
    }

    fn is_risky(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Call(f, _) => self.fails[f.0 as usize],
            ExprKind::CallVirtual(s, _) => self.virtuals[s.0 as usize],
            _ => false,
        }
    }

    fn find(&self, e: &mut Expr) -> Found {
        struct Find<'m, 'a>(&'m Marker<'a>, Found);
        impl Visit for Find<'_, '_> {
            fn expr(&mut self, e: &mut Expr) {
                if self.0.is_risky(e) {
                    let line = |s: Span| position(self.0.map, s);
                    match self.1.risky {
                        Some(s) if line(s) == line(e.span) => {}
                        _ => self.1.lines += 1,
                    }
                    self.1.risky = Some(e.span);
                } else {
                    self.1.other |= match &e.kind {
                        ExprKind::Call(f, _) => !self.0.std[f.0 as usize],
                        ExprKind::CallVirtual(..) | ExprKind::CallClosure(..) | ExprKind::Block(..) => true,
                        _ => false,
                    };
                }
                walk_expr(self, e);
            }
        }
        let mut f = Find(self, Found::default());
        f.expr(e);
        f.1
    }

    /// Marks for the expressions evaluated at the start of a statement. Returns the mark to put in
    /// front of the statement when one is enough.
    fn header(&mut self, exprs: &mut [&mut Expr]) -> Option<Stmt> {
        if self.in_std {
            return None;
        }
        let mut all = Found::default();
        for e in exprs.iter_mut() {
            let f = self.find(e);
            if all.risky.is_none() {
                all.risky = f.risky;
            }
            all.lines += f.lines;
            all.other |= f.other;
        }
        let at = all.risky?;
        if all.lines == 1 && !all.other {
            return Some(self.set(at));
        }
        for e in exprs.iter_mut() {
            Each(self).expr(e);
        }
        None
    }

    fn block(&mut self, b: &mut Block) {
        // What goes in front of which statement.
        let mut marks: Vec<(usize, Stmt)> = vec![];
        for i in 0..b.len() {
            // `hoist` knows the position.
            let hoisted = i > 0 && matches!(&b[i - 1].kind, StmtKind::Expr(Expr { kind: ExprKind::Builtin(Builtin::SiteRaise, _), .. }));
            let s = &mut b[i];
            let span = s.span;
            let mark = match &mut s.kind {
                StmtKind::Let(_, Some(x)) | StmtKind::Expr(x) | StmtKind::Return(Some(x)) => self.header(&mut [x]),
                StmtKind::Assign(a, x) | StmtKind::OpAssign(a, _, x) | StmtKind::StrAppend(a, x) => self.header(&mut [a, x]),
                StmtKind::Print { parts, .. } => self.header(&mut parts.iter_mut().collect::<Vec<_>>()),
                StmtKind::If(c, a, b) => {
                    let mark = self.header(&mut [c]);
                    self.block(a);
                    self.block(b);
                    mark
                }
                StmtKind::Loop { cond, body, step } => {
                    // The condition is evaluated again after the body moved the mark.
                    if let Some(mark) = self.header(&mut [cond]) {
                        let ty = cond.ty;
                        let span = cond.span;
                        let old = std::mem::replace(cond, number(0, span));
                        *cond = Expr { kind: ExprKind::Block(vec![mark], Box::new(old)), ty, span };
                    }
                    self.block(body);
                    self.block(step);
                    None
                }
                StmtKind::ForRange { start, end, body, .. } => {
                    let mark = self.header(&mut [start, end]);
                    self.block(body);
                    mark
                }
                StmtKind::Try { body, catches, finally } => {
                    self.block(body);
                    for c in catches {
                        self.caught.extend(c.var);
                        self.block(&mut c.body);
                        self.caught.truncate(self.caught.len() - c.var.iter().len());
                    }
                    finally.iter_mut().for_each(|b| self.block(b));
                    None
                }
                StmtKind::Block(b) => {
                    self.block(b);
                    None
                }
                StmtKind::Raise(_) if hoisted => None,
                StmtKind::Raise(x) => {
                    let mark = self.header(&mut [x]);
                    marks.extend(mark.map(|m| (i, m)));
                    self.raise(x, span, &mut |s| marks.push((i, s)));
                    None
                }
                StmtKind::Let(_, None) | StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => None,
            };
            marks.extend(mark.map(|m| (i, m)));
            // A block in an expression has a value, which a call without a result does not have.
            if let StmtKind::Expr(Expr { kind: ExprKind::Block(ss, v), ty: TypeTable::UNIT, .. }) = &mut s.kind {
                let mut ss = std::mem::take(ss);
                let v = std::mem::replace(&mut **v, number(0, span));
                ss.push(Stmt { kind: StmtKind::Expr(v), span });
                s.kind = StmtKind::Block(ss);
            }
        }
        if marks.is_empty() {
            return;
        }
        let mut out = Vec::with_capacity(b.len() + marks.len());
        let mut marks = marks.into_iter().peekable();
        for (i, s) in std::mem::take(b).into_iter().enumerate() {
            while let Some((_, m)) = marks.next_if(|m| m.0 == i) {
                out.push(m);
            }
            out.push(s);
        }
        *b = out;
    }

    /// Puts what remembers the position of a `raise` in front of it. Afterwards `x` is the variable with the error.
    fn raise(&mut self, x: &mut Expr, span: Span, before: &mut dyn FnMut(Stmt)) {
        let at = if self.in_std { 0 } else { position(self.map, span) };
        // Raising a caught error again: where it came from says more.
        let again = matches!(x.kind, ExprKind::Local(l) if self.caught.contains(&l));
        let kept = self.in_std && matches!(&x.kind, ExprKind::Unwrap { expr, .. } if matches!(expr.kind, ExprKind::Local(_)));
        let at = number(if again { -at } else if kept { KEEP } else { at }, span);
        if again && self.in_std {
            return;
        }
        let ty = x.ty;
        let error = match x.kind {
            ExprKind::Local(l) => l,
            _ => {
                let l = self.new_local("raised", ty);
                let value = std::mem::replace(x, number(0, span));
                before(Stmt { kind: StmtKind::Let(l, Some(value)), span });
                l
            }
        };
        *x = Expr { kind: ExprKind::Local(error), ty, span };
        before(unit(ExprKind::Builtin(Builtin::SiteRaise, vec![x.clone(), at]), span));
    }

    fn new_local(&mut self, name: &str, ty: TypeId) -> LocalId {
        self.locals.push(Local { name: name.into(), ty, boxed: false, mutated: false, hidden: true });
        LocalId(self.locals.len() as u32 - 1)
    }
}

/// Gives every risky call its own mark, after its arguments are evaluated.
struct Each<'m, 'a>(&'m mut Marker<'a>);

impl Visit for Each<'_, '_> {
    fn block(&mut self, b: &mut Block) {
        self.0.block(b);
    }

    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        if !self.0.is_risky(e) {
            return;
        }
        let (ty, span) = (e.ty, e.span);
        let mut before = vec![];
        // The first argument of a method that changes a struct is a place and cannot move.
        let movable = !matches!(e.kind, ExprKind::Call(f, _) if self.0.inout[f.0 as usize]);
        if let ExprKind::Call(_, args) | ExprKind::CallVirtual(_, args) = &mut e.kind {
            if movable && args.iter_mut().any(|a| self.0.find(a).other) {
                for a in args {
                    let l = self.0.new_local("arg", a.ty);
                    let (ty, span) = (a.ty, a.span);
                    let value = std::mem::replace(a, Expr { kind: ExprKind::Local(l), ty, span });
                    before.push(Stmt { kind: StmtKind::Let(l, Some(value)), span });
                }
            }
        }
        before.push(self.0.set(span));
        let call = std::mem::replace(e, number(0, span));
        *e = Expr { kind: ExprKind::Block(before, Box::new(call)), ty, span };
    }
}
