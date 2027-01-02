//! What memory an instruction can change, as bits: one per class of memory and, where objects never overlap, per
//! offset in the object. Two accesses without a common bit never meet.

use crate::mir::*;
use crate::rt::Rt;

pub const ALL: u64 = !0;
/// Everything that is written sets this bit, and accesses that can be anywhere look at it.
pub const ANY: u64 = 1;
pub const SLOT: u64 = 1 << 1;
const BOXED: u64 = 1 << 2;
const HEAD: u32 = 3;
const ELEM: u32 = 11;
const FLOAT_ELEM: u32 = 19;
const GLOBAL: u32 = 32;
const FIELD: u32 = 48;

const HEADS: u64 = 0xff << HEAD;
const ELEMS: u64 = 0xffff << ELEM;
const GLOBALS: u64 = 0xffff << GLOBAL;

fn bits(mem: Mem, a: &Addr, k: Kind, constant: bool) -> u64 {
    match mem {
        Mem::Any => ANY,
        Mem::Const => 0,
        Mem::Slot => SLOT,
        Mem::Boxed => BOXED,
        Mem::Head => 1 << (HEAD + (a.disp as u32 >> 3 & 7)),
        // With an index the offset is that of a part of the element, and the same in all accesses to the part.
        Mem::Elem => {
            let parts = if a.index.is_some() { 1 << (a.disp as u32 >> 2 & 7) } else { 0xff };
            match (constant, k.class()) {
                (true, _) => parts << ELEM | parts << FLOAT_ELEM,
                (_, Class::Int) => parts << ELEM,
                (_, Class::Float) => parts << FLOAT_ELEM,
            }
        }
        Mem::Field => 1 << (FIELD + (a.disp as u32 >> 3 & 15)),
        Mem::Global => {
            let at = match a.base {
                Base::Sym(Sym::Data(n)) => n.wrapping_add(a.disp as u32) >> 3,
                Base::Sym(Sym::Rt(n)) => (n as u32).wrapping_mul(7).wrapping_add(a.disp as u32 >> 3),
                _ => return GLOBALS,
            };
            1 << (GLOBAL + (at & 15))
        }
    }
}

/// Changes of these bits can change what the access reads.
pub fn read(mem: Mem, a: &Addr, k: Kind) -> u64 {
    bits(mem, a, k, false)
}

/// What a store changes. A constant can be stored with the integer kind of the same size in place of a float.
pub fn write(mem: Mem, a: &Addr, k: Kind, s: &Opnd) -> u64 {
    if mem == Mem::Any { ALL } else { ANY | bits(mem, a, k, matches!(s, Opnd::I(_))) }
}

/// What a call changes, without the slots whose addresses are arguments.
pub fn call(c: &Call) -> u64 {
    let Callee::Sym(Sym::Rt(n)) = c.to else { return ALL };
    of_rt(n)
}

const fn names(list: &[Rt]) -> [bool; crate::rt::NAMES.len()] {
    let mut out = [false; crate::rt::NAMES.len()];
    let mut i = 0;
    while i < list.len() {
        out[list[i] as usize] = true;
        i += 1;
    }
    out
}

/// They read objects, make new ones or write to files, and change nothing that existed before.
static HARMLESS: [bool; crate::rt::NAMES.len()] = {
    use Rt::*;
    names(&[
        wr_str_concat2, wr_concat_parts, wr_str_eq, wr_str_cmp, wr_str_is, wr_str_index, wr_str_slice, wr_str_find,
        wr_str_rfind, wr_str_replace, wr_str_upper, wr_str_lower, wr_str_strip, wr_str_starts_with, wr_str_ends_with,
        wr_str_repeat, wr_str_ord, wr_str_chr, wr_str_off_next, wr_str_off_char, wr_str_char_at, wr_str_hash,
        wr_fmt_i64, wr_fmt_u64, wr_fmt_f64, wr_fmt_f32, wr_i64_to_str, wr_u64_to_str, wr_f64_to_str, wr_f32_to_str,
        wr_f64_to_fixed, wr_hash_i64, wr_hash_f64, wr_hash_combine, wr_fmod_floor, wr_fdiv_floor, wr_sin, wr_cos,
        wr_tan, wr_asin, wr_acos, wr_atan, wr_atan2, wr_sinh, wr_cosh, wr_tanh, wr_exp, wr_log, wr_log2, wr_log10,
        wr_pow, wr_write, wr_write_i64, wr_write_u64, wr_write_f64, wr_write_f32, wr_time_now, wr_time_mono,
        wrk_list_new, wrk_get_i, wrk_at_i, wrk_get_f, wrk_at_f, wrk_get_s, wrk_at_s, wrk_table_new,
        wrk_table_next, wrk_table_at, wr_panic, wr_panic_index,
    ])
};

/// They change numbers of references too.
static COUNTING: [bool; crate::rt::NAMES.len()] = {
    use Rt::*;
    names(&[
        wrk_list_of, wrk_list_slice, wrk_list_copy, wrk_list_concat, wrk_list_repeat, wrk_split, wrk_split_ws, wrk_join,
        wrk_table_copy, wr_weak_new, wr_weak_get, wr_str_plus_part, wr_str_plus, wr_str_plus_chr, wr_str_plus_char,
    ])
};

fn of_rt(n: u16) -> u64 {
    let n = n as usize;
    if HARMLESS[n] {
        0
    } else if COUNTING[n] {
        ANY
    } else if n == Rt::wrk_list_grow as usize || n == Rt::wrk_list_reserve as usize {
        // The capacity and where the elements are. Nobody uses the old place any more.
        ANY | 0b1100 << HEAD
    } else if n >= Rt::wrk_list_insert as usize && n <= Rt::wrk_list_swap as usize {
        ANY | HEADS | ELEMS
    } else {
        ALL
    }
}

/// The result is an object, never null.
pub fn makes_object(c: &Call) -> bool {
    use Rt::*;
    let Callee::Sym(Sym::Rt(n)) = c.to else { return false };
    [
        wrk_list_new, wrk_list_of, wrk_list_slice, wrk_list_copy, wrk_list_concat, wrk_list_repeat, wrk_split,
        wrk_split_ws, wrk_table_new, wrk_table_copy,
    ]
    .iter()
    .any(|f| *f as u16 == n)
}

/// The call neither gives references back nor asks how many there are.
pub fn keeps_counts(c: &Call) -> bool {
    matches!(c.to, Callee::Sym(Sym::Rt(n)) if HARMLESS[n as usize])
}
