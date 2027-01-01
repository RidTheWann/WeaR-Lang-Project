//! Small pieces of JavaScript text and how they combine.

/// Binding strength of an expression, weakest first.
pub mod prec {
    pub const COMMA: u8 = 0;
    pub const ASSIGN: u8 = 1;
    /// `??` cannot be mixed with `||` and `&&` without parentheses; see [`super::Js::nullish`].
    pub const NULLISH: u8 = 3;
    pub const OR: u8 = 4;
    pub const AND: u8 = 5;
    pub const BIT_OR: u8 = 6;
    pub const BIT_XOR: u8 = 7;
    pub const BIT_AND: u8 = 8;
    pub const EQ: u8 = 9;
    pub const REL: u8 = 10;
    pub const SHIFT: u8 = 11;
    pub const ADD: u8 = 12;
    pub const MUL: u8 = 13;
    pub const UNARY: u8 = 15;
    pub const CALL: u8 = 17;
    pub const ATOM: u8 = 18;
}
use prec::*;

/// What evaluating an expression can do or notice, from harmless to harmful.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// Same value whenever it is evaluated: literals and variables that never change.
    Const,
    /// Cheap to evaluate again, but a later assignment may change it: variables, field paths.
    Read,
    /// No side effect; evaluating it twice would waste time or give a second object.
    Pure,
    /// Can only end the program (overflow, index out of range).
    Panics,
    Effect,
}

pub type Range = (i128, i128);

pub const MAX_SAFE: i128 = 9007199254740991;
pub const ANY_INT: Range = (-MAX_SAFE, MAX_SAFE);
pub const INT32: Range = (i32::MIN as i128, i32::MAX as i128);

/// A JavaScript expression.
#[derive(Clone, Debug)]
pub struct Js {
    pub text: String,
    pub prec: u8,
    pub kind: Kind,
    /// Possible values of integer expressions.
    pub range: Range,
    /// Text and binding strength of the logical opposite, if there is a nicer one than `!(...)`.
    pub opposite: Option<(String, u8)>,
    /// The same without its overflow check; its range tells what the result can really be.
    pub raw: Option<Box<Js>>,
    /// Factors and summand if this is `a * b + c` that may need more than 53 bits.
    pub product: Option<Box<[String; 3]>>,
}

impl Js {
    pub fn new(text: impl Into<String>, prec: u8, kind: Kind) -> Js {
        Js { text: text.into(), prec, kind, range: ANY_INT, opposite: None, raw: None, product: None }
    }
    pub fn atom(text: impl Into<String>, kind: Kind) -> Js {
        Js::new(text, ATOM, kind)
    }
    /// A call or member access.
    pub fn call(text: impl Into<String>, kind: Kind) -> Js {
        Js::new(text, CALL, kind)
    }
    pub fn int(v: i128) -> Js {
        let mut js = Js::new(v.to_string(), if v < 0 { UNARY } else { ATOM }, Kind::Const);
        js.range = (v, v);
        js
    }
    pub fn ranged(mut self, lo: i128, hi: i128) -> Js {
        self.range = (lo, hi);
        self
    }

    pub fn with_prec(mut self, prec: u8) -> Js {
        self.prec = prec;
        self
    }

    /// The text, in parentheses unless it binds at least as strongly as `min`.
    pub fn at(&self, min: u8) -> String {
        if self.prec >= min {
            self.text.clone()
        } else {
            format!("({})", self.text)
        }
    }
    /// As an argument or element: only the comma operator needs parentheses.
    pub fn arg(&self) -> String {
        self.at(ASSIGN)
    }
    /// As the object of a member access or call.
    pub fn object(&self) -> String {
        // `5.toString` and `new X.y` are not what they seem.
        if self.prec == ATOM && self.text.starts_with(|c: char| c.is_ascii_digit()) {
            return format!("({})", self.text);
        }
        self.at(CALL)
    }

    /// `a op b` for a left associative operator.
    pub fn binary(a: &Js, op: &str, b: &Js, prec: u8) -> Js {
        Js::new(format!("{} {op} {}", a.at(prec), b.at(prec + 1)), prec, a.kind.max(b.kind).max(Kind::Pure))
    }

    /// A comparison. `total`: exactly one of `<` and `>=` holds, which is not so for floats.
    pub fn compare(a: &Js, op: &str, b: &Js, total: bool) -> Js {
        let (not, prec) = match op {
            "===" => (Some("!=="), EQ),
            "!==" => (Some("==="), EQ),
            "<" => (Some(">="), REL),
            "<=" => (Some(">"), REL),
            ">" => (Some("<="), REL),
            ">=" => (Some("<"), REL),
            _ => (None, REL),
        };
        let mut js = Js::binary(a, op, b, prec);
        if let Some(not) = not.filter(|_| total || prec == EQ) {
            js.opposite = Some((format!("{} {not} {}", a.at(prec), b.at(prec + 1)), prec));
        }
        js
    }

    pub fn negated(self) -> Js {
        let mut js = match &self.opposite {
            Some((text, prec)) => Js::new(text.clone(), *prec, self.kind),
            None => Js::prefix("!", &self),
        };
        js.opposite = Some((self.text, self.prec));
        js
    }

    /// `a ?? b`
    pub fn nullish(a: &Js, b: &Js) -> Js {
        let side = |x: &Js| if x.prec == NULLISH { x.text.clone() } else { x.at(BIT_OR) };
        Js::new(format!("{} ?? {}", side(a), side(b)), NULLISH, a.kind.max(b.kind).max(Kind::Pure))
    }

    pub fn prefix(op: &str, a: &Js) -> Js {
        let mut inner = a.at(UNARY);
        // `- -x` must not become `--x`.
        if inner.starts_with(op) {
            inner = format!("({inner})");
        }
        Js::new(format!("{op}{inner}"), UNARY, a.kind.max(Kind::Pure))
    }

    pub fn within(&self, r: Range) -> bool {
        self.range.0 >= r.0 && self.range.1 <= r.1
    }
}

/// Double quoted literal.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            _ => escape(c, &mut out),
        }
    }
    out.push('"');
    inline_safe(out)
}

/// Inside an HTML page `</script` would end the program and `<!--` start a comment.
fn inline_safe(s: String) -> String {
    let special = |at: usize| {
        let rest = &s[at..];
        rest.starts_with("<!--") || rest.get(..8).is_some_and(|t| t.eq_ignore_ascii_case("</script"))
    };
    let found: Vec<usize> = s.match_indices('<').map(|m| m.0).filter(|&at| special(at)).collect();
    let mut out = s;
    for at in found.into_iter().rev() {
        out.replace_range(at..at + 1, "\\x3c");
    }
    out
}

/// Text part of a template literal.
pub fn template(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '`' => out.push_str("\\`"),
            '$' if chars.peek() == Some(&'{') => out.push_str("\\$"),
            _ => escape(c, &mut out),
        }
    }
    inline_safe(out)
}

fn escape(c: char, out: &mut String) {
    match c {
        '\\' => out.push_str("\\\\"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        // Line separators end lines for some tools.
        '\u{2028}' | '\u{2029}' | '\u{feff}' => out.push_str(&format!("\\u{:04x}", c as u32)),
        c if (c as u32) < 32 || (0x7f..0xa0).contains(&(c as u32)) => out.push_str(&format!("\\x{:02x}", c as u32)),
        c => out.push(c),
    }
}

/// Number literal with the exact value.
pub fn number(v: f64) -> Js {
    if v.is_nan() {
        return Js::atom("NaN", Kind::Const);
    }
    let digits = |v: f64| {
        if v == 0.0 {
            "0".to_string()
        } else if (1e-7..1e21).contains(&v) {
            format!("{v}")
        } else {
            format!("{v:e}")
        }
    };
    let text = if v.is_infinite() { "Infinity".to_string() } else { digits(v.abs()) };
    if v.is_sign_negative() {
        Js::new(format!("-{text}"), UNARY, Kind::Const)
    } else {
        Js::atom(text, Kind::Const)
    }
}

pub fn is_identifier(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(|c: char| c.is_ascii_digit())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}
