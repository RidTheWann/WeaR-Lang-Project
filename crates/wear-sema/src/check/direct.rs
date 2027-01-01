//! Format specifiers that are known at compile time: `f"{x:.2f}"`, `f"{n:5}"`, `f"{name:<10}"`. These
//! become direct calls, because the general machinery of the library takes longer to compile than
//! most programs that would pull it in.

use super::exprs::{builtin, int_lit, str_lit};
use super::Checker;
use crate::tir::TExpr;
use crate::ty::*;
use wear_ir::hir::Builtin;
use wear_ir::types::FloatKind;

/// `[[fill]align][0][width][.precision][type]`
struct Spec {
    fill: String,
    align: Option<char>,
    zeros: bool,
    width: u32,
    precision: Option<u32>,
    kind: Option<char>,
}

/// None for the forms that are left to the library, wrong ones included.
fn parse(text: &str) -> Option<Spec> {
    let chars: Vec<char> = text.chars().collect();
    let align = |i: usize| chars.get(i).copied().filter(|c| matches!(c, '<' | '>' | '^'));
    let mut spec = Spec { fill: " ".into(), align: None, zeros: false, width: 0, precision: None, kind: None };
    let mut i = 0;
    if let Some(a) = align(1) {
        spec.fill = chars[0].into();
        spec.align = Some(a);
        i = 2;
    } else if let Some(a) = align(0) {
        spec.align = Some(a);
        i = 1;
    } else if chars.first() == Some(&'0') {
        spec.zeros = true;
        i = 1;
    }
    if spec.align.is_some() && chars.get(i) == Some(&'0') {
        return None;
    }
    let number = |i: &mut usize| {
        let from = *i;
        while chars.get(*i).is_some_and(char::is_ascii_digit) {
            *i += 1;
        }
        chars[from..*i].iter().collect::<String>().parse::<u32>().ok()
    };
    spec.width = number(&mut i).unwrap_or(0);
    if chars.get(i) == Some(&'.') {
        i += 1;
        spec.precision = Some(number(&mut i)?);
    }
    if let Some(&c) = chars.get(i) {
        spec.kind = Some(c);
        i += 1;
    }
    (i == chars.len() && spec.width < 10_000 && spec.precision.is_none_or(|p| p < 100)).then_some(spec)
}

impl Checker<'_> {
    /// Text of `x` in the format `spec`, or `x` back when the library has to do it.
    pub(super) fn format_direct(&mut self, x: TExpr, spec: &str) -> Result<TExpr, TExpr> {
        let x = if spec.is_empty() { x } else { self.plain_value(x) };
        let Some(spec) = parse(spec) else { return Err(x) };
        let span = x.span;
        let ty = self.concrete(x.ty);
        let (text, number) = match (self.t.get(ty), spec.kind, spec.precision) {
            (TyK::Float(FloatKind::F64), Some('f'), p) => {
                let digits = int_lit(p.unwrap_or(6).into(), span);
                (builtin(Builtin::FloatToFixed, vec![x, digits], STR, span), true)
            }
            (TyK::Float(_), None, None) | (TyK::Int(_), None | Some('d'), None) => (self.to_str(x), true),
            (TyK::Str, None | Some('s'), None) if !spec.zeros => (x, false),
            _ => return Err(x),
        };
        if spec.width == 0 {
            return Ok(text);
        }
        let width = int_lit(spec.width.into(), span);
        if spec.zeros {
            return Ok(self.prelude_call("__pad_zeros", vec![text, width], span));
        }
        let pad = match spec.align.unwrap_or(if number { '>' } else { '<' }) {
            '>' => "__pad_start",
            '<' => "__pad_end",
            _ => "__pad_both",
        };
        Ok(self.prelude_call(pad, vec![text, width, str_lit(&spec.fill, span)], span))
    }
}
