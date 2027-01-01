//! Decorated local functions that call themselves. The function needs what its decorators make of it, which gets its value
//! later:
//!
//! ```text
//! def solve(n):                            def solve(n):
//!     @memo                                    fib.slot = None
//!     def fib(k: int):                         def fib(k): return fib.slot(k)
//!         return k if k < 2                    def fib.raw(k: int): return k if k < 2 else fib.slot(k - 1) + ...
//!             else fib(k - 1) + ...            fib.slot = memo.fib(fib.raw)
//!     return fib(n)                            try: return fib(n)
//!                                              finally: fib.slot = None
//! ```
//!
//! The last part is there only if nobody can have the function when `solve` has ended. Without it the function and its slot
//! would keep each other alive.

use super::*;

/// The end of the name of the variable with what the decorators of a local function make of it
pub(super) const SLOT: &str = "slot";
/// The end of the name that a local function with decorators has for itself
pub(super) const EARLY: &str = "early";

/// The variable has its value before the first call.
pub fn is_slot(variable: &str) -> bool {
    variable.contains(MARK) && variable.ends_with(SLOT)
}

/// The slot of the function `shown`, which may be emptied in the end.
pub(super) struct Slot {
    shown: Name,
    name: Name,
}

fn slot_name(shown: &Name) -> Name {
    format!("{shown}{MARK}{SLOT}").into()
}

/// The first function of a block that uses `name`
pub(super) fn first_user(b: &Block, name: &Name) -> Option<usize> {
    b.iter().position(|s| matches!(&s.kind, StmtKind::Func(f) if scan::free_names(&f.params, &f.body).contains(name)))
}

/// The functions of a block for which `fits` holds read the variable `new` instead of `old`.
fn read_instead(b: &mut [Stmt], old: &Name, new: &Name, fits: impl Fn(&FuncDef) -> bool) {
    for s in b {
        let StmtKind::Func(f) = &mut s.kind else { continue };
        if scan::free_names(&f.params, &f.body).contains(old) && fits(f) {
            rewrite(&mut Rc::make_mut(f).body, &mut |e| {
                if matches!(&e.kind, ExprKind::Name(n) if n == old) {
                    e.kind = ExprKind::Name(new.clone());
                }
            });
        }
    }
}

/// The arguments of all calls of `f` in a block
fn calls_in(b: &Block, f: &Name) -> Vec<Vec<Arg>> {
    let mut all = vec![];
    rewrite(&mut b.clone(), &mut |e| {
        if let ExprKind::Call { callee, args } = &e.kind {
            if is_name(callee, f) {
                all.push(args.clone());
            }
        }
    });
    all
}

fn is_name(e: &Expr, n: &Name) -> bool {
    matches!(&e.kind, ExprKind::Name(m) if m == n)
}

fn none(at: Span) -> Expr {
    Expr { kind: ExprKind::None, span: at }
}

fn assign(target: Expr, value: Expr) -> Stmt {
    let at = target.span;
    stmt(StmtKind::Assign { targets: vec![target], value }, at)
}

/// `b` uses `n` only to call it or to ask for its name, and not in functions inside it, which could run later.
fn only_calls(b: &Block, n: &Name) -> bool {
    fn expr(e: &Expr, n: &Name) -> bool {
        match &e.kind {
            ExprKind::Name(m) => m != n,
            ExprKind::Attr { obj, .. } if is_name(obj, n) => true,
            ExprKind::Call { callee, args } => (is_name(callee, n) || expr(callee, n)) && args.iter().all(|a| expr(&a.value, n)),
            ExprKind::Lambda { body: LambdaBody::Block(b), .. } => !b.iter().any(|s| scan::mentions_name(s, n)),
            ExprKind::Lambda { .. } | ExprKind::GenExp { .. } => !scan::mentions(e, n),
            _ => {
                let mut fine = true;
                scan::each_child(e, &mut |x| fine = fine && expr(x, n));
                fine
            }
        }
    }
    b.iter().all(|s| match &s.kind {
        StmtKind::Func(f) => !scan::free_names(&f.params, &f.body).contains(n),
        StmtKind::Class(_) => !scan::mentions_name(s, n),
        _ => scan::stmt_exprs(s).into_iter().all(|e| expr(e, n)) && scan::child_blocks(s).into_iter().all(|b| only_calls(b, n)),
    })
}

/// A decorator that gives its function to nobody: it calls it in the function that it returns, or asks for its name.
fn gives_nothing_away(deco: &FuncDef) -> bool {
    let wrappers: Vec<&Rc<FuncDef>> = deco.body.iter().filter_map(|s| if let StmtKind::Func(f) = &s.kind { Some(f) } else { None }).collect();
    let own = deco.params.first().map(|p| &p.name.name).into_iter().chain(wrappers.iter().map(|w| &w.name.name));
    let mut names: Vec<&Name> = own.collect();
    names.dedup();
    let keeps = |e: &Expr| {
        let mut kept = false;
        // What stands in front of a dot or is called is taken out first.
        let mut e = e.clone();
        rewrite_expr(&mut e, &mut |x| match &mut x.kind {
            ExprKind::Call { callee, .. } if names.iter().any(|n| is_name(callee, n)) => **callee = none(callee.span),
            ExprKind::Attr { obj, .. } if names.iter().any(|n| is_name(obj, n)) => **obj = none(obj.span),
            ExprKind::Name(m) => kept |= names.iter().any(|n| *n == m),
            _ => {}
        });
        kept
    };
    fn fine(b: &Block, returned: bool, keeps: &dyn Fn(&Expr) -> bool) -> bool {
        b.iter().all(|s| match &s.kind {
            StmtKind::Func(f) => !f.is_async && !scan::yields(&f.body) && fine(&f.body, false, keeps),
            StmtKind::Return(Some(Expr { kind: ExprKind::Name(_), .. })) if returned => true,
            StmtKind::Class(_) => false,
            _ => !scan::stmt_exprs(s).into_iter().any(keeps) && scan::child_blocks(s).into_iter().all(|b| fine(b, returned, keeps)),
        })
    }
    let inner_fine = wrappers.iter().all(|w| !w.body.iter().any(|s| matches!(&s.kind, StmtKind::Func(_))));
    inner_fine && fine(&deco.body, true, &keeps)
}

impl Pass<'_> {
    /// `front` calls the variable with the name that this gives. `in_front`: it may stand in front of the function.
    pub(super) fn slot_of(&self, shown: &Name) -> String {
        slot_name(shown).to_string()
    }

    /// `front` calls the slot, which already stands in `out`. A local function that calls itself needs both in front of it.
    /// `count`: number of parameters
    pub(super) fn front_first(&mut self, f: (&Name, usize), front: Stmt, at: Span, simple: bool, out: &mut Block) {
        let (shown, count) = f;
        let Some(i) = first_user(out, shown) else { return out.push(front) };
        let slot = slot_name(shown);
        // Without the function in between where nothing needs its names and default values.
        read_instead(&mut out[i..], shown, &slot, |f| {
            calls_in(&f.body, shown).iter().all(|args| args.len() == count && args.iter().all(|a| a.name.is_none() && !matches!(a.value.kind, ExprKind::Star(_))))
        });
        let place = Span { hi: at.lo, ..at };
        out.splice(i..i, [assign(name(&slot, place), none(place)), front]);
        if simple {
            self.slots.push(Slot { shown: shown.clone(), name: slot });
        }
    }

    /// The same for a function with any number of arguments: `def f.early(*args): return f.slot[0](*args)`. `value`: what
    /// the decorators make of it. `place`: from the first one to the name. `called`: its name when the program runs
    pub(super) fn slot_first(&mut self, (i, shown): (usize, &Name), value: Expr, called: Option<String>, place: Span, simple: bool, out: &mut Block) {
        // Every variable, call and list has a place of its own.
        let first = Span { lo: place.hi - 1, ..place };
        let list = Span { hi: place.lo + 2, ..place };
        let (early, slot): (Name, Name) = (format!("{shown}{MARK}{EARLY}").into(), slot_name(shown));
        let named = |args: &Vec<Arg>| args.iter().any(|a| a.name.is_some());
        let names = out[i..].iter().any(|s| matches!(&s.kind, StmtKind::Func(f) if calls_in(&f.body, shown).iter().any(named)));
        read_instead(&mut out[i..], shown, &early, |_| true);
        let item = |at: Span| {
            let index = Box::new(Expr { kind: ExprKind::Int(0), span: at });
            Expr { kind: ExprKind::Index { obj: Box::new(name(&slot, at)), index }, span: at }
        };
        let mut front = method(&early, any_params(names, first), None, vec![], first);
        let run = Expr { span: Span { hi: place.lo + 1, ..place }, ..crate::callables::passed(item(first), &front) };
        let f = Rc::make_mut(&mut front);
        f.body = vec![stmt(StmtKind::Return(Some(run)), first)];
        f.decorators.extend(called.map(|n| called_mark(n, first)));
        let empty = Expr { kind: ExprKind::List(vec![none(Span { lo: place.lo + 1, ..list })]), span: list };
        out.splice(i..i, [assign(name(&slot, first), empty), stmt(StmtKind::Func(front), first)]);
        out.push(assign(item(place), value));
        out.push(assign(name(shown, place), item(place)));
        if simple {
            self.slots.push(Slot { shown: shown.clone(), name: slot });
        }
    }

    /// The decorators of a local function do not give it to anybody who could call it when the function around it has ended.
    pub(super) fn is_simple(&self, f: &FuncDef, calls: &[(Decorator, Target)]) -> bool {
        let wrapper = |t: &Target| match t {
            Target::Func(def, ..) => gives_nothing_away(def),
            _ => false,
        };
        !f.is_async && !scan::yields(&f.body) && calls.iter().all(|c| wrapper(&c.1))
    }

    /// Empties the slots from number `first` on at the end of the body of the function that they belong to.
    pub(super) fn empty_slots(&mut self, body: &mut Block, first: usize) {
        for slot in self.slots.split_off(first).into_iter().rev() {
            if !scan::yields(body) && slot.ends_with(body) {
                slot.empty(body);
            }
        }
    }
}

impl Slot {
    /// Nobody can have the function when the one with this body has ended.
    fn ends_with(&self, body: &Block) -> bool {
        let early: Name = format!("{}{MARK}{EARLY}", self.shown).into();
        let names = [&self.shown, &self.name, &early];
        let made = |f: &FuncDef| f.name.name.contains(MARK) || f.name.name.ends_with(".raw") || f.name.name.ends_with(".none");
        // `f = f.slot[0]`
        let reads_slot = |t: &[Expr], v: &Expr| is_name(&t[0], &self.shown) && matches!(&v.kind, ExprKind::Index { obj, .. } if is_name(obj, &self.name));
        body.iter().all(|s| match &s.kind {
            StmtKind::Func(f) if f.name.name == self.shown || f.name.name == early => true,
            StmtKind::Func(f) if made(f) => !f.is_async && !scan::yields(&f.body) && names.iter().all(|n| only_calls(&f.body, n)),
            StmtKind::Assign { targets, value } if self.fills(s) || reads_slot(targets, value) => true,
            _ => names.iter().all(|n| only_calls(&vec![s.clone()], n)),
        })
    }

    /// The statement that gives the slot its value, or its first one
    fn fills(&self, s: &Stmt) -> bool {
        let StmtKind::Assign { targets, .. } = &s.kind else { return false };
        matches!(&targets[0].kind, ExprKind::Index { obj, .. } if is_name(obj, &self.name)) || is_name(&targets[0], &self.name)
    }

    fn empty(&self, body: &mut Block) {
        let Some(at) = body.iter().rposition(|s| self.fills(s)) else { return };
        let StmtKind::Assign { targets, .. } = &body[at].kind else { return };
        let target = targets[0].clone();
        // `f = f.slot[0]` stands behind it.
        let end = if matches!(target.kind, ExprKind::Index { .. }) { at + 2 } else { at + 1 };
        let rest = body.split_off(end.min(body.len()));
        let Some(span) = rest.first().map(|s| s.span) else { return };
        let empty = assign(target.clone(), none(target.span));
        body.push(stmt(StmtKind::Try { body: rest, handlers: vec![], orelse: None, finally: Some(vec![empty]) }, span));
    }
}
