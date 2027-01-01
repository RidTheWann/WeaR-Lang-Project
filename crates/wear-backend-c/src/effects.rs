//! What evaluating a piece of the program can do to the rest of it.
//!
//! Two questions decide how expressions are turned into C:
//!  * May two operands be left to C's unspecified evaluation order? (`flags`)
//!  * Can a borrowed reference that was read from a slot (field, element, global, box) die before it
//!    is used, because something overwrites the slot? (`Sum::kills`)
//!
//! The second one is answered with types: overwriting a slot of type T can only end the life of values
//! reachable from T. An object that was read from a slot of type S therefore survives everything that
//! does not kill S.

use crate::bits::BitSet;
use crate::types::Types;
use crate::walk::{self, Node};
use std::cell::RefCell;
use std::collections::HashMap;
use wear_ir::*;

/// Reads memory that other code can change (heap, globals, boxes).
pub const R: u8 = 1;
/// Reads a local that is assigned somewhere.
pub const RL: u8 = 2;
/// May panic.
pub const P: u8 = 4;
/// Observable side effect, or may raise.
pub const W: u8 = 8;
/// Assigns locals (only from inside `Block` expressions and by methods that modify a struct).
pub const WL: u8 = 16;

/// Two operands with these flags must be evaluated in source order.
pub fn conflict(a: u8, b: u8) -> bool {
    a & W != 0 && b & (R | P | W) != 0
        || a & (R | P) != 0 && b & W != 0
        || a & P != 0 && b & P != 0
        || a & RL != 0 && b & WL != 0
        || a & WL != 0 && b & (RL | WL) != 0
}

/// Effects of a function or a piece of code, callees included.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sum {
    pub writes: bool,
    /// Types of overwritten slots, closed under reachability.
    pub kills: BitSet,
    /// List, dict and set types whose storage may move or lose elements.
    pub moves: BitSet,
}

impl Sum {
    pub fn union(&mut self, o: &Sum) -> bool {
        let w = o.writes && !self.writes;
        self.writes |= o.writes;
        w | self.kills.union(&o.kills) | self.moves.union(&o.moves)
    }
}

pub struct Effects<'p> {
    pub t: &'p Types<'p>,
    pub debug: bool,
    /// Per function, callees included.
    pub sums: Vec<Sum>,
    /// Union over all functions that are used as values, by number of parameters.
    closures: HashMap<usize, Sum>,
    /// Union over the implementations of a slot.
    slots: Vec<Sum>,
    /// Calls to foreign functions can call back.
    externs: Sum,
    /// `__del__` can run whenever a reference goes away.
    has_del: bool,
    dels: Sum,
    flag_cache: RefCell<HashMap<*const Expr, u8>>,
    kill_cache: RefCell<HashMap<*const Stmt, Sum>>,
}

/// Functions that are called other than by name.
pub struct Addressed {
    pub funcs: BitSet,
}

pub fn addressed(p: &Program) -> Addressed {
    let mut funcs = BitSet::default();
    for f in &p.funcs {
        walk::each_expr(Node::Block(&f.body), &mut |e| match &e.kind {
            ExprKind::FuncRef(g) => {
                funcs.insert(g.0 as usize);
            }
            ExprKind::Closure { func, .. } => {
                funcs.insert(func.0 as usize);
            }
            _ => {}
        });
    }
    Addressed { funcs }
}

/// Implementations of `slot` for a receiver of class `c`, by class number, `None` where missing.
pub fn implementations(t: &Types, slot: SlotId, c: ClassId) -> Vec<Option<FuncId>> {
    t.classes_by_cid()
        .into_iter()
        .filter(|x| t.is_subclass(*x, c))
        .map(|x| t.p.classes[x.0 as usize].vtable.get(slot.0 as usize).copied().flatten())
        .collect()
}

impl<'p> Effects<'p> {
    pub fn new(t: &'p Types<'p>, addressed: &Addressed, debug: bool) -> Self {
        let p = t.p;
        let mut fx = Effects {
            t,
            debug,
            sums: vec![Sum::default(); p.funcs.len()],
            closures: HashMap::new(),
            slots: vec![Sum::default(); p.slots.len()],
            externs: Sum::default(),
            has_del: false,
            dels: Sum::default(),
            flag_cache: RefCell::default(),
            kill_cache: RefCell::default(),
        };
        let dels: Vec<FuncId> = p.classes.iter().filter_map(|c| c.del).collect();
        fx.has_del = !dels.is_empty();
        let slot_funcs: Vec<Vec<FuncId>> = (0..p.slots.len())
            .map(|s| implementations(t, SlotId(s as u32), p.slots[s].class).into_iter().flatten().collect())
            .collect();
        let calls_back = p.externs.iter().any(|x| x.params.iter().any(|t| matches!(p.types.get(*t), Type::Func { .. })));
        // Every pass adds the effects of callees one level deeper; recursion makes it a fixpoint.
        loop {
            let mut changed = false;
            for (i, f) in p.funcs.iter().enumerate() {
                let mut sum = fx.sums[i].clone();
                fx.add(f, Node::Block(&f.body), &mut sum);
                if fx.has_del {
                    for d in &dels {
                        sum.union(&fx.sums[d.0 as usize]);
                    }
                    sum.writes = true;
                }
                if sum != fx.sums[i] {
                    fx.sums[i] = sum;
                    changed = true;
                }
            }
            for i in addressed.funcs.iter() {
                let arity = p.funcs[i].params.len();
                let sum = fx.sums[i].clone();
                changed |= fx.closures.entry(arity).or_default().union(&sum);
            }
            for (s, funcs) in slot_funcs.iter().enumerate() {
                for f in funcs {
                    changed |= fx.slots[s].union(&fx.sums[f.0 as usize].clone());
                }
            }
            fx.externs.writes = true;
            if calls_back {
                for sum in fx.closures.values().cloned().collect::<Vec<_>>() {
                    changed |= fx.externs.union(&sum);
                }
            }
            for (i, _) in p.funcs.iter().enumerate().filter(|(_, f)| f.export.is_some()) {
                changed |= fx.externs.union(&fx.sums[i].clone());
            }
            if !changed {
                break;
            }
        }
        for d in &dels {
            fx.dels.union(&fx.sums[d.0 as usize]);
        }
        fx
    }

    pub fn closure_sum(&self, arity: usize) -> Sum {
        self.closures.get(&arity).cloned().unwrap_or_default()
    }

    pub fn slot_sum(&self, s: SlotId) -> Sum {
        self.slots[s.0 as usize].clone()
    }

    pub fn extern_sum(&self) -> Sum {
        self.externs.clone()
    }

    /// Effects of all `__del__` methods, which can run whenever something is released.
    pub fn del_sum(&self) -> &Sum {
        &self.dels
    }

    /// Effects of hashing and comparing keys of this type.
    pub fn key_effects(&self, k: TypeId) -> Sum {
        let mut sum = Sum::default();
        self.key_sum(k, &mut sum);
        sum
    }

    fn kill(&self, sum: &mut Sum, t: TypeId) {
        sum.writes = true;
        if self.t.is_rc(t) {
            sum.kills.union(&self.t.reach[t.0 as usize]);
        }
    }

    /// Hashing a key can run user code.
    fn key_sum(&self, k: TypeId, sum: &mut Sum) {
        if let Some(ops) = self.t.p.key_ops.get(&k) {
            sum.union(&self.sums[ops.hash.0 as usize]);
            sum.union(&self.sums[ops.eq.0 as usize]);
        }
    }

    pub fn key_raises(&self, k: TypeId) -> bool {
        let funcs = &self.t.p.funcs;
        self.t.p.key_ops.get(&k).is_some_and(|o| funcs[o.hash.0 as usize].raises || funcs[o.eq.0 as usize].raises)
    }

    /// Adds the effects of `node` and everything below it.
    pub fn add(&self, f: &Func, node: Node, sum: &mut Sum) {
        match node {
            Node::Expr(e) => {
                self.own(f, e, sum);
                walk::expr_children(e, &mut |n| self.add(f, n, sum));
            }
            Node::Block(b) => {
                for s in b {
                    self.own_stmt(f, s, sum);
                    walk::stmt_children(s, &mut |n| self.add(f, n, sum));
                }
            }
        }
    }

    pub fn expr_sum(&self, f: &Func, e: &Expr) -> Sum {
        let mut sum = Sum::default();
        self.add(f, Node::Expr(e), &mut sum);
        sum
    }

    /// Effects of one statement on the heap. Cached, because blocks ask for every suffix.
    pub fn stmt_sum(&self, f: &Func, s: &Stmt) -> Sum {
        if let Some(sum) = self.kill_cache.borrow().get(&(s as *const Stmt)) {
            return sum.clone();
        }
        let mut sum = Sum::default();
        self.own_stmt(f, s, &mut sum);
        walk::stmt_children(s, &mut |n| self.add(f, n, &mut sum));
        self.kill_cache.borrow_mut().insert(s, sum.clone());
        sum
    }

    /// Effects of the operation itself, without its operands.
    pub fn own(&self, _f: &Func, e: &Expr, sum: &mut Sum) {
        let types = &self.t.p.types;
        match &e.kind {
            ExprKind::Call(g, _) => {
                sum.union(&self.sums[g.0 as usize]);
            }
            ExprKind::CallVirtual(s, _) => {
                sum.union(&self.slots[s.0 as usize]);
            }
            ExprKind::CallClosure(_, args) => {
                if let Some(c) = self.closures.get(&args.len()) {
                    sum.union(c);
                }
            }
            ExprKind::CallExtern(..) => {
                sum.union(&self.externs);
            }
            ExprKind::DictIndex(d, _) => {
                if let Type::Dict(k, _) = types.get(d.ty) {
                    self.key_sum(*k, sum);
                }
            }
            ExprKind::DictLit(pairs) => {
                if let Some((k, _)) = pairs.first() {
                    self.key_sum(k.ty, sum);
                }
            }
            ExprKind::SetLit(items) => {
                if let Some(k) = items.first() {
                    self.key_sum(k.ty, sum);
                }
            }
            ExprKind::Builtin(b, args) => {
                use Builtin::*;
                let c = args.first().map(|a| a.ty);
                let elems = c.map(|c| types.get(c));
                match b {
                    ListPop | ListRemoveAt | ListClear | DictRemove | DictClear | SetRemove | SetClear => {
                        sum.moves.insert(c.unwrap().0 as usize);
                        match elems {
                            Option::Some(Type::List(e) | Type::Set(e)) => self.kill(sum, *e),
                            Option::Some(Type::Dict(k, v)) => {
                                self.kill(sum, *k);
                                self.kill(sum, *v);
                            }
                            _ => {}
                        }
                    }
                    ListPush | ListInsert | ListExtend | ListReverse | ListSwap | ListReserve | SetAdd => {
                        sum.moves.insert(c.unwrap().0 as usize);
                        sum.writes = true;
                    }
                    _ if builtin_flags(*b) & W != 0 => sum.writes = true,
                    _ => {}
                }
                if let (DictGet | DictHas | DictRemove, Option::Some(Type::Dict(k, _)))
                | (SetAdd | SetHas | SetRemove, Option::Some(Type::Set(k))) = (b, elems)
                {
                    self.key_sum(*k, sum);
                }
            }
            _ => {}
        }
    }

    fn own_stmt(&self, f: &Func, s: &Stmt, sum: &mut Sum) {
        match &s.kind {
            StmtKind::Assign(place, _) | StmtKind::OpAssign(place, _, _) | StmtKind::StrAppend(place, _) => {
                if is_private(self.t, f, place) {
                    return;
                }
                self.kill(sum, place.ty);
                if let (true, ExprKind::Field(whole, _) | ExprKind::TupleField(whole, _)) = (self.t.is_rc(place.ty), &place.kind) {
                    sum.kills.union(&self.t.holders[whole.ty.0 as usize]);
                }
                if let ExprKind::DictIndex(d, _) = &place.kind {
                    if matches!(s.kind, StmtKind::Assign(..)) {
                        sum.moves.insert(d.ty.0 as usize);
                    }
                }
            }
            StmtKind::Print { .. } | StmtKind::Raise(_) => sum.writes = true,
            _ => {}
        }
    }

    // ------------------------------------------------------------- flags

    pub fn flags(&self, f: &Func, e: &Expr) -> u8 {
        if let Some(fl) = self.flag_cache.borrow().get(&(e as *const Expr)) {
            return *fl;
        }
        let mut fl = self.own_flags(f, e);
        walk::expr_children(e, &mut |n| fl |= self.node_flags(f, n));
        self.flag_cache.borrow_mut().insert(e, fl);
        fl
    }

    fn node_flags(&self, f: &Func, n: Node) -> u8 {
        match n {
            Node::Expr(e) => self.flags(f, e),
            Node::Block(b) => b.iter().fold(0, |fl, s| fl | self.stmt_flags(f, s)),
        }
    }

    fn stmt_flags(&self, f: &Func, s: &Stmt) -> u8 {
        let mut fl = match &s.kind {
            StmtKind::Assign(place, _) | StmtKind::OpAssign(place, _, _) | StmtKind::StrAppend(place, _) => {
                let own = if is_private(self.t, f, place) && !self.has_del { WL } else { W | WL };
                if matches!(s.kind, StmtKind::OpAssign(..)) { own | P } else { own }
            }
            StmtKind::Print { .. } | StmtKind::Raise(_) => W,
            // The local belongs to the block, nobody outside can see it.
            _ => 0,
        };
        walk::stmt_children(s, &mut |n| fl |= self.node_flags(f, n));
        fl
    }

    fn call_flags(&self, sum: &Sum, raises: bool) -> u8 {
        if sum.writes || raises { R | P | W } else { R | P }
    }

    /// Flags of the operation itself.
    pub fn own_flags(&self, f: &Func, e: &Expr) -> u8 {
        use ExprKind::*;
        let p = self.t.p;
        match &e.kind {
            Local(l) => local_flags(f, *l),
            Global(g) => R | if p.globals[g.0 as usize].needs_check { P } else { 0 },
            Unary(op, a) => {
                if self.debug && *op == UnOp::Neg && matches!(p.types.get(a.ty), Type::Int(_)) { P } else { 0 }
            }
            Binary(op, a, b) => self.arith_flags(*op, a.ty, b),
            Unwrap { checked, .. } => if *checked { P } else { 0 },
            Call(g, args) => {
                let g = &p.funcs[g.0 as usize];
                let sum = &self.sums[self.func_index(g)];
                let private = g.self_inout && args.first().is_some_and(|a| is_private(self.t, f, a));
                self.call_flags(sum, g.raises) | if private { WL } else { 0 }
            }
            CallVirtual(s, _) => self.call_flags(&self.slots[s.0 as usize], p.slots[s.0 as usize].raises),
            CallClosure(_, args) => self.call_flags(&self.closure_sum(args.len()), p.any_closure_raises),
            CallExtern(..) => R | P | W,
            Builtin(b, args) => {
                let mut fl = builtin_flags(*b);
                let first = args.first().map(|a| p.types.get(a.ty));
                if let Option::Some(Type::Dict(k, _) | Type::Set(k)) = first {
                    if !self.t.has_builtin_key(*k) {
                        fl |= self.key_flags(*k);
                    }
                }
                if self.has_del && *b == wear_ir::Builtin::WeakGet { fl | W } else { fl }
            }
            Field(a, _) => match p.types.get(a.ty) {
                Type::Class(_) => R,
                _ => 0,
            },
            Index { unchecked, .. } => if *unchecked { R } else { R | P },
            DictIndex(d, _) => {
                let key = if let Type::Dict(k, _) = p.types.get(d.ty) { self.key_flags(*k) } else { 0 };
                R | P | key
            }
            New(_) | Block(..) if self.has_del => W,
            _ => 0,
        }
    }

    fn key_flags(&self, k: TypeId) -> u8 {
        if self.t.has_builtin_key(k) {
            return 0;
        }
        let mut sum = Sum::default();
        self.key_sum(k, &mut sum);
        self.call_flags(&sum, self.key_raises(k))
    }

    fn func_index(&self, f: &Func) -> usize {
        // `f` is an element of the vector.
        (f as *const Func as usize - self.t.p.funcs.as_ptr() as usize) / std::mem::size_of::<Func>()
    }

    pub fn arith_flags(&self, op: BinOp, ty: TypeId, right: &Expr) -> u8 {
        if !matches!(self.t.get(ty), Type::Int(_)) {
            return 0;
        }
        match op {
            BinOp::FloorDiv | BinOp::Mod if !matches!(right.kind, ExprKind::Int(n) if n != 0 && n != -1) => P,
            BinOp::Shl | BinOp::Shr if !matches!(right.kind, ExprKind::Int(n) if n >= 0) => P,
            BinOp::Add | BinOp::Sub | BinOp::Mul if self.debug => P,
            _ => 0,
        }
    }
}

pub fn local_flags(f: &Func, l: LocalId) -> u8 {
    let local = &f.locals[l.0 as usize];
    if local.boxed || is_inout(f, l) {
        R
    } else if local.mutated {
        RL
    } else {
        0
    }
}

/// The local that a place is part of, unless the path goes through a reference.
pub fn root_local(e: &Expr) -> Option<LocalId> {
    match &e.kind {
        ExprKind::Local(l) => Some(*l),
        ExprKind::Field(b, _) | ExprKind::TupleField(b, _) => root_local(b),
        _ => None,
    }
}

/// The parameter is a pointer to the caller's struct.
pub fn is_inout(f: &Func, l: LocalId) -> bool {
    f.self_inout && f.params.first() == Some(&l) && !f.locals[l.0 as usize].boxed
}

/// The place is (a part of) a local that only this function can see.
pub fn is_private(t: &Types, f: &Func, place: &Expr) -> bool {
    match &place.kind {
        ExprKind::Local(l) => local_flags(f, *l) & R == 0,
        ExprKind::Field(base, _) => matches!(t.get(base.ty), Type::Struct(_)) && is_private(t, f, base),
        ExprKind::TupleField(base, _) => is_private(t, f, base),
        _ => false,
    }
}

pub fn builtin_flags(b: Builtin) -> u8 {
    use Builtin::*;
    match b {
        StrLen | StrConcat | StrEq | StrCmp | StrSlice | StrFind | StrRFind | StrReplace | StrSplitWs | StrUpper
        | StrLower | StrStrip | StrStartsWith | StrEndsWith | StrRepeat | StrOffEnd | StrOffNext | StrOffChar
        | StrParseInt | StrParseFloat | IntToStr | FloatToStr | FloatToFixed | BoolToStr | RefEq | SameFn | FnName | FnIsClass | FnId | FnOf | ClassName | HashInt
        | HashFloat | HashStr | HashRef | HashFn | RefId | HashCombine | Sqrt | Sin | Cos | Tan | Asin | Acos | Atan | Atan2 | Sinh | Cosh
        | Tanh | Exp | Log | Log2 | Log10 | Pow | Floor | Ceil | Trunc | RoundEven | Abs | Args => 0,
        SiteSet | SiteRaise | SiteOf | SiteAt => 0,
        StrIndex | StrSplit | StrOrd | StrChr => P,
        StrJoin | ListLen | ListSlice | ListConcat | ListRepeat | ListCopy | DictLen | DictGet | DictHas | DictCopy
        | DictNext | SetLen | SetHas | SetCopy | SetNext | WeakNew | WeakGet | RefShared => R,
        DictKeyAt | DictValueAt | SetAt => R | P,
        ListPop | ListRemoveAt => R | P | W,
        ListPush | ListInsert | ListClear | ListExtend | ListReverse | ListSwap | ListReserve | DictRemove
        | DictClear | SetAdd | SetRemove | SetClear => R | W,
        TimeNow | TimeMono | Sleep | ReadLine | ReadFile | WriteFile | ReadBytes | WriteBytes | FileExists
        | RemoveFile | MakeDir | ListDir | FileError | Env | Entropy | Exit | Panic => W,
    }
}
