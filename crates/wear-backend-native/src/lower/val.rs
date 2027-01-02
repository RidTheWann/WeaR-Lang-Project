//! What is known about the value of an expression.

use crate::mir::{Sym, F, V};
use std::ops::Deref;
use wear_ir::{LocalId, TypeId};

/// One leaf of a value, see [`crate::layout`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum X {
    V(V),
    /// An integer, a pointer to constant data, or null.
    I(i64),
    F(f64, F),
    /// Address of a function or of a variable of the runtime.
    S(Sym),
}

/// Leaves of one value: almost always one or two.
#[derive(Clone, Debug)]
pub enum Xs {
    Few(u8, [X; 2]),
    Many(Vec<X>),
}

impl Xs {
    pub fn new() -> Xs {
        Xs::Few(0, [X::I(0); 2])
    }

    pub fn one(x: X) -> Xs {
        Xs::Few(1, [x; 2])
    }

    pub fn push(&mut self, x: X) {
        match self {
            Xs::Few(n, a) if *n < 2 => {
                a[*n as usize] = x;
                *n += 1;
            }
            Xs::Few(_, a) => *self = Xs::Many(vec![a[0], a[1], x]),
            Xs::Many(v) => v.push(x),
        }
    }
}

impl Deref for Xs {
    type Target = [X];
    fn deref(&self) -> &[X] {
        match self {
            Xs::Few(n, a) => &a[..*n as usize],
            Xs::Many(v) => v,
        }
    }
}

impl FromIterator<X> for Xs {
    fn from_iter<I: IntoIterator<Item = X>>(items: I) -> Xs {
        let mut xs = Xs::new();
        items.into_iter().for_each(|x| xs.push(x));
        xs
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Own {
    /// Not a reference.
    None,
    /// Someone else keeps it alive.
    Borrowed,
    /// Must be consumed exactly once.
    Owned,
}

/// Whose registers the leaves are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Regs {
    /// Only this value's.
    Fresh,
    /// Those of a variable that keeps its value.
    Local,
    /// Those of a variable that is assigned somewhere.
    Mutable,
}

#[derive(Clone, Debug)]
pub struct Val {
    pub ty: TypeId,
    pub x: Xs,
    pub own: Own,
    pub regs: Regs,
    /// Owned value that is registered in `live`.
    pub temp: Option<u32>,
    /// Entries of `live` to release after the value was used. Only references have them.
    pub holds: Vec<u32>,
    /// Types of the slots a borrowed reference was read from; empty: nothing can end its life.
    pub slots: Vec<TypeId>,
    /// Owned locals that keep the value alive.
    pub uses: Vec<LocalId>,
    /// Static object, needs no counting.
    pub fixed: bool,
    /// The last use of this local; the reference can be moved out of it.
    pub movable: Option<LocalId>,
}

impl Val {
    pub fn new(ty: TypeId, x: Xs, own: Own) -> Val {
        Val {
            ty,
            x,
            own,
            regs: Regs::Fresh,
            temp: None,
            holds: vec![],
            slots: vec![],
            uses: vec![],
            fixed: false,
            movable: None,
        }
    }

    /// A number or another value without references.
    pub fn plain(ty: TypeId, x: X) -> Val {
        Val::new(ty, Xs::one(x), Own::None)
    }

    /// A static object.
    pub fn fixed(ty: TypeId, x: X) -> Val {
        Val { fixed: true, ..Val::new(ty, Xs::one(x), Own::Borrowed) }
    }
}
