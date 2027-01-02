//! Types that become known later than they are needed.
//!
//! `counts = {}` says nothing about the entries, and `counts[w] += 1` in the first branch comes
//! before `counts[w] = 1` in the second one. Such a use is *put off*: checking goes on with a
//! placeholder, and when the body is through, the types of all the places where something of
//! unknown type was created (`Site`) are written down and the body is checked again with them. When
//! the function itself does not tell, the function that called it may. A use that is still open at
//! the very end is an error, which the last round reports as if nothing had been put off.

use super::*;
use std::collections::hash_map::DefaultHasher;
use std::fmt::Write;
use std::hash::{Hash, Hasher};

/// A place that creates a type variable: the instance (`Inst::trace`), the place in the source
/// text, and a number for places that create several.
pub type Site = (u64, Span, u32);

/// A use that was put off.
#[derive(Clone, Copy)]
pub struct Open {
    waits: Waits,
    at: (u64, Span),
}

#[derive(Clone, Copy)]
enum Waits {
    /// For the type of a variable.
    Type(u32),
    /// For a new round of the code with this index in `ctxs`, which can use what is known now.
    Round(usize),
}

impl Open {
    fn var(&self) -> Option<u32> {
        match self.waits {
            Waits::Type(v) => Some(v),
            Waits::Round(_) => None,
        }
    }
}

/// What an earlier round found out about a site or a variable.
#[derive(Clone)]
pub struct Learned {
    pub(super) known: Known,
    /// Trace of the instances that own the literals in it.
    owners: Vec<(u32, u64)>,
}

/// What the rounds of one instance have in common.
#[derive(Default)]
pub struct Rounds {
    count: u32,
    /// Variables of the callers that this body gives a type.
    early: Vec<(u32, Learned)>,
    guess: Guess,
}

/// Elements of `[]` in `total([])` that nothing will ever tell: any type will do, if it works.
#[derive(Default)]
enum Guess {
    #[default]
    Untried,
    Tried {
        sites: Vec<Site>,
        uses: Vec<(u64, Span)>,
    },
    /// It led to this number of errors.
    Failed {
        sites: Vec<Site>,
        uses: Vec<(u64, Span)>,
        errors: usize,
    },
    Settled,
}

/// Code that was left out because it seemed to get no values.
pub struct Skipped {
    pub ty: Ty,
    at: (u64, Span),
    /// Where the unknown type comes from.
    sites: Vec<(Site, Ty)>,
}

pub enum Next {
    /// The result counts (or the caller decides).
    Done,
    /// Check the body again.
    Again,
    /// Other functions may still tell.
    Wait,
}

/// Rounds in which something new was found out; more than any sane program needs.
const MAX_ROUNDS: u32 = 24;

impl<'a> Checker<'a> {
    pub(super) fn trace(&self) -> u64 {
        self.ctxs.get(self.cur).map_or(0, |c| self.trace_within(self.insts[c.inst.ix()].trace, &c.env))
    }

    /// That of the code which makes the closure.
    fn made_at(&self, id: LamId) -> u64 {
        let l = &self.lambdas[id.ix()];
        let base = self.insts[self.ctxs[l.ctx].inst.ix()].trace;
        l.env.as_ref().map_or(base, |e| self.trace_within(base, &e.0))
    }

    /// That of the code inside the closure.
    pub(super) fn lam_trace(&self, id: LamId) -> u64 {
        match self.lambdas[id.ix()].version {
            0 => self.made_at(id),
            v => self.made_at(id).rotate_left(7) ^ v,
        }
    }

    /// The name of an instance does not show the types that stand for its type parameters. Classes of two modules
    /// may have the same name.
    pub(super) fn told_apart(&self, name: &str, generics: &[(Name, Ty)]) -> String {
        let mut out = name.to_string();
        for (_, t) in generics {
            let mut decls = vec![];
            self.t.decls(*t, &mut decls);
            _ = write!(out, "[{} {decls:?}]", self.show(*t));
        }
        out
    }

    /// Identifies an instance in the same way in every round. Types that are not known yet do not
    /// tell instances apart, so then the call does.
    pub(super) fn trace_of(&self, name: &str, def: Span, at: Span) -> u64 {
        let mut h = DefaultHasher::new();
        (name, def).hash(&mut h);
        if name.contains('?') {
            (at, self.trace()).hash(&mut h);
        }
        h.finish()
    }

    /// The names made by `decorate.rs`, such as `f.raw`, stand at the same place as `f` and are shown like it.
    pub(super) fn trace_of_func(&self, name: &str, def: &ast::FuncDef, at: Span) -> u64 {
        self.trace_of(&format!("{name} {}", def.name.name), def.name.span, at)
    }

    /// A type that is not known at this place, unless an earlier round has found it out.
    pub fn open(&mut self, span: Span, slot: u32) -> Ty {
        self.open_at((self.trace(), span, slot))
    }

    pub(super) fn open_at(&mut self, site: Site) -> Ty {
        let from = self.t.vars.len() as u32;
        let t = match self.hints.get(&site) {
            Some(k) => {
                let k = k.clone();
                self.renewed(&k)
            }
            None => self.t.fresh(),
        };
        self.sites.push((site, t, from..self.t.vars.len() as u32));
        t
    }

    fn renewed(&mut self, k: &Learned) -> Ty {
        let json = self.json_type().unwrap_or(INT);
        let (ctxs, insts, global, dynamic) = (&self.ctxs, &self.insts, &self.global_promos, &self.global_dynamic);
        self.t.renew(&k.known, &mut |t, origins| {
            let mut now = vec![];
            for o in origins {
                match o.owner {
                    Owner::Program => {
                        if dynamic.contains(&o.span) {
                            return json;
                        }
                        if global.contains(&o.span) {
                            return FLOAT;
                        }
                        now.push(*o);
                    }
                    Owner::Inst(i) => {
                        let trace = k.owners.iter().find(|x| x.0 == i).map(|x| x.1);
                        let Some(c) = ctxs.iter().rev().find(|c| Some(insts[c.inst.ix()].trace) == trace) else { continue };
                        if c.promos.dynamic.contains(&o.span) {
                            return json;
                        }
                        if c.promos.lits.contains(&o.span) {
                            return FLOAT;
                        }
                        now.push(Origin { span: o.span, owner: Owner::Inst(c.inst.0) });
                    }
                }
            }
            t.literal_type(now)
        })
    }

    pub(super) fn learned(&mut self, t: Ty) -> Option<Learned> {
        if self.t.open_var(t).is_some() || self.t.has_error(t) {
            return None;
        }
        let known = self.t.capture(t);
        let mut owners = vec![];
        for o in known.lits.iter().flat_map(|l| &l.1) {
            if let Owner::Inst(i) = o.owner {
                if !owners.iter().any(|x: &(u32, u64)| x.0 == i) {
                    owners.push((i, self.insts[i as usize].trace));
                }
            }
        }
        Some(Learned { known, owners })
    }

    /// Code needs to know more about `ty`, which is not known yet. True: go on without, everything
    /// here is checked again. False: there is no hope, report it.
    pub fn put_off(&mut self, ty: Ty, span: Span) -> bool {
        let mut vars = vec![];
        self.t.free_vars(ty, &mut vars);
        let Some(var) = vars.into_iter().find(|v| self.t.vars[*v as usize].origins.is_empty()) else { return false };
        let at = (self.trace(), span);
        if self.hopeless.contains(&at) {
            return false;
        }
        self.put_off.push(Open { waits: Waits::Type(var), at });
        self.t.loose = true;
        true
    }

    /// The unknown type in `ty` without which there is no value of type `ty`. Every value has a type
    /// that is known in the end, so code that gets such a value never runs.
    pub(super) fn missing_value(&self, ty: Ty) -> Option<u32> {
        match self.t.get(ty) {
            TyK::Var(_) => self.t.open_var(ty),
            TyK::Tuple(ts) => ts.iter().find_map(|t| self.missing_value(*t)),
            _ => None,
        }
    }

    /// The body of the loop over elements of type `ty` at `span` never runs, or that of the closure
    /// with a parameter of this type.
    pub(super) fn is_idle(&mut self, ty: Ty, trace: u64, ctx: usize, span: Span) -> bool {
        let inst = self.ctxs[ctx].inst.ix();
        let at = (trace, span);
        let idle = match (self.idle.get(&at), self.missing_value(ty)) {
            _ if self.awake.contains(&at) => false,
            (Some(_), Some(v)) => {
                let sites = self.sites.iter().filter(|s| self.t.mentions(s.1, v)).map(|s| (s.0, s.1)).collect();
                self.skipped.push(Skipped { ty, at, sites });
                true
            }
            (Some(guess), None) => *guess && self.may_be_guess(ty),
            (None, Some(_)) => {
                self.open_code.push((ty, at));
                false
            }
            (None, None) => false,
        };
        self.insts[inst].idle |= idle;
        idle
    }

    /// Skipped code whose values have got a type after all, from code that was checked later: everything
    /// starts again with these types.
    pub(super) fn wake_skipped(&mut self) {
        for s in std::mem::take(&mut self.skipped) {
            if self.missing_value(s.ty).is_some() || self.t.has_error(s.ty) {
                continue;
            }
            if self.pass > widen::MAX_PASSES {
                self.diags.push(
                    Diag::error(s.at.1, "the type of this value is known too late", "tipe nilai ini baru diketahui belakangan")
                        .help("add a type annotation where the value is created", "beri anotasi tipe di tempat nilai ini dibuat"),
                );
                continue;
            }
            self.awake.insert(s.at);
            self.start_again = true;
            for (site, ty) in s.sites {
                if let Some(k) = self.learned(ty) {
                    self.widened.insert(site, k);
                }
            }
        }
    }

    fn may_be_guess(&self, ty: Ty) -> bool {
        match self.t.get(ty) {
            TyK::Tuple(ts) => ts.iter().any(|t| self.may_be_guess(*t)),
            t => matches!(t, TyK::Int(_)),
        }
    }

    /// Types that are still unknown and that some code waits for.
    fn waiting_types(&mut self, s: &Snapshot) -> Vec<u32> {
        let vars: Vec<u32> = self.put_off[s.put_off..].iter().filter_map(Open::var).collect();
        let types: Vec<Ty> = vars.into_iter().map(|v| self.t.mk(TyK::Var(v))).collect();
        types.into_iter().filter_map(|t| self.t.open_var(t)).collect()
    }

    /// Finds loops and closures that wait for the type of values that nobody gives them.
    fn find_idle(&mut self, s: &Snapshot) -> bool {
        let waiting = self.waiting_types(s);
        let found: Vec<_> = self.open_code[s.open_code..]
            .iter()
            .filter(|(ty, _)| self.missing_value(*ty).is_some_and(|v| waiting.contains(&v)))
            .map(|l| l.1)
            .collect();
        let before = self.idle.len();
        for at in found {
            self.idle.entry(at).or_insert(false);
        }
        self.idle.len() > before
    }

    /// The code of `ctxs[ctx]` has to be checked again with what is known now.
    pub(super) fn again_from(&mut self, ctx: usize, span: Span) {
        self.put_off.push(Open { waits: Waits::Round(ctx), at: (self.trace(), span) });
        self.t.loose = true;
    }

    pub(super) fn is_hopeless(&self, span: Span) -> bool {
        self.hopeless.contains(&(self.trace(), span))
    }

    /// A function value of type `f` is called with `count` arguments. The name of a function that
    /// can take different numbers of arguments (`max` in `reduce(max, xs)`) means this one from now
    /// on. True when the code with the name has to be checked again.
    pub(super) fn settle_arity(&mut self, f: Ty, count: usize, span: Span) -> bool {
        // `list` may have been given up already: methods of derived classes are checked last.
        let makers = (0..self.lambdas.len() as u32).map(LamId).filter(|l| count == 0 && self.lambdas[l.ix()].or_none);
        let mut all: Vec<LamId> = makers.collect();
        all.extend(self.pending.iter().filter(|l| self.lambdas[l.ix()].arity.is_some()));
        if all.is_empty() {
            return false;
        }
        let f = self.t.zonk(f);
        let mut again = false;
        for id in all {
            let l = &self.lambdas[id.ix()];
            if l.ctx >= self.ctxs.len() {
                continue;
            }
            let Some((least, most)) = l.arity.or(l.or_none.then_some((0, 1))) else { continue };
            let (ctx, at, found, ty) = (l.ctx, l.span, l.params.len(), self.t.func(l.params.clone(), l.ret));
            if self.t.zonk(ty) != f || count < least || count > most {
                continue;
            }
            if count == found {
                self.lambdas[id.ix()].arity = None;
                continue;
            }
            self.arities.insert((self.made_at(id), at), count);
            self.again_from(ctx, span);
            again = true;
        }
        if again {
            // The next round must not learn the old type, for example for the field that holds the function.
            for i in 0..self.sites.len() {
                if self.t.zonk(self.sites[i].1) == f {
                    self.sites[i].1 = ERROR;
                    self.hints.remove(&self.sites[i].0);
                }
            }
        }
        again
    }

    /// Whether `f` is a function that is called with `count` arguments, some of them for parameters with default values,
    /// and nobody knows it yet.
    pub(super) fn needs_count(&mut self, f: Ty, count: usize) -> bool {
        self.pending.clone().into_iter().any(|id| {
            let l = &self.lambdas[id.ix()];
            if !l.arity.is_some_and(|(_, most)| count > l.params.len() && count <= most) {
                return false;
            }
            let ty = self.t.func(l.params.clone(), l.ret);
            self.t.zonk(ty) == self.t.zonk(f)
        })
    }

    /// `f` is a function with default values, and no call has told how many arguments it gets.
    pub(super) fn open_count(&mut self, f: Ty) -> bool {
        self.pending.clone().into_iter().any(|id| {
            let l = &self.lambdas[id.ix()];
            l.arity.is_some() && {
                let ty = self.t.func(l.params.clone(), l.ret);
                self.t.zonk(ty) == self.t.zonk(f)
            }
        })
    }

    pub(super) fn is_func(&mut self, t: Ty) -> bool {
        let t = self.concrete(t);
        matches!(self.t.get(t), TyK::Func(..))
    }

    pub(super) fn known_arity(&self, span: Span) -> Option<usize> {
        self.arities.get(&(self.trace(), span)).copied()
    }

    /// Writes down what this round has found out. True when the next one will know more about
    /// something that was put off.
    fn learn(&mut self, s: &Snapshot, early: &mut Vec<(u32, Learned)>) -> bool {
        let cur = self.cur;
        let ready = self.put_off[s.put_off..].iter().any(|o| matches!(o.waits, Waits::Round(c) if c == cur));
        let open: Vec<u32> = self.put_off[s.put_off..].iter().filter_map(Open::var).collect();
        let var = |s: &mut Self, v: u32| s.t.mk(TyK::Var(v));
        let any = ready || open.iter().any(|v| {
            let t = var(self, *v);
            self.t.open_var(t).is_none() && !self.t.has_error(t)
        });
        if !any {
            return false;
        }
        // One site may be checked more than once; two different answers are none.
        let mut found: HashMap<Site, Option<Learned>> = HashMap::default();
        for i in s.sites..self.sites.len() {
            let (site, ty, _) = self.sites[i];
            let Some(k) = self.learned(ty) else { continue };
            let same = match found.get(&site) {
                None => true,
                Some(None) => false,
                Some(Some(old)) => {
                    let same = self.t.show(old.known.ty) == self.t.show(k.known.ty);
                    if same {
                        continue;
                    }
                    false
                }
            };
            found.insert(site, same.then_some(k));
        }
        if ready && std::mem::take(&mut self.outdated) {
            // `out` in `def take(xs)` was a `list[int]` before the field that `xs` reads became a `Json`.
            for i in s.sites..self.sites.len() {
                let site = self.sites[i].0;
                if !self.widened.contains_key(&site) && self.hints.get(&site).is_some_and(|k| !self.mentions_json(k.known.ty)) {
                    self.hints.remove(&site);
                }
            }
            found.retain(|_, k| k.as_ref().is_some_and(|k| self.mentions_json(k.known.ty)));
        }
        for vague in [false, true] {
            let mut new = false;
            for (site, k) in &found {
                let Some(k) = k.as_ref().filter(|k| vague || !k.known.vague) else { continue };
                if self.hints.get(site).is_none_or(|old| self.is_better(k, old)) {
                    self.hints.insert(*site, k.clone());
                    new = true;
                }
            }
            for v in open.iter().copied().filter(|v| (*v as usize) < s.vars_total) {
                let t = var(self, v);
                let Some(k) = self.learned(t).filter(|k| vague || !k.known.vague) else { continue };
                match early.iter().position(|e| e.0 == v) {
                    Some(i) if self.is_better(&k, &early[i].1) => early[i].1 = k,
                    Some(_) => continue,
                    None => early.push((v, k)),
                }
                new = true;
            }
            if new {
                return true;
            }
        }
        ready
    }

    fn is_better(&self, new: &Learned, old: &Learned) -> bool {
        self.t.weight(&new.known) > self.t.weight(&old.known)
    }

    /// Gives the variables of the callers the types that an earlier round has found.
    pub(super) fn apply_early(&mut self, s: &Snapshot, r: &Rounds) {
        for (v, k) in &r.early {
            // When the caller is checked again too, it can start with this type.
            for i in 0..s.sites {
                let (site, ty, _) = self.sites[i];
                if self.t.open_var(ty) == Some(*v) && self.hints.get(&site).is_none_or(|old| self.is_better(k, old)) {
                    self.hints.insert(site, k.clone());
                }
            }
        }
        for (v, k) in &r.early {
            let t = self.renewed(k);
            let v = self.t.mk(TyK::Var(*v));
            self.t.unify(v, t);
        }
    }

    /// Decides what happens after a round. The context of the instance still exists.
    pub(super) fn next_round(&mut self, id: InstId, s: &Snapshot, r: &mut Rounds) -> Next {
        let outermost = self.ctxs.len() == 1;
        if self.put_off.len() == s.put_off {
            return if outermost { self.judge_guess(s, r) } else { Next::Done };
        }
        r.count += 1;
        if r.count < MAX_ROUNDS && self.learn(s, &mut r.early) {
            return Next::Again;
        }
        if !outermost {
            return Next::Done;
        }
        // Functions that this one calls and that are checked later.
        let mut at = s.queue;
        while at < self.queue.len() {
            let q = self.queue[at];
            at += 1;
            if self.insts[q.ix()].state == InstState::Queued {
                self.check_inst(q);
            }
        }
        if r.count < MAX_ROUNDS && self.learn(s, &mut r.early) {
            return Next::Again;
        }
        if !self.closing && matches!(self.insts[id.ix()].kind, InstKind::Fn(_)) {
            return Next::Wait;
        }
        if self.find_idle(s) {
            return Next::Again;
        }
        if matches!(r.guess, Guess::Untried) && self.guess(s, r) {
            return Next::Again;
        }
        self.hopeless.extend(self.put_off[s.put_off..].iter().map(|o| o.at));
        Next::Again
    }

    /// Tries `int` for types that nothing will tell any more: `total([])`.
    fn guess(&mut self, s: &Snapshot, r: &mut Rounds) -> bool {
        // A function whose result is unknown never returns: `def f(n): return f(n - 1) + 1`. A field of unknown type never
        // gets a value. Both are mistakes.
        let never_there = |s: &Self, v: u32| {
            let user = |i: &Inst| matches!(i.kind, InstKind::Fn(f) if !s.d.func(f).is_std);
            let given = |i: &Inst| i.params.iter().any(|p| s.t.occurs(v, *p));
            let empty = |n: &Nom| n.fields.iter().any(|f| s.t.open_var(f.1) == Some(v)) && !n.args.iter().any(|a| s.t.occurs(v, *a));
            s.insts.iter().any(|i| user(i) && s.t.open_var(i.ret) == Some(v) && !given(i)) || s.noms.iter().flatten().any(empty)
        };
        let mut waiting = self.waiting_types(s);
        waiting.retain(|v| !never_there(self, *v));
        let is_waiting = |t: Ty| self.t.open_var(t).is_some_and(|v| waiting.contains(&v));
        let sites: Vec<Site> = self.sites[s.sites..].iter().filter(|x| is_waiting(x.1) && !self.hints.contains_key(&x.0)).map(|x| x.0).collect();
        if sites.is_empty() {
            return false;
        }
        self.set_guess(&sites, true);
        r.guess = Guess::Tried { sites, uses: self.put_off[s.put_off..].iter().map(|o| o.at).collect() };
        true
    }

    fn set_guess(&mut self, sites: &[Site], on: bool) {
        for s in sites {
            if on {
                let known = self.t.capture(INT);
                self.hints.insert(*s, Learned { known, owners: vec![] });
            } else {
                self.hints.remove(s);
            }
        }
    }

    /// The variant with fewer errors counts; without errors that is the one with the guess.
    fn judge_guess(&mut self, s: &Snapshot, r: &mut Rounds) -> Next {
        if matches!(r.guess, Guess::Untried | Guess::Settled) {
            return Next::Done;
        }
        let errors = |s: &Self, from: usize| {
            let all = s.insts[from..].iter().flat_map(|i| &i.diags).chain(&s.cxr().diags);
            all.filter(|d| d.is_error()).count()
        };
        let n = errors(self, s.insts);
        match std::mem::replace(&mut r.guess, Guess::Settled) {
            // Code that never runs need not fit to the guess.
            Guess::Tried { sites, uses } if n > 0 && self.idle.values().any(|known| !known) => {
                self.idle.values_mut().for_each(|known| *known = true);
                r.guess = Guess::Tried { sites, uses };
                Next::Again
            }
            Guess::Tried { sites, uses } if n > 0 => {
                self.set_guess(&sites, false);
                self.hopeless.extend(uses.iter().copied());
                r.guess = Guess::Failed { sites, uses, errors: n };
                Next::Again
            }
            Guess::Failed { sites, uses, errors } if n > errors => {
                self.set_guess(&sites, true);
                uses.iter().for_each(|u| {
                    self.hopeless.remove(u);
                });
                Next::Again
            }
            _ => Next::Done,
        }
    }
}
