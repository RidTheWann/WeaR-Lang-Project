//! Instructions for whole values: loading, storing, counting.

use super::build::Build;
use super::val::{Xs, X};
use super::Unit;
use crate::layout::{Count, Layout, Leaf};
use crate::mir::*;
use crate::rt::Rt;

pub struct Emit<'a> {
    pub u: &'a Unit<'a>,
    pub b: Build,
}

/// The register class and the width of a leaf.
pub fn float_width(k: Kind) -> F {
    if k == Kind::F32 { F::F32 } else { F::F64 }
}

pub fn fits(n: i64) -> Option<i32> {
    i32::try_from(n).ok()
}

/// The zero of a leaf.
pub fn zero(k: Kind) -> X {
    match k.class() {
        Class::Int => X::I(0),
        Class::Float => X::F(0.0, float_width(k)),
    }
}

impl<'a> Emit<'a> {
    pub fn new(u: &'a Unit<'a>, name: String) -> Emit<'a> {
        Emit { u, b: Build::new(name) }
    }

    /// The value in a register.
    pub fn reg(&mut self, x: X) -> V {
        match x {
            X::V(v) => v,
            X::I(n) => {
                let d = self.b.int();
                self.b.inst(Inst::Int { d, v: n });
                d
            }
            X::F(f, w) => {
                let d = self.b.float();
                self.b.inst(Inst::Float { d, v: f, w });
                d
            }
            X::S(s) => self.b.lea(Addr::sym(s, 0)),
        }
    }

    pub fn opnd(&mut self, x: X) -> Opnd {
        match x {
            X::I(n) if fits(n).is_some() => Opnd::I(n as i32),
            x => Opnd::V(self.reg(x)),
        }
    }

    pub fn arg(&mut self, x: X) -> Arg {
        match x {
            X::I(n) => Arg::Int(n),
            X::S(s) => Arg::Lea(Addr::sym(s, 0)),
            x => Arg::V(self.reg(x)),
        }
    }

    pub fn args(&mut self, xs: &[X]) -> Vec<Arg> {
        xs.iter().map(|x| self.arg(*x)).collect()
    }

    /// Writes a value to a register that is there already.
    pub fn set(&mut self, d: V, x: X) {
        match x {
            X::V(s) if s == d => {}
            X::V(s) => self.b.inst(Inst::Mov { d, s }),
            X::I(v) => self.b.inst(Inst::Int { d, v }),
            X::F(v, w) => self.b.inst(Inst::Float { d, v, w }),
            X::S(s) => self.b.inst(Inst::Lea { d, a: Addr::sym(s, 0) }),
        }
    }

    /// New registers with these values.
    pub fn copy(&mut self, xs: &[X], l: &Layout) -> Xs {
        xs.iter()
            .zip(&l.leaves)
            .map(|(x, leaf)| {
                let d = self.b.v(leaf.kind.class());
                self.set(d, *x);
                X::V(d)
            })
            .collect()
    }

    /// A pointer as the base of an address.
    pub fn at(&mut self, p: X, disp: i32) -> Addr {
        match p {
            X::S(s) => Addr::sym(s, disp),
            X::I(n) if fits(n + disp as i64).is_some() && n != 0 => {
                Addr { base: Base::None, index: None, disp: (n + disp as i64) as i32 }
            }
            p => Addr::v(self.reg(p), disp),
        }
    }

    // --------------------------------------------------------------- memory

    pub fn load_leaf(&mut self, l: &Leaf, a: Addr, mem: Mem) -> X {
        let d = self.b.leaf(l);
        self.b.inst(Inst::Load { d, k: l.kind, a: a.plus(l.off as i32), mem });
        X::V(d)
    }

    pub fn load(&mut self, l: &Layout, a: Addr, mem: Mem) -> Xs {
        l.leaves.iter().map(|leaf| self.load_leaf(leaf, a, mem)).collect()
    }

    pub fn store_x(&mut self, k: Kind, a: Addr, x: X, mem: Mem) {
        let (k, x) = match x {
            // Constants can be written without a register when their bits fit.
            X::F(f, F::F32) => (Kind::U32, X::I((f as f32).to_bits() as i32 as i64)),
            X::F(f, F::F64) if fits(f.to_bits() as i64).is_some() => (Kind::I64, X::I(f.to_bits() as i64)),
            x => (k, x),
        };
        let s = self.opnd(x);
        self.b.store(k, a, s, mem);
    }

    pub fn store(&mut self, l: &Layout, a: Addr, xs: &[X], mem: Mem) {
        for (leaf, x) in l.leaves.iter().zip(xs) {
            self.store_x(leaf.kind, a.plus(leaf.off as i32), *x, mem);
        }
    }

    /// Only the references in the value are set to null.
    pub fn clear(&mut self, l: &Layout, a: Addr, mem: Mem) {
        for leaf in l.leaves.iter().filter(|l| l.count != Count::No) {
            self.b.store(Kind::I64, a.plus(leaf.off as i32), Opnd::I(0), mem);
        }
    }

    // ------------------------------------------------------------- counting

    pub fn retain(&mut self, l: &Layout, xs: &[X]) {
        for (leaf, x) in l.leaves.iter().zip(xs) {
            // Constants are static objects or null.
            if let (Count::Ref | Count::Fixed, X::V(p)) = (leaf.count, *x) {
                self.b.inst(Inst::Retain { p, null: leaf.null, fixed: leaf.count == Count::Fixed });
            }
        }
    }

    /// `null`: the references may have been moved away, which leaves null behind.
    pub fn release(&mut self, l: &Layout, xs: &[X], null: bool) {
        for (leaf, x) in l.leaves.iter().zip(xs) {
            if let (Count::Ref | Count::Fixed, X::V(p)) = (leaf.count, *x) {
                let drop = self.u.drop_of(leaf.ty);
                self.b.inst(Inst::Release { p, null: null || leaf.null, fixed: leaf.count == Count::Fixed, drop });
            }
        }
    }

    pub fn release_at(&mut self, l: &Layout, a: Addr, mem: Mem, null: bool) {
        for leaf in l.leaves.iter().filter(|l| l.count != Count::No) {
            let x = self.load_leaf(leaf, a, mem);
            let one = Layout { leaves: vec![*leaf], size: 8, align: 8 };
            self.release(&one, &[x], null);
        }
    }

    pub fn alloc(&mut self, size: u32) -> V {
        if size <= 1024 {
            let d = self.b.int();
            self.b.inst(Inst::Alloc { d, size });
            d
        } else {
            self.b.call_int(Rt::wr_alloc_any.sym(), vec![Arg::Int(size as i64)])
        }
    }

    pub fn free(&mut self, p: V, size: u32) {
        if size <= 1024 {
            self.b.inst(Inst::Free { p, size });
        } else {
            self.b.call_unit(Rt::wr_free_any.sym(), vec![Arg::V(p), Arg::Int(size as i64)]);
        }
    }

    /// Integer result of a C function, whose upper bits mean nothing.
    pub fn extend(&mut self, k: Kind, a: V) -> V {
        if k == Kind::I64 {
            return a;
        }
        let d = self.b.int();
        self.b.inst(Inst::Ext { k, d, a });
        d
    }
}
