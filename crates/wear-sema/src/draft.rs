//! Removes what a program never uses.
//!
//! Until the end, things without a use only lose their content: their numbers stay free, so that nothing has to be
//! numbered anew several times.

use crate::walk::{walk_expr, Visit};
use wear_ir::uses::{methods, Use, Uses};
use wear_ir::*;

/// A program that can still have things without a use.
pub struct Draft {
    pub program: Program,
    pub uses: Uses,
    pub live: Live,
}

/// What the program uses, by number.
pub struct Live {
    pub funcs: Vec<bool>,
    pub globals: Vec<bool>,
    slots: Vec<bool>,
    externs: Vec<bool>,
    /// The classes of which it makes objects.
    made: Vec<bool>,
}

impl Draft {
    /// For a program that has nothing without a use.
    pub fn new(program: Program) -> Self {
        let all = |n: usize| vec![true; n];
        let (funcs, globals, slots) = (all(program.funcs.len()), all(program.globals.len()), all(program.slots.len()));
        let live = Live { funcs, globals, slots, externs: all(program.externs.len()), made: all(program.classes.len()) };
        Draft { uses: Uses::new(&program), program, live }
    }

    /// Everything that the program uses gets its final number, and the rest goes.
    pub fn done(self) -> Program {
        let Draft { program: mut p, uses, live } = self;
        let all = |v: &[bool]| v.iter().all(|x| *x);
        let mut n = Renumber { funcs: numbers(&live.funcs), slots: numbers(&live.slots), externs: numbers(&live.externs), globals: numbers(&live.globals) };
        if !(all(&live.funcs) && all(&live.slots) && all(&live.externs) && all(&live.globals)) {
            for (i, f) in p.funcs.iter_mut().enumerate() {
                let numbered = |u: &Use| matches!(u, Use::Call(_) | Use::Value(_) | Use::Virtual(_) | Use::Extern(_) | Use::Global(_));
                if live.funcs[i] && uses.of(i).iter().any(numbered) {
                    n.block(&mut f.body);
                }
            }
        }
        filter(&mut p.funcs, &live.funcs);
        filter(&mut p.slots, &live.slots);
        filter(&mut p.externs, &live.externs);
        filter(&mut p.globals, &live.globals);
        p.main.0 = n.funcs[p.main.0 as usize];
        p.uncaught = p.uncaught.map(|f| FuncId(n.funcs[f.0 as usize]));
        for k in p.key_ops.values_mut() {
            k.hash.0 = n.funcs[k.hash.0 as usize];
            k.eq.0 = n.funcs[k.eq.0 as usize];
        }
        for c in &mut p.classes {
            filter(&mut c.vtable, &live.slots);
            for f in c.vtable.iter_mut().chain([&mut c.del]).flatten() {
                f.0 = n.funcs[f.0 as usize];
            }
        }
        p
    }

    /// The same for a program of which more is unused than before.
    pub fn trim(&mut self) {
        self.live = Live::trim(&mut self.program, &mut self.uses);
    }
}

impl Live {
    /// Finds what the program uses. All other functions become empty, and classes without objects lose their methods.
    pub fn trim(p: &mut Program, uses: &mut Uses) -> Self {
        let live = Reach::find(p, uses);
        for f in 0..p.funcs.len() {
            if !live.funcs[f] && !p.funcs[f].body.is_empty() {
                p.funcs[f].body = vec![];
                uses.update(p, f);
            }
        }
        for (c, _) in p.classes.iter_mut().zip(&live.made).filter(|(_, made)| !**made) {
            c.vtable.fill(None);
            c.del = None;
        }
        live
    }
}

struct Reach<'a> {
    p: &'a Program,
    methods: Vec<Vec<(ClassId, FuncId)>>,
    live: Live,
    todo: Vec<FuncId>,
}

impl<'a> Reach<'a> {
    fn find(p: &'a Program, uses: &Uses) -> Live {
        let live = Live {
            funcs: vec![false; p.funcs.len()],
            globals: vec![false; p.globals.len()],
            slots: vec![false; p.slots.len()],
            externs: vec![false; p.externs.len()],
            made: vec![false; p.classes.len()],
        };
        let mut r = Reach { p, methods: methods(p), live, todo: vec![] };
        r.func(p.main);
        p.uncaught.into_iter().for_each(|f| r.func(f));
        for (i, f) in p.funcs.iter().enumerate() {
            if f.export.is_some() {
                r.func(FuncId(i as u32));
            }
        }
        for k in p.key_ops.values() {
            r.func(k.hash);
            r.func(k.eq);
        }
        while let Some(f) = r.todo.pop() {
            for u in uses.of(f.0 as usize) {
                match u {
                    Use::Call(f) | Use::Value(f) => r.func(*f),
                    Use::Virtual(s) => r.slot(*s),
                    Use::Extern(x) => r.live.externs[x.0 as usize] = true,
                    Use::Global(g) => r.live.globals[g.0 as usize] = true,
                    Use::New(c) => r.class(*c),
                    Use::Closure | Use::Change(_) => {}
                }
            }
        }
        r.live
    }

    fn func(&mut self, f: FuncId) {
        if !std::mem::replace(&mut self.live.funcs[f.0 as usize], true) {
            self.todo.push(f);
        }
    }

    fn slot(&mut self, s: SlotId) {
        if std::mem::replace(&mut self.live.slots[s.0 as usize], true) {
            return;
        }
        for (c, f) in std::mem::take(&mut self.methods[s.0 as usize]) {
            if self.live.made[c.0 as usize] {
                self.func(f);
            }
        }
    }

    fn class(&mut self, c: ClassId) {
        if std::mem::replace(&mut self.live.made[c.0 as usize], true) {
            return;
        }
        let class = &self.p.classes[c.0 as usize];
        class.del.into_iter().for_each(|f| self.func(f));
        for (s, f) in class.vtable.iter().enumerate() {
            if let (true, Some(f)) = (self.live.slots[s], f) {
                self.func(*f);
            }
        }
    }
}

struct Renumber {
    funcs: Vec<u32>,
    slots: Vec<u32>,
    externs: Vec<u32>,
    globals: Vec<u32>,
}

impl Visit for Renumber {
    fn expr(&mut self, e: &mut Expr) {
        walk_expr(self, e);
        match &mut e.kind {
            ExprKind::Call(f, _) | ExprKind::FuncRef(f) | ExprKind::Closure { func: f, .. } => f.0 = self.funcs[f.0 as usize],
            ExprKind::CallVirtual(s, _) => s.0 = self.slots[s.0 as usize],
            ExprKind::CallExtern(x, _) => x.0 = self.externs[x.0 as usize],
            ExprKind::Global(g) => g.0 = self.globals[g.0 as usize],
            _ => {}
        }
    }
}

fn numbers(keep: &[bool]) -> Vec<u32> {
    let mut n = 0;
    keep.iter()
        .map(|k| {
            n += u32::from(*k);
            n.wrapping_sub(1)
        })
        .collect()
}

fn filter<T>(v: &mut Vec<T>, keep: &[bool]) {
    let mut it = keep.iter();
    v.retain(|_| it.next().copied().unwrap_or(false));
}
