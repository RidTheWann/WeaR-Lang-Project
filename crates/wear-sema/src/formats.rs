//! The formats of `struct` and the type codes of `array` say of which types the values are, so the compiler
//! reads them. They stand in the call, or in a constant or a `Struct` with one value for its name in the file.
//!
//! ```text
//! struct.unpack("<IH4s", data)  =>  (lambda r: (r.whole(0), r.whole(1), r.part(2)))(_reader("<IH4s", data))
//! struct.pack("<IH", a, b)      =>  _writer("<IH").add(a).add(b).done()
//! array("i", [1, 2])            =>  _ints("i", [1, 2])
//! ```

use crate::argparse::{expr, field, text};
use crate::decorate::{call, name, param, rewrite};
use crate::imported::{self, Imported};
use crate::modules::ModId;
use crate::scan::{self, Name};
use std::collections::HashMap;
use std::rc::Rc;
use wear_syntax::ast::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

const FUNCTIONS: &[&str] = &["pack", "unpack", "unpack_from", "iter_unpack", "pack_into", "calcsize", "Struct", "error"];

/// For a method of a `Struct` whose format is not known, because it is a parameter for example
pub const STRUCT_HELP: (&str, &str) = (
    "the format says of which types the values are: call it for a name that gets one `Struct(\"...\")` in this file",
    "format menentukan tipe nilainya: panggil lewat nama yang mendapat satu `Struct(\"...\")` di berkas ini",
);

/// What a name of the file stands for
#[derive(Clone)]
enum Known {
    /// A format, or an expression that computes one
    Format(Expr),
    /// `struct.Struct(...)`
    Object(Expr),
    /// More than one value
    Other,
}

struct Pass<'a> {
    lib: Imported,
    /// Name under which the library is imported once more
    alias: &'static str,
    known: HashMap<Name, Known>,
    diags: &'a mut Vec<Diag>,
}

pub fn run(ast: &mut Module, imports: &mut HashMap<Span, ModId>, diags: &mut Vec<Diag>) {
    for (library, alias, star) in [("struct", "struct.lib", FUNCTIONS), ("array", "array.lib", &["array"][..])] {
        let Some((lib, module, at)) = imported::find(ast, imports, library, star) else { continue };
        let mut pass = Pass { lib, alias, known: HashMap::new(), diags: &mut *diags };
        pass.collect(&ast.body);
        let mut f = |e: &mut Expr| if library == "struct" { pass.structs(e) } else { pass.arrays(e) };
        rewrite(&mut ast.body, &mut f);
        for s in &mut ast.body {
            if let StmtKind::Class(c) = &mut s.kind {
                for m in &mut Rc::make_mut(c).methods {
                    rewrite(&mut Rc::make_mut(m).body, &mut f);
                }
            }
        }
        imported::add(ast, imports, library, alias, module, at);
    }
}

/// The name of a variable or field
fn last(e: &Expr) -> Option<&Name> {
    match &e.kind {
        ExprKind::Name(n) => Some(n),
        ExprKind::Attr { name, .. } => Some(&name.name),
        _ => None,
    }
}

fn is_int(c: char) -> bool {
    "bBhHiIlLqQnNP".contains(c)
}

fn is_float(c: char) -> bool {
    "efd".contains(c)
}

/// The code of every value; none for a wrong format.
fn codes(format: &str) -> Option<Vec<char>> {
    let mut out = vec![];
    let mut count = None;
    for (i, c) in format.chars().enumerate() {
        match c {
            '@' | '=' | '<' | '>' | '!' if i == 0 => {}
            _ if c.is_ascii_whitespace() && count.is_none() => {}
            '0'..='9' => count = Some(count.unwrap_or(0usize).saturating_mul(10).saturating_add(c as usize - '0' as usize)),
            'x' | 's' | 'p' => {
                count = None;
                out.extend((c != 'x').then_some(c));
            }
            'c' | '?' => out.extend(std::iter::repeat_n(c, count.take().unwrap_or(1).min(1000))),
            _ if is_int(c) || is_float(c) => out.extend(std::iter::repeat_n(c, count.take().unwrap_or(1).min(1000))),
            _ => return None,
        }
    }
    count.is_none().then_some(out)
}

/// Values of one group have one type.
fn group(c: char) -> u8 {
    match c {
        '?' => 0,
        'c' | 's' | 'p' => 1,
        _ if is_float(c) => 2,
        _ => 3,
    }
}

/// `lambda p: body`
fn with(p: Param, body: Expr, span: Span) -> Expr {
    expr(ExprKind::Lambda { params: vec![p], body: LambdaBody::Expr(Box::new(body)) }, span)
}

impl Pass<'_> {
    fn collect(&mut self, b: &Block) {
        for s in b {
            match &s.kind {
                StmtKind::Assign { targets, value } => targets.iter().filter_map(last).for_each(|n| self.note(n, value)),
                StmtKind::Decl { target, value: Some(v), .. } => last(target).into_iter().for_each(|n| self.note(n, v)),
                StmtKind::AugAssign { target, .. } | StmtKind::For { target, .. } => last(target).into_iter().for_each(|n| self.spoil(n)),
                StmtKind::Class(c) => {
                    c.fields.iter().for_each(|f| f.default.iter().for_each(|d| self.note(&f.name.name, d)));
                    c.consts.iter().for_each(|(n, _, v)| self.note(&n.name, v));
                    c.methods.iter().for_each(|m| self.function(m));
                }
                StmtKind::Func(f) => self.function(f),
                _ => {}
            }
            scan::child_blocks(s).into_iter().for_each(|b| self.collect(b));
        }
    }

    fn function(&mut self, f: &FuncDef) {
        f.params.iter().for_each(|p| self.spoil(&p.name.name));
        self.collect(&f.body);
    }

    fn spoil(&mut self, n: &Name) {
        self.known.insert(n.clone(), Known::Other);
    }

    fn note(&mut self, n: &Name, value: &Expr) {
        let new = match &value.kind {
            ExprKind::Call { callee, args } if self.lib.real(callee) == Some("Struct") => match args.first() {
                Some(a) => Known::Object(a.value.clone()),
                None => Known::Other,
            },
            _ => Known::Format(value.clone()),
        };
        self.known.entry(n.clone()).and_modify(|k| *k = Known::Other).or_insert(new);
    }

    /// The text that an expression without variables stands for
    fn constant(&self, e: &Expr) -> Option<String> {
        match &e.kind {
            ExprKind::Str(s) => Some(s.to_string()),
            ExprKind::Binary(BinOp::Add, a, b) => Some(self.constant(a)? + &self.constant(b)?),
            ExprKind::Binary(BinOp::Mul, a, n) => match &n.kind {
                ExprKind::Int(n) => Some(self.constant(a)?.repeat(usize::try_from(*n).ok().filter(|n| *n < 1000)?)),
                _ => None,
            },
            // b"<I"
            ExprKind::Call { callee, args } if last(callee).is_some_and(|n| &**n == "literal") => match args.first().map(|a| &a.value.kind) {
                Some(ExprKind::Str(s)) => Some(s.to_string()),
                _ => None,
            },
            _ => match self.known.get(last(e)?)? {
                // One step only: `A = B`, `B = A` would not end.
                Known::Format(Expr { kind: ExprKind::Str(s), .. }) => Some(s.to_string()),
                Known::Format(e) if !matches!(e.kind, ExprKind::Name(_) | ExprKind::Attr { .. }) => self.constant(e),
                _ => None,
            },
        }
    }

    /// The letters of the texts in an expression such as f"<{n}I" or "<" + n * "H"
    fn letters(&self, e: &Expr, out: &mut String) {
        match &e.kind {
            ExprKind::Str(s) => out.push_str(s),
            ExprKind::FString(parts) => parts.iter().for_each(|p| {
                if let FPart::Lit(s) = p {
                    out.push_str(s);
                }
            }),
            ExprKind::Binary(BinOp::Add | BinOp::Mul, a, b) => {
                self.letters(a, out);
                self.letters(b, out);
            }
            ExprKind::Binary(BinOp::Mod, a, _) => {
                let mut s = String::new();
                self.letters(a, &mut s);
                out.push_str(&s.replace("%d", "").replace("%i", "").replace("%s", ""));
            }
            ExprKind::Name(_) | ExprKind::Attr { .. } => {
                if let Some(Known::Format(x)) = last(e).and_then(|n| self.known.get(n)) {
                    if !matches!(x.kind, ExprKind::Name(_) | ExprKind::Attr { .. }) {
                        self.letters(x, out);
                    }
                }
            }
            _ => {}
        }
    }

    fn library(&self, n: &str, args: Vec<Expr>, span: Span) -> Expr {
        call(field(name(self.alias, span), n, span), args, span)
    }

    /// The function of the library that is called, its format, and whether that is an argument
    fn target(&self, callee: &Expr, args: &[Arg]) -> Option<(String, Expr, bool)> {
        if let Some(f) = self.lib.real(callee) {
            return Some((f.to_string(), args.first().filter(|a| a.name.is_none())?.value.clone(), true));
        }
        let ExprKind::Attr { obj, name, .. } = &callee.kind else { return None };
        let format = match &obj.kind {
            ExprKind::Call { callee, args } if self.lib.real(callee) == Some("Struct") => args.first()?.value.clone(),
            _ => match self.known.get(last(obj)?)? {
                Known::Object(format) => format.clone(),
                _ => return None,
            },
        };
        Some((name.name.to_string(), format, false))
    }

    fn structs(&mut self, e: &mut Expr) {
        let span = e.span;
        let ExprKind::Call { callee, args } = &mut e.kind else { return };
        let Some((function, format, own)) = self.target(callee, args) else { return };
        if !matches!(&*function, "pack" | "pack_into" | "unpack" | "unpack_from" | "iter_unpack" | "calcsize" | "Struct") {
            return;
        }
        let known = self.constant(&format);
        let kinds = known.as_deref().map(codes);
        if let Some(None) = kinds {
            let help = ("the codes are those of Python, for example `<IH4s`", "kodenya sama seperti di Python, misalnya `<IH4s`");
            self.diags.push(Diag::error(format.span, "bad char in struct format", "huruf yang salah dalam format `struct`").help(help.0, help.1));
            return;
        }
        if matches!(&*function, "calcsize" | "Struct") {
            return;
        }
        let format = known.map_or(format, |k| text(k, span));
        let mut rest = std::mem::take(args).split_off(usize::from(own));
        if matches!(&*function, "pack" | "pack_into") {
            let place = (function == "pack_into").then(|| rest.drain(..rest.len().min(2)).map(|a| a.value).collect::<Vec<_>>());
            // `*values` with values of several types is a tuple, and its elements are taken one by one.
            let kinds = kinds.flatten().unwrap_or_default();
            let mixed = kinds.windows(2).any(|k| group(k[0]) != group(k[1]));
            let count = kinds.len().saturating_sub(rest.len() - usize::from(!rest.is_empty()));
            let mut stars = rest.iter().filter(|a| matches!(a.value.kind, ExprKind::Star(_)));
            let single = mixed && stars.next().is_some() && stars.next().is_none();
            let mut values = None;
            let mut w = self.library("_writer", vec![format], span);
            for a in rest {
                w = match a.value.kind {
                    ExprKind::Star(x) if single => {
                        values = Some(*x);
                        (0..count).fold(w, |w, i| {
                            let index = Box::new(expr(ExprKind::Int(i as _), span));
                            let part = expr(ExprKind::Index { obj: Box::new(name("struct.v", span)), index }, span);
                            call(field(w, "add", span), vec![part], span)
                        })
                    }
                    ExprKind::Star(x) => call(field(w, "all", span), vec![*x], span),
                    _ => call(field(w, "add", a.value.span), vec![a.value], span),
                };
            }
            let done = match place {
                Some(to) => call(field(w, "into", span), to, span),
                None => call(field(w, "done", span), vec![], span),
            };
            *e = match values {
                Some(x) => call(with(param("struct.v", None, span), done, span), vec![x], span),
                None => done,
            };
            return;
        }
        let r = || name("struct.r", span);
        let values = match kinds.flatten() {
            Some(kinds) => {
                let one = |(i, c): (usize, &char)| {
                    let read = ["flag", "part", "real", "whole"][usize::from(group(*c))];
                    call(field(r(), read, span), vec![expr(ExprKind::Int(i as _), span)], span)
                };
                expr(ExprKind::Tuple(kinds.iter().enumerate().map(one).collect()), span)
            }
            None => {
                let mut letters = String::new();
                self.letters(&format, &mut letters);
                let mut codes = letters.chars().filter(|c| c.is_ascii_alphabetic() && *c != 'x').peekable();
                let (some, codes) = (codes.peek().is_some(), codes.collect::<Vec<_>>());
                let read = match () {
                    _ if some && codes.iter().all(|c| is_int(*c)) => "ints",
                    _ if some && codes.iter().all(|c| is_float(*c)) => "floats",
                    _ => {
                        self.diags.push(
                            Diag::error(
                                format.span,
                                format!("the format of `{function}` must stand in the program: it says how many values there are and of which types"),
                                format!("format `{function}` harus tertulis di program: format itu menentukan jumlah dan tipe nilainya"),
                            )
                            .help(
                                "write it in the call, `struct.unpack(\"<IH\", data)`, or give a name one format, `HEADER = \"<IH\"`",
                                "tulis di pemanggilannya, `struct.unpack(\"<IH\", data)`, atau beri satu format pada sebuah nama, `HEADER = \"<IH\"`",
                            ),
                        );
                        *e = expr(ExprKind::None, span);
                        return;
                    }
                };
                call(field(r(), read, span), vec![], span)
            }
        };
        let mut given = vec![format];
        given.extend(rest.into_iter().map(|a| a.value));
        if function == "iter_unpack" {
            let iter = self.library("_readers", given, span);
            e.kind = ExprKind::ListComp { elt: Box::new(values), clauses: vec![CompClause::For { target: r(), iter }] };
            return;
        }
        let reader = self.library(if function == "unpack" { "_reader" } else { "_reader_from" }, given, span);
        *e = call(with(param("struct.r", None, span), values, span), vec![reader], span);
    }

    fn arrays(&mut self, e: &mut Expr) {
        let span = e.span;
        let ExprKind::Call { callee, args } = &mut e.kind else { return };
        if self.lib.real(callee) != Some("array") || args.is_empty() || args[0].name.is_some() {
            return;
        }
        let code = self.constant(&args[0].value);
        let make = match code.as_deref() {
            Some("b" | "B" | "h" | "H" | "i" | "I" | "l" | "L" | "q" | "Q") => "_ints",
            Some("f" | "d") => "_floats",
            Some("u" | "w") => "_chars",
            Some(_) => {
                let known = "b, B, u, w, h, H, i, I, l, L, q, Q, f or d";
                self.diags.push(Diag::error(
                    args[0].value.span,
                    format!("bad typecode (must be {known})"),
                    format!("kode tipe yang salah (harus {})", known.replace("or", "atau")),
                ));
                return;
            }
            None => {
                self.diags.push(
                    Diag::error(
                        args[0].value.span,
                        "the type code of `array` must stand in the program: it says of which type the elements are",
                        "kode tipe `array` harus tertulis di program: kode itu menentukan tipe elemennya",
                    )
                    .help("write it in the call: `array(\"i\", [1, 2])`", "tulis di pemanggilannya: `array(\"i\", [1, 2])`"),
                );
                return;
            }
        };
        args[0].value = text(code.unwrap_or_default(), span);
        **callee = field(name(self.alias, span), make, span);
    }
}
