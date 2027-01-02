//! Tokens. Layout is not turned into tokens: every token knows whether it is the first one on
//! its line and in which column it stands, and the parser decides where newlines matter.

use crate::name::Name;
use std::rc::Rc;

macro_rules! keywords {
    ($($name:ident $text:literal,)*) => {
        /// Canonical keyword; all human languages map to these.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Kw { $($name,)* }

        impl Kw {
            pub const ALL: &'static [Kw] = &[$(Kw::$name,)*];

            /// English spelling, also used as the key in the locale tables.
            pub fn canonical(self) -> &'static str {
                match self { $(Kw::$name => $text,)* }
            }
        }
    };
}

keywords! {
    Def "def",
    Return "return",
    If "if",
    Elif "elif",
    Else "else",
    While "while",
    For "for",
    In "in",
    Break "break",
    Continue "continue",
    Pass "pass",
    And "and",
    Or "or",
    Not "not",
    True "true",
    False "false",
    None "none",
    Var "var",
    Const "const",
    Class "class",
    Struct "struct",
    Enum "enum",
    SelfKw "self",
    Import "import",
    From "from",
    As "as",
    Try "try",
    Except "except",
    Finally "finally",
    Raise "raise",
    Match "match",
    Case "case",
    Lambda "lambda",
    Is "is",
    Del "del",
    Assert "assert",
    Global "global",
    Extern "extern",
    Export "export",
    Extend "extend",
    Type "type",
    Weak "weak",
    Fn "fn",
    Div "div",
    With "with",
    Nonlocal "nonlocal",
    Yield "yield",
    Async "async",
    Await "await",
    Test "test",
}

impl Kw {
    /// Words for these are ordinary identifiers wherever the keyword reading does not fit, in every
    /// language.
    pub fn always_soft(self) -> bool {
        use Kw::*;
        matches!(
            self,
            Match | Case | Type | Extern | Export | Extend | Weak | Struct | Enum | Global | Fn | Div | Del
                | Assert | Pass | Var | Const | SelfKw | With | Nonlocal | Yield | Async | Await | Test
        )
    }

    /// Hard keywords that only ever start a statement. Finding one at the start of a line inside
    /// `(` or `[` means that the bracket was never closed.
    pub fn starts_statement(self) -> bool {
        use Kw::*;
        matches!(self, Def | Return | While | Break | Continue | Var | Class | Import | Try | Raise)
    }
}

macro_rules! ops {
    ($($name:ident $text:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Op { $($name,)* }

        impl Op {
            pub fn text(self) -> &'static str {
                match self { $(Op::$name => $text,)* }
            }
        }

        /// Longest spelling first: the first one that fits is the right one.
        #[cfg(test)]
        pub(crate) const OPS: &[(&str, Op)] = &[$(($text, Op::$name),)*];
    };
}

ops! {
    EqEqEq "===",
    NotEqEq "!==",
    StarStarEq "**=",
    ShlEq "<<=",
    ShrEq ">>=",
    CoalesceEq "??=",
    SlashSlashEq "//=",
    Ellipsis "...",
    EqEq "==",
    NotEq "!=",
    Le "<=",
    Ge ">=",
    LtGt "<>",
    Shl "<<",
    Shr ">>",
    StarStar "**",
    SlashSlash "//",
    PlusPlus "++",
    MinusMinus "--",
    PlusEq "+=",
    MinusEq "-=",
    StarEq "*=",
    SlashEq "/=",
    PercentEq "%=",
    AmpEq "&=",
    PipeEq "|=",
    CaretEq "^=",
    AndAnd "&&",
    OrOr "||",
    PipeTo "|>",
    Coalesce "??",
    QDot "?.",
    Arrow "->",
    FatArrow "=>",
    ColonEq ":=",
    LParen "(",
    RParen ")",
    LBracket "[",
    RBracket "]",
    LBrace "{",
    RBrace "}",
    Comma ",",
    Semi ";",
    Colon ":",
    Dot ".",
    Question "?",
    Bang "!",
    Eq "=",
    Lt "<",
    Gt ">",
    Plus "+",
    Minus "-",
    Star "*",
    Slash "/",
    Percent "%",
    Amp "&",
    Pipe "|",
    Caret "^",
    Tilde "~",
    At "@",
}

impl Op {
    pub fn is_opener(self) -> bool {
        matches!(self, Op::LParen | Op::LBracket | Op::LBrace)
    }
    pub fn is_closer(self) -> bool {
        matches!(self, Op::RParen | Op::RBracket | Op::RBrace)
    }
    pub(crate) fn closes(self, open: Op) -> bool {
        matches!(
            (open, self),
            (Op::LParen, Op::RParen) | (Op::LBracket, Op::RBracket) | (Op::LBrace, Op::RBrace)
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Eof,
    /// Identifier or keyword. `soft` keywords may also be identifiers.
    Word { text: Name, kw: Option<Kw>, soft: bool },
    Int(u64),
    Float(f64),
    /// `2j`
    Imag(f64),
    Str(Rc<str>),
    FStr(Rc<Vec<FTok>>),
    /// `b"..."`, every byte as the character with that number.
    Bytes(Rc<str>),
    Op(Op),
    /// Something the lexer already complained about; stands for an operand.
    Bad,
}

/// Piece of an f-string.
#[derive(Clone, Debug, PartialEq)]
pub enum FTok {
    Lit(Rc<str>),
    /// Tokens of `{expr}` without the braces, ended by `Eof`. `shown`: `{expr=}`, its source is part of the text.
    Expr { tokens: Vec<Token>, spec: Spec, shown: bool },
}

/// What follows the `:` of an f-string value.
#[derive(Clone, Debug, PartialEq)]
pub enum Spec {
    None,
    Text(Rc<str>),
    /// `{x:>{width}}`
    Parts(Vec<FTok>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub kind: Tok,
    /// Byte range in the file.
    pub lo: u32,
    pub hi: u32,
    /// 1-based line of the first and of the last character.
    pub line: u32,
    pub end_line: u32,
    /// 0-based column, tabs moving to the next multiple of 4.
    pub col: u32,
    /// Column of the first token on the (logical) line this token belongs to.
    pub indent: u32,
    /// Nothing but white space and comments precedes it on its line.
    pub first: bool,
    /// A backslash joined its line to the previous one.
    pub joined: bool,
    /// White space or a comment precedes it.
    pub space: bool,
}

impl Token {
    #[inline]
    pub fn is(&self, op: Op) -> bool {
        matches!(self.kind, Tok::Op(o) if o == op)
    }
    #[inline]
    pub fn op(&self) -> Option<Op> {
        match self.kind {
            Tok::Op(op) => Some(op),
            _ => None,
        }
    }
    /// The keyword this word may stand for, hard or soft.
    #[inline]
    pub fn kw(&self) -> Option<Kw> {
        match self.kind {
            Tok::Word { kw, .. } => kw,
            _ => None,
        }
    }
    /// The keyword if the word can never be an identifier.
    #[inline]
    pub fn hard_kw(&self) -> Option<Kw> {
        match self.kind {
            Tok::Word { kw, soft: false, .. } => kw,
            _ => None,
        }
    }
    #[inline]
    pub fn word(&self) -> Option<&Name> {
        match &self.kind {
            Tok::Word { text, .. } => Some(text),
            _ => None,
        }
    }
    /// A word that can be used as a name here.
    #[inline]
    pub fn name(&self) -> Option<&Name> {
        match &self.kind {
            Tok::Word { text, kw, soft } if kw.is_none() || *soft => Some(text),
            _ => None,
        }
    }
    #[inline]
    pub fn is_eof(&self) -> bool {
        matches!(self.kind, Tok::Eof)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Comment {
    pub lo: u32,
    pub hi: u32,
    pub line: u32,
    pub end_line: u32,
    pub col: u32,
    /// Nothing else precedes it on its line.
    pub own_line: bool,
}
