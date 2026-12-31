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
        self.ctxs.get(self.cur).map_or(0, |c| self.insts[c.inst.ix()].trace)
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
        if !self.pending.iter().any(|l| self.lambdas[l.ix()].arity.is_some()) {
            return false;
        }
        let f = self.t.zonk(f);
        let mut again = false;
        for id in self.pending.clone() {
            let l = &self.lambdas[id.ix()];
            let Some((least, most)) = l.arity else { continue };
            let (ctx, at, found, ty) = (l.ctx, l.span, l.params.len(), self.t.func(l.params.clone(), l.ret));
            if self.t.zonk(ty) != f || count < least || count > most {
                continue;
            }
            if count == found {
                self.lambdas[id.ix()].arity = None;
                continue;
            }
            self.arities.insert((self.insts[self.ctxs[ctx].inst.ix()].trace, at), count);
            self.again_from(ctx, span);
            again = true;
        }
        again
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
        let mut found: HashMap<Site, Option<Learned>> = HashMap::new();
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
        if matches!(r.guess, Guess::Untried) && self.guess(s, r) {
            return Next::Again;
        }
        self.hopeless.extend(self.put_off[s.put_off..].iter().map(|o| o.at));
        Next::Again
    }

    /// Unknown types that a variable, a result or a field has, so that the program has to say what
    /// they are. What depends on an argument of unknown type is up to the caller.
    pub(super) fn named_vars(&self, first: usize) -> Vec<u32> {
        let mut named: Vec<u32> = vec![];
        let of = |vars: &[VarInfo<'a>], out: &mut Vec<u32>| {
            for v in vars.iter().filter(|v| !matches!(v.kind, VarKind::Temp | VarKind::Param)) {
                self.t.free_vars(v.ty, out);
            }
        };
        if let Some(cx) = self.ctxs.get(self.cur).filter(|c| !self.is_std_inst(&self.insts[c.inst.ix()])) {
            of(&cx.vars, &mut named);
        }
        for i in self.insts[first..].iter().filter(|i| !self.is_std_inst(i)) {
            let (mut inside, mut given) = (vec![], vec![]);
            self.t.free_vars(i.ret, &mut inside);
            if let Some(b) = &i.body {
                of(&b.vars, &mut inside);
            }
            i.params.iter().for_each(|p| self.t.free_vars(*p, &mut given));
            named.extend(inside.into_iter().filter(|v| !given.contains(v)));
        }
        for g in &self.globals {
            self.t.free_vars(g.ty, &mut named);
        }
        for n in self.noms.iter().flatten() {
            // `Box[?]` has a `list[?]` because of its own type argument, which stands somewhere else, too.
            let (mut inside, mut given) = (vec![], vec![]);
            n.fields.iter().for_each(|f| self.t.free_vars(f.1, &mut inside));
            n.args.iter().for_each(|a| self.t.free_vars(*a, &mut given));
            named.extend(inside.into_iter().filter(|v| !given.contains(v)));
        }
        named
    }

    /// Tries `int` for types that nothing named depends on: `total([])`.
    fn guess(&mut self, s: &Snapshot, r: &mut Rounds) -> bool {
        let named = self.named_vars(s.insts);
        let mut sites = vec![];
        for o in &self.put_off[s.put_off..] {
            let v = o.var().filter(|v| self.t.vars[*v as usize].bound.is_none() && (!named.contains(v) || self.is_unused_rest(*v)));
            let Some(v) = v else { continue };
            sites.extend(self.sites[s.sites..].iter().filter(|x| self.t.open_var(x.1) == Some(v)).map(|x| x.0));
        }
        if sites.is_empty() {
            return false;
        }
        self.set_guess(&sites, true);
        r.guess = Guess::Tried { sites, uses: self.put_off[s.put_off..].iter().map(|o| o.at).collect() };
        true
    }

    /// The type of the elements of `*args` or `**options` in a call without any.
    pub(super) fn is_unused_rest(&self, v: u32) -> bool {
        self.sites.iter().any(|x| x.0 .2 == super::calls::REST_SLOT && self.t.open_var(x.1) == Some(v))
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
