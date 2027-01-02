//! Makes MIR faster and smaller, in time that is linear in its size.
//!
//! * [`inline`]: calls of small functions become their code
//! * [`loops`]: a loop tests its condition at the end, and does once in front of it what stays the same
//! * [`facts`]: what was computed, loaded or checked already is not done again
//! * [`sweep`]: what nobody needs disappears
//!
//! # What may be assumed
//!
//! Registers that are assigned once have the same value wherever they are used, because their definition comes
//! before every use. What a store can change depends on the class of memory ([`Mem`]) and on the offset in the object,
//! because objects never overlap. Calls can change everything that is not constant, unless they are known to be
//! harmless, see [`touch`].

pub mod facts;
pub mod flow;
pub mod inline;
pub mod loops;
pub mod sweep;
pub mod tidy;
pub mod touch;

use crate::mir::*;
use flow::Flow;
use tidy::tidy;

/// What is known about the whole program.
pub struct Context<'a> {
    funs: &'a [Fun],
    small: Vec<bool>,
    /// No class has a `__del__`: the end of an object changes nothing else that the program can look at.
    quiet: bool,
}

impl<'a> Context<'a> {
    pub fn new(funs: &'a [Fun], quiet: bool) -> Context<'a> {
        Context { funs, small: funs.iter().enumerate().map(|(i, f)| inline::is_small(f, i as u32)).collect(), quiet }
    }
}

impl Context<'_> {
    pub fn fun(&self, i: usize) -> &Fun {
        &self.funs[i]
    }
}

/// The function with number `me`, optimised.
pub fn run(me: usize, cx: &Context) -> Fun {
    let mut f = cx.funs[me].clone();
    if let Some(order) = inline::run(&mut f, me, cx) {
        f.blocks = tidy(std::mem::take(&mut f.blocks), &order);
    }
    let mut flow = Flow::new(&f);
    let mut order: Vec<B> = (0..f.blocks.len() as u32).map(B).collect();
    if !flow.loops.is_empty() {
        order = loops::prepare(&mut f, &flow);
        flow = Flow::new(&f);
        loops::hoist(&mut f, &flow, cx.quiet);
    }
    facts::run(&mut f, &flow, cx.quiet);
    sweep::run(&mut f, &flow);
    f.blocks = tidy(std::mem::take(&mut f.blocks), &order);
    f
}
