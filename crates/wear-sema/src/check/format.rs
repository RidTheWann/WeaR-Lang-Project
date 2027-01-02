//! Python's older ways to format text: `"%5.2f" % x` and `"{:>5}".format(x)`. The format is read
//! while compiling, so every value keeps its own type; the rest is what an f-string does.

use super::calls::*;
use super::exprs::*;
use super::spread::has_star;
use super::*;
use wear_ir::Builtin;
use wear_syntax::ast::{Expr, ExprKind, Ident};

/// Message in both languages, and a help line.
type Trouble = ((String, String), (String, String));

fn trouble(en: impl Into<String>, id: impl Into<String>, help: (&str, &str)) -> Trouble {
    ((en.into(), id.into()), (help.0.into(), help.1.into()))
}

const FSTRING: (&str, &str) = ("write an f-string: `f\"{name}: {value:.2f}\"`", "tulis f-string: `f\"{nama}: {nilai:.2f}\"`");

/// A piece of the left side of `%`.
enum Old {
    Text(String),
    Value(Conv),
}

/// `%(key)-05.2f`
#[derive(Default)]
struct Conv {
    key: Option<String>,
    left: bool,
    zero: bool,
    alt: bool,
    /// `+` or a space in front of positive numbers.
    sign: Option<char>,
    width: Size,
    precision: Size,
    kind: char,
}

#[derive(Default, PartialEq)]
enum Size {
    #[default]
    None,
    Number(u32),
    /// `*`: the next value.
    Given,
}

/// A piece of the text in front of `.format`.
enum New {
    Text(String),
    Value(Field),
}

/// `{name.part[0]!r:>5}`
struct Field {
    arg: Pick,
    path: Vec<Step>,
    /// `!r`
    repr: bool,
    spec: Vec<New>,
}

enum Pick {
    At(usize),
    Name(String),
}

enum Step {
    Attr(String),
    Key(String),
}

fn old_format(text: &str) -> Result<Vec<Old>, Trouble> {
    let mut out = vec![];
    let mut lit = String::new();
    let mut cs = text.chars().peekable();
    while let Some(c) = cs.next() {
        if c != '%' {
            lit.push(c);
            continue;
        }
        if cs.peek() == Some(&'%') {
            cs.next();
            lit.push('%');
            continue;
        }
        let mut v = Conv::default();
        if cs.next_if_eq(&'(').is_some() {
            let mut key = String::new();
            loop {
                match cs.next() {
                    Some(')') => break,
                    Some(c) => key.push(c),
                    None => return Err(trouble("the `(` in this format is not closed", "`(` dalam format ini tidak ditutup", FSTRING)),
                }
            }
            v.key = Some(key);
        }
        while let Some(c) = cs.next_if(|c| "-+ #0".contains(*c)) {
            match c {
                '-' => v.left = true,
                '#' => v.alt = true,
                '0' => v.zero = true,
                '+' => v.sign = Some('+'),
                _ => v.sign = v.sign.or(Some(' ')),
            }
        }
        let size = |cs: &mut std::iter::Peekable<std::str::Chars>| {
            if cs.next_if_eq(&'*').is_some() {
                return Size::Given;
            }
            let mut n = None;
            while let Some(c) = cs.next_if(|c| c.is_ascii_digit()) {
                n = Some(n.unwrap_or(0u32).saturating_mul(10).saturating_add(c as u32 - 48).min(1_000_000));
            }
            n.map_or(Size::None, Size::Number)
        };
        v.width = size(&mut cs);
        if cs.next_if_eq(&'.').is_some() {
            v.precision = match size(&mut cs) {
                Size::None => Size::Number(0),
                n => n,
            };
        }
        v.kind = match cs.next() {
            Some(c) if "diuxXofFeEgGcsr".contains(c) => c,
            Some(c) => {
                return Err(trouble(
                    format!("`%{c}` is not a known format"),
                    format!("`%{c}` bukan format yang dikenal"),
                    ("a percent sign in the text is written `%%`", "tanda persen di dalam teks ditulis `%%`"),
                ))
            }
            None => {
                return Err(trouble(
                    "the format ends in the middle of `%`",
                    "format berakhir di tengah `%`",
                    ("a percent sign in the text is written `%%`", "tanda persen di dalam teks ditulis `%%`"),
                ))
            }
        };
        if !lit.is_empty() {
            out.push(Old::Text(std::mem::take(&mut lit)));
        }
        out.push(Old::Value(v));
    }
    if !lit.is_empty() {
        out.push(Old::Text(lit));
    }
    Ok(out)
}

/// Reads the text in front of `.format`. `auto` counts the `{}` without a number; none when the
/// fields are numbered by hand.
fn new_format(cs: &mut std::iter::Peekable<std::str::Chars>, inner: bool, auto: &mut Option<usize>, by_hand: &mut bool) -> Result<Vec<New>, Trouble> {
    const BRACES: (&str, &str) = ("a brace in the text is written `{{` or `}}`", "kurung kurawal di dalam teks ditulis `{{` atau `}}`");
    let open = || trouble("this format has a `{` that is not closed", "format ini punya `{` yang tidak ditutup", BRACES);
    let mut out = vec![];
    let mut lit = String::new();
    loop {
        let c = match cs.peek() {
            Some('}') if inner => break,
            Some(c) => *c,
            None if inner => return Err(open()),
            None => break,
        };
        cs.next();
        match c {
            '{' | '}' if !inner && cs.next_if_eq(&c).is_some() => lit.push(c),
            '}' => return Err(trouble("this format has a `}` without a `{`", "format ini punya `}` tanpa `{`", BRACES)),
            '{' => {
                let mut name = String::new();
                while let Some(c) = cs.next_if(|c| !"}!:{".contains(*c)) {
                    name.push(c);
                    // `{0[a:b]}`: everything up to the bracket belongs to the key.
                    while c == '[' && !name.ends_with(']') {
                        name.push(cs.next().ok_or_else(open)?);
                    }
                }
                let (base, path) = field_path(&name)?;
                let arg = match base.parse::<usize>() {
                    Ok(n) => {
                        *by_hand = true;
                        Pick::At(n)
                    }
                    Err(_) if base.is_empty() => {
                        let n = auto.map_or(0, |n| n + 1);
                        *auto = Some(n);
                        Pick::At(n)
                    }
                    Err(_) => Pick::Name(base),
                };
                if *by_hand && auto.is_some() {
                    return Err(trouble(
                        "`{}` and `{0}` cannot be mixed in one format",
                        "`{}` dan `{0}` tidak bisa dicampur dalam satu format",
                        ("number all fields or none", "beri nomor pada semua kolom atau tidak sama sekali"),
                    ));
                }
                let mut repr = false;
                if cs.next_if_eq(&'!').is_some() {
                    repr = match cs.next() {
                        Some('r') => true,
                        Some('s') => false,
                        _ => return Err(trouble("only `!r` and `!s` can follow a `!`", "setelah `!` hanya boleh `!r` atau `!s`", FSTRING)),
                    };
                }
                let mut spec = vec![];
                if cs.next_if_eq(&':').is_some() {
                    spec = new_format(cs, true, auto, by_hand)?;
                }
                if cs.next_if_eq(&'}').is_none() {
                    return Err(open());
                }
                if !lit.is_empty() {
                    out.push(New::Text(std::mem::take(&mut lit)));
                }
                out.push(New::Value(Field { arg, path, repr, spec }));
            }
            c => lit.push(c),
        }
    }
    if !lit.is_empty() {
        out.push(New::Text(lit));
    }
    Ok(out)
}

/// Splits `0.name[key]`.
fn field_path(text: &str) -> Result<(String, Vec<Step>), Trouble> {
    let end = text.find(['.', '[']).unwrap_or(text.len());
    let (base, mut rest) = text.split_at(end);
    let mut path = vec![];
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('.') {
            let end = r.find(['.', '[']).unwrap_or(r.len());
            path.push(Step::Attr(r[..end].into()));
            rest = &r[end..];
        } else if let Some((key, r)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            path.push(Step::Key(key.into()));
            rest = r;
        } else {
            return Err(trouble(
                format!("`{{{text}}}` is not a field of a format"),
                format!("`{{{text}}}` bukan kolom format"),
                FSTRING,
            ));
        }
    }
    let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
    if !(base.is_empty() || word(base)) || path.iter().any(|p| matches!(p, Step::Attr(a) if !word(a))) {
        return Err(trouble(
            format!("`{{{text}}}` can only contain a name or a number; expressions are for f-strings"),
            format!("`{{{text}}}` hanya bisa berisi nama atau nomor; ekspresi ditulis di f-string"),
            FSTRING,
        ));
    }
    Ok((base.into(), path))
}

/// The values to insert: single ones, or a list whose length is only known when the program runs.
enum Values {
    Each(Vec<TExpr>),
    List(TExpr, Ty),
}

impl<'a> Checker<'a> {
    fn trouble(&mut self, t: Trouble, span: Span) -> TExpr {
        let ((en, id), (h_en, h_id)) = t;
        self.diag(Diag::error(span, en, id).help(h_en, h_id));
        TExpr::error(span)
    }

    /// Computes the values in their order before any of them becomes text.
    fn keep_order(&mut self, xs: Vec<TExpr>, ss: &mut TBlock) -> Vec<TExpr> {
        if xs.iter().all(|x| x.is_simple()) {
            return xs;
        }
        xs.into_iter()
            .map(|x| {
                let (s, x) = self.hoist(x, "v");
                ss.extend(s);
                x
            })
            .collect()
    }

    /// The text of `x` in `f"{x}"`: `__format__("")` where a class has this method, `str(x)` everywhere else.
    pub(super) fn shown_text(&mut self, x: TExpr) -> TExpr {
        let ty = self.concrete(x.ty);
        let inner = if let &TyK::Optional(t) = self.t.kind_ref(ty) { t } else { ty };
        if !self.formats_itself(inner) {
            return self.to_str(x);
        }
        let span = x.span;
        self.prelude_call("__format", vec![x, str_lit("", span)], span)
    }

    /// A class of the program with `__format__`, or a value of any kind that can be an object of one. The library has
    /// this method only where an empty format gives `str(x)`.
    fn formats_itself(&mut self, ty: Ty) -> bool {
        if !matches!(self.t.kind_ref(ty), TyK::Nom(..)) {
            return false;
        }
        if self.is_json(ty) {
            return self.d.types.iter().any(|t| t.methods.contains_key("__format__") && !self.is_std_mod(t.module));
        }
        let owner = self.find_method(ty, "__format__", Some(1)).map(|(_, t)| self.t.get(t));
        matches!(owner, Some(TyK::Nom(d, _)) if !self.is_std_mod(self.d.ty(d).module))
    }

    /// `x` as text; `spec` as in `f"{x:spec}"`.
    fn formatted(&mut self, x: TExpr, spec: Option<TExpr>, span: Span) -> TExpr {
        match spec {
            Some(s) if !matches!(&s.kind, TK::Str(s) if s.is_empty()) => {
                let x = match &s.kind {
                    TK::Str(spec) => match self.format_direct(x, spec) {
                        Ok(text) => return text,
                        Err(x) => x,
                    },
                    _ => x,
                };
                self.prelude_call("__format", vec![x, s], span)
            }
            _ => {
                if self.may_run_code(x.ty, 0) {
                    self.after_call();
                }
                self.to_str(x)
            }
        }
    }

    pub(super) fn repr_of(&mut self, x: TExpr, span: Span) -> TExpr {
        let ty = self.concrete(x.ty);
        self.need(Op::Repr, ty, span);
        TExpr::new(TK::Repr(x.boxed()), STR, span)
    }

    // ------------------------------------------------------------ "..." % x

    pub(super) fn percent(&mut self, text: &str, right: &'a Expr, at: Span, span: Span) -> TExpr {
        let pieces = match old_format(text) {
            Ok(p) => p,
            Err(t) => {
                self.value(right, None);
                return self.trouble(t, at);
            }
        };
        let mut need = 0;
        let mut keys: Vec<&str> = vec![];
        for p in &pieces {
            if let Old::Value(v) = p {
                need += 1 + usize::from(v.width == Size::Given) + usize::from(v.precision == Size::Given);
                keys.extend(v.key.as_deref());
            }
        }
        let mut ss = vec![];
        if !keys.is_empty() {
            if keys.len() != need {
                self.value(right, None);
                let t = trouble("`%(name)s` and `%s` cannot be mixed in one format", "`%(nama)s` dan `%s` tidak bisa dicampur dalam satu format", FSTRING);
                return self.trouble(t, at);
            }
            let keys: Vec<String> = keys.into_iter().map(String::from).collect();
            let Some(values) = self.keyed(&keys, right, &mut ss, at) else { return TExpr::error(span) };
            return self.old_text(pieces, values.into_iter(), ss, span);
        }
        let values = match &right.kind {
            ExprKind::Tuple(xs) if !has_star(xs) => {
                let xs = xs.iter().map(|x| self.value(x, None)).collect();
                Values::Each(self.keep_order(xs, &mut ss))
            }
            // `% tuple(xs)`: the type of a tuple says how many elements it has, a list does not.
            ExprKind::Call { callee, args } if args.len() == 1 && matches!(&callee.kind, ExprKind::Name(n) if &**n == "tuple") => {
                let mut x = self.value(&args[0].value, None);
                let fixed = matches!(self.kind(x.ty), TyK::List(_) | TyK::Tuple(_) | TyK::Error) || self.is_named_tuple(x.ty);
                if !fixed {
                    x = self.prelude_call("list", vec![x], right.span);
                }
                match self.kind(x.ty) {
                    TyK::List(t) => {
                        let (s, x) = self.hoist(x, "v");
                        ss.extend(s);
                        Values::List(x, t)
                    }
                    _ => self.each(x, &mut ss),
                }
            }
            _ => {
                let x = self.value(right, None);
                if need != 1 && self.is_json(x.ty) {
                    return self.percent_value(str_lit(text, at), x, span);
                }
                self.each(x, &mut ss)
            }
        };
        let values = match values {
            Values::Each(xs) => {
                if xs.iter().any(|x| matches!(x.kind, TK::Error)) {
                    return TExpr::error(span);
                }
                if xs.len() != need {
                    let n = xs.len();
                    let t = trouble(
                        format!("this format needs {need} value{}, found {n}", if need == 1 { "" } else { "s" }),
                        format!("format ini memerlukan {need} nilai, ditemukan {n}"),
                        ("several values are given as a tuple: `\"%s %s\" % (a, b)`", "beberapa nilai ditulis sebagai tuple: `\"%s %s\" % (a, b)`"),
                    );
                    return self.trouble(t, right.span);
                }
                xs
            }
            Values::List(xs, t) => {
                ss.extend(self.length_check(&xs, need, Some(need), right.span));
                (0..need).map(|i| self.nth(&xs, i, t)).collect()
            }
        };
        self.old_text(pieces, values.into_iter(), ss, span)
    }

    /// The elements of a tuple, or the value itself.
    fn each(&mut self, x: TExpr, ss: &mut TBlock) -> Values {
        let x = self.plain_tuple(x);
        if let Some(t) = self.long_tuple(x.ty) {
            let (span, list) = (x.span, self.t.list(t));
            let items = self.prelude_call("list", vec![x], span);
            let items = self.coerce(items, list, &Why::Value);
            let (s, items) = self.hoist(items, "v");
            ss.extend(s);
            return Values::List(items, t);
        }
        let TyK::Tuple(ts) = self.kind(x.ty) else { return Values::Each(vec![x]) };
        let (s, x) = self.hoist(x, "v");
        ss.extend(s);
        let part = |(i, t): (usize, &Ty)| TExpr::new(TK::TupleField(x.clone().boxed(), i as u32), *t, x.span);
        Values::Each(ts.iter().enumerate().map(part).collect())
    }

    /// Element of a list that is long enough.
    fn nth(&mut self, xs: &TExpr, i: usize, t: Ty) -> TExpr {
        TExpr::new(TK::Index(xs.clone().boxed(), int_lit(i as i128, xs.span).boxed(), true), t, xs.span)
    }

    /// Values of `%(name)s`: from a dict, or from the entries of a dict literal, which may have
    /// different types.
    fn keyed(&mut self, keys: &[String], right: &'a Expr, ss: &mut TBlock, at: Span) -> Option<Vec<TExpr>> {
        let missing = |s: &mut Self, key: &str| {
            let t = trouble(format!("the dict has no `{key}`"), format!("dict ini tidak punya `{key}`"), FSTRING);
            s.trouble(t, at);
        };
        if let ExprKind::Dict(kvs) = &right.kind {
            let names: Option<Vec<&str>> =
                kvs.iter().map(|(k, _)| if let Some(ExprKind::Str(s)) = k.as_ref().map(|k| &k.kind) { Some(&**s) } else { None }).collect();
            if let Some(names) = names {
                let xs = kvs.iter().map(|(_, v)| self.value(v, None)).collect();
                let xs = self.keep_order(xs, ss);
                let mut out = vec![];
                for k in keys {
                    match names.iter().rposition(|n| n == k) {
                        Some(i) if matches!(xs[i].kind, TK::Error) => return None,
                        Some(i) => out.push(xs[i].clone()),
                        None => {
                            missing(self, k);
                            return None;
                        }
                    }
                }
                return Some(out);
            }
        }
        let d = self.value(right, None);
        if self.is_json(d.ty) {
            let (s, d) = self.hoist(d, "d");
            ss.extend(s);
            return Some(keys.iter().map(|k| self.method_call_typed(d.clone(), "__getitem__", vec![str_lit(k, at)], at)).collect());
        }
        let TyK::Dict(k, v) = self.kind(d.ty) else {
            if !matches!(d.kind, TK::Error) {
                let shown = self.show(d.ty);
                let t = trouble(format!("`%(name)s` needs a dict, not `{shown}`"), format!("`%(nama)s` memerlukan dict, bukan `{shown}`"), FSTRING);
                self.trouble(t, right.span);
            }
            return None;
        };
        let (s, d) = self.hoist(d, "d");
        ss.extend(s);
        let mut out = vec![];
        for key in keys {
            let key = self.coerce(str_lit(key, at), k, &Why::Index);
            out.push(TExpr::new(TK::DictIndex(d.clone().boxed(), key.boxed()), v, right.span));
        }
        Some(out)
    }

    fn old_text(&mut self, pieces: Vec<Old>, mut values: impl Iterator<Item = TExpr>, ss: TBlock, span: Span) -> TExpr {
        let mut out = vec![];
        for p in pieces {
            let v = match p {
                Old::Text(s) => {
                    out.push(str_lit(&s, span));
                    continue;
                }
                Old::Value(v) => v,
            };
            let mut size = |s: &mut Self, n: &Size| match n {
                Size::None => None,
                Size::Number(n) => Some(str_lit(&n.to_string(), span)),
                Size::Given => {
                    let x = values.next()?;
                    let x = s.coerce(x, INT, &Why::Value);
                    Some(s.to_str(x))
                }
            };
            let (width, precision) = (size(self, &v.width), size(self, &v.precision));
            let Some(x) = values.next() else { return TExpr::error(span) };
            match self.conversion(&v, x, width, precision, span) {
                Some(t) => out.push(t),
                None => return TExpr::error(span),
            }
        }
        block(ss, TExpr::new(TK::Concat(out), STR, span))
    }

    /// One `%` conversion, as the f-string format that gives the same text.
    fn conversion(&mut self, v: &Conv, x: TExpr, width: Option<TExpr>, precision: Option<TExpr>, span: Span) -> Option<TExpr> {
        let mut x = if matches!(v.kind, 's' | 'r') { x } else { self.plain_value(x) };
        if !matches!(v.kind, 's' | 'r') {
            // `"%.2f" % row.get("price")`
            x = self.needed(x, Use::Other(match v.kind {
                'd' | 'i' | 'u' => format!("%{} format: a real number is required, not NoneType", v.kind),
                'x' | 'X' | 'o' => format!("%{} format: an integer is required, not NoneType", v.kind),
                'c' => "%c requires an int or a unicode character, not NoneType".into(),
                _ => "must be real number, not NoneType".into(),
            }));
        }
        if self.is_json(x.ty) && !matches!(v.kind, 's' | 'r') {
            let to = match v.kind {
                'x' | 'X' | 'o' | 'c' => INT,
                _ => FLOAT,
            };
            x = self.coerce(x, to, &Why::Value);
        }
        let ty = self.concrete(x.ty);
        let kind = self.t.get(ty);
        let at = x.span;
        if kind == TyK::Error {
            return None;
        }
        let number = matches!(kind, TyK::Int(_) | TyK::Float(_) | TyK::Bool);
        let (mut kind_char, needs) = match v.kind {
            'd' | 'i' | 'u' => ("d".to_string(), ("a number", "angka")),
            'x' | 'X' | 'o' => (v.kind.to_string(), ("an `int`", "`int`")),
            'c' => (String::new(), ("an `int` or a `str`", "`int` atau `str`")),
            's' | 'r' => (String::new(), ("", "")),
            k => (k.to_string(), ("a number", "angka")),
        };
        let fits = match v.kind {
            's' | 'r' => true,
            'x' | 'X' | 'o' => number && !matches!(kind, TyK::Float(_)),
            'c' => matches!(kind, TyK::Int(_) | TyK::Str),
            _ => number,
        };
        if !fits {
            let shown = self.show(ty);
            let t = trouble(
                format!("`%{}` needs {}, not `{shown}`", v.kind, needs.0),
                format!("`%{}` memerlukan {}, bukan `{shown}`", v.kind, needs.1),
                ("`%s` works with every type", "`%s` bisa dipakai untuk semua tipe"),
            );
            self.trouble(t, at);
            return None;
        }
        let x = match v.kind {
            'd' | 'i' | 'u' if !matches!(kind, TyK::Int(_)) => self.convert(Bi::Int(wear_ir::IntKind::I64), "int", x, at),
            'x' | 'X' | 'o' if kind == TyK::Bool => self.convert(Bi::Int(wear_ir::IntKind::I64), "int", x, at),
            'r' => self.repr_of(x, at),
            's' if kind != TyK::Str && (width.is_some() || precision.is_some()) => self.to_str(x),
            'c' if matches!(kind, TyK::Int(_)) => {
                kind_char = "c".into();
                x
            }
            _ => x,
        };
        let digits = matches!(v.kind, 'd' | 'i' | 'u' | 'x' | 'X' | 'o' | 'e' | 'E' | 'f' | 'F' | 'g' | 'G');
        if precision.is_some() && !matches!(v.kind, 's' | 'r' | 'e' | 'E' | 'f' | 'F' | 'g' | 'G') {
            let t = trouble(
                format!("`%{}` has no precision", v.kind),
                format!("`%{}` tidak punya presisi", v.kind),
                ("zeros in front come from the width: `%03d`", "nol di depan berasal dari lebarnya: `%03d`"),
            );
            self.trouble(t, span);
            return None;
        }
        let mut spec = vec![];
        let mut head = String::new();
        if width.is_some() {
            head.push_str(if v.left { "<" } else if digits { "" } else { ">" });
        }
        if digits {
            head.extend(v.sign);
            if v.alt {
                head.push('#');
            }
            if v.zero && !v.left && width.is_some() {
                head.push('0');
            }
        }
        spec.push(str_lit(&head, span));
        spec.extend(width);
        if let Some(p) = precision {
            spec.push(str_lit(".", span));
            spec.push(p);
        }
        spec.push(str_lit(&kind_char, span));
        let plain: Option<String> = spec.iter().map(|s| if let TK::Str(s) = &s.kind { Some(&**s) } else { None }).collect();
        let spec = match plain {
            // Whole numbers need no format of their own.
            Some(s) if s == "d" => None,
            Some(s) => Some(str_lit(&s, span)),
            None => Some(TExpr::new(TK::Concat(spec), STR, span)),
        };
        Some(self.formatted(x, spec, at))
    }

    // ------------------------------------------------------ "...".format(x)

    pub(super) fn str_format(&mut self, text: &str, args: Vec<CallArg<'a>>, at: Span, span: Span) -> TExpr {
        let (mut auto, mut by_hand) = (None, false);
        let pieces = match new_format(&mut text.chars().peekable(), false, &mut auto, &mut by_hand) {
            Ok(p) => p,
            Err(t) => {
                self.check_only(&args);
                return self.trouble(t, at);
            }
        };
        let mut ss = vec![];
        let (plain, named): (Vec<_>, Vec<_>) = args.into_iter().partition(|a| a.name.is_none());
        // `"{name}".format(**row)`: whatever is no `name=...` comes from the dict.
        let (rest, named): (Vec<_>, Vec<_>) = named.into_iter().partition(CallArg::is_named_rest);
        let fixed = Self::arg_count(&plain).is_some();
        let names: Vec<Name> = named.iter().filter_map(|a| a.name).map(|n| n.name.clone()).collect();
        let first = plain.len();
        let (list, single) = if fixed { (vec![], plain) } else { (plain, vec![]) };
        let list = match list.is_empty() {
            true => None,
            false => {
                let xs = self.pack(Self::arg_pieces(list), None, span);
                let TyK::List(t) = self.kind(xs.ty) else { return TExpr::error(span) };
                let (s, xs) = self.hoist(xs, "v");
                ss.extend(s);
                Some((xs, t))
            }
        };
        let mut xs = vec![];
        for a in single.iter().chain(&named) {
            let x = self.av(&a.value, None);
            xs.push(self.require_value(x));
        }
        if xs.iter().any(|x| matches!(x.kind, TK::Error)) {
            return TExpr::error(span);
        }
        let xs = self.keep_order(xs, &mut ss);
        let (by_place, by_name) = xs.split_at(if fixed { first } else { 0 });
        let mut most = 0;
        let out = self.new_text(&pieces, span, &mut |s, pick| match (pick, &list) {
            (Pick::At(i), Some((xs, t))) => {
                most = most.max(i + 1);
                Some(s.nth(xs, *i, *t))
            }
            (Pick::At(i), None) => by_place.get(*i).cloned().or_else(|| {
                let n = by_place.len();
                let t = trouble(
                    format!("this format uses value number {}, but only {n} {} given", i + 1, if n == 1 { "is" } else { "are" }),
                    format!("format ini memakai nilai ke-{}, tetapi hanya ada {n}", i + 1),
                    FSTRING,
                );
                s.trouble(t, at);
                None
            }),
            (Pick::Name(n), _) => names.iter().position(|m| **m == **n).map(|i| by_name[i].clone()).or_else(|| {
                if let Some(Av::T(d)) = rest.first().map(|a| &a.value) {
                    return Some(s.format_key(d.clone(), n, at));
                }
                let t = trouble(
                    format!("this format uses `{n}`, but no `{n}=...` is given"),
                    format!("format ini memakai `{n}`, tetapi `{n}=...` tidak diberikan"),
                    FSTRING,
                );
                s.trouble(t, at);
                None
            }),
        });
        let Some(out) = out else { return TExpr::error(span) };
        if let Some((xs, _)) = &list {
            ss.extend(self.length_check(xs, most, None, span));
        }
        block(ss, out)
    }

    #[allow(clippy::type_complexity)]
    fn new_text(&mut self, pieces: &[New], span: Span, pick: &mut dyn FnMut(&mut Self, &Pick) -> Option<TExpr>) -> Option<TExpr> {
        let mut out = vec![];
        for p in pieces {
            let f = match p {
                New::Text(s) => {
                    out.push(str_lit(s, span));
                    continue;
                }
                New::Value(f) => f,
            };
            let mut x = pick(self, &f.arg)?;
            for step in &f.path {
                x = match step {
                    Step::Attr(n) => {
                        let place = self.field_of(x, &Ident { name: (&**n).into(), span }, span, None);
                        self.narrowed(place)
                    }
                    Step::Key(k) => self.format_key(x, k, span),
                };
                if matches!(x.kind, TK::Error) {
                    return None;
                }
            }
            if f.repr {
                x = self.repr_of(x, span);
            }
            let t = if f.spec.is_empty() {
                self.shown_text(x)
            } else {
                let spec = self.new_text(&f.spec, span, pick)?;
                self.formatted(x, Some(spec), span)
            };
            if matches!(t.kind, TK::Error) {
                return None;
            }
            out.push(t);
        }
        // A single text needs no joining, and a format should stay a literal.
        if out.len() == 1 {
            return out.pop();
        }
        Some(TExpr::new(TK::Concat(out), STR, span))
    }

    /// `{0[key]}`: digits are a number, everything else is text.
    fn format_key(&mut self, x: TExpr, key: &str, span: Span) -> TExpr {
        let number = key.parse::<u32>().ok();
        match (self.kind(x.ty), number) {
            (TyK::List(t), Some(n)) => TExpr::new(TK::Index(x.boxed(), int_lit(n as i128, span).boxed(), false), t, span),
            (TyK::Tuple(ts), Some(n)) if (n as usize) < ts.len() => TExpr::new(TK::TupleField(x.boxed(), n), ts[n as usize], span),
            (TyK::Str, Some(n)) => builtin(Builtin::StrIndex, vec![x, int_lit(n as i128, span)], STR, span),
            (TyK::Dict(k, v), _) => {
                let key = number.map_or(str_lit(key, span), |n| int_lit(n as i128, span));
                let key = self.coerce(key, k, &Why::Index);
                TExpr::new(TK::DictIndex(x.boxed(), key.boxed()), v, span)
            }
            (TyK::Error, _) => TExpr::error(span),
            _ if self.is_json(x.ty) => {
                let key = number.map_or(str_lit(key, span), |n| int_lit(n as i128, span));
                self.method_call_typed(x, "__getitem__", vec![key], span)
            }
            _ => {
                let shown = self.show(x.ty);
                let t = trouble(format!("`{shown}` has no element `[{key}]`"), format!("`{shown}` tidak punya elemen `[{key}]`"), FSTRING);
                self.trouble(t, span)
            }
        }
    }
}
