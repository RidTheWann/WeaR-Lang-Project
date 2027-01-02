//! Source formatter.
//!
//! Works on tokens, not on the tree: line breaks, comments, quotes and the block style stay as they
//! were written; only indentation, spacing and blank lines are normalised. The result is parsed
//! again, so the program can never change its meaning.

use crate::diag::Diag;
use crate::parser::{mark, parse_source, ParseOptions, Parsed, Wanted, NONE, TOP};
use crate::source::{FileId, Span};
use crate::token::{Op, Token};

const STEP: usize = 4;

/// Formats a source file. Fails with the syntax errors of the file, if it has any.
pub fn format(text: &str, opts: &ParseOptions) -> Result<String, Vec<Diag>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let crlf = text.find('\n').is_some_and(|i| text[..i].ends_with('\r'));
    // Positions in messages stay right: diagnostics show lines and columns, and `\r` ends a line.
    let source = text.replace("\r\n", "\n");
    let parsed = parse_source(&source, FileId(0), opts, Wanted::Layout);
    if parsed.has_errors() {
        return Err(if crlf { parse_source(text, FileId(0), opts, Wanted::Layout).diags } else { parsed.diags });
    }
    let out = Formatter::new(&source, &parsed).run();
    let again = parse_source(&out, FileId(0), opts, Wanted::Layout);
    if !same(&source, &parsed, &out, &again) {
        return Err(vec![Diag::error(
            Span::default(),
            "this file cannot be formatted without changing the program; it was left as it is",
            "berkas ini tidak bisa dirapikan tanpa mengubah program; berkas dibiarkan apa adanya",
        )]);
    }
    Ok(if crlf { out.replace('\n', "\r\n") } else { out })
}

/// Same tokens, same line structure, same blocks.
fn same(a_src: &str, a: &Parsed, b_src: &str, b: &Parsed) -> bool {
    let text = |src: &str, t: &Token| src[t.lo as usize..t.hi as usize].to_string();
    !b.has_errors()
        && a.tokens.len() == b.tokens.len()
        && a.comments.len() == b.comments.len()
        && a.layout.parent == b.layout.parent
        && a.tokens.iter().zip(&b.tokens).all(|(x, y)| (x.first == y.first || x.is_eof()) && text(a_src, x) == text(b_src, y))
}

#[derive(Clone, Copy)]
enum Piece {
    Token(usize),
    /// Index of the comment and of the token behind it.
    Comment(usize, usize),
}

struct Formatter<'a> {
    src: &'a str,
    p: &'a Parsed,
    out: String,
    /// New indentation of the line that holds a token.
    indent: Vec<usize>,
    /// Opener of every closing bracket.
    opener: Vec<usize>,
    /// Block that contains a token, as an opener index or `TOP`.
    block: Vec<u32>,
    /// Last statement seen in each block, by opener; the last entry is for the top level.
    last: Vec<Option<usize>>,
    /// Brackets that are open, block braces included.
    open: Vec<usize>,
}

impl<'a> Formatter<'a> {
    fn new(src: &'a str, p: &'a Parsed) -> Self {
        let n = p.tokens.len();
        let mut opener = vec![usize::MAX; n];
        let mut stack = vec![];
        for (i, t) in p.tokens.iter().enumerate() {
            match t.op() {
                Some(op) if op.is_opener() => stack.push(i),
                Some(op) if op.is_closer() => opener[i] = stack.pop().unwrap_or(usize::MAX),
                _ => {}
            }
        }
        Formatter {
            src,
            p,
            out: String::with_capacity(src.len() + src.len() / 8),
            indent: vec![0; n],
            opener,
            block: vec![TOP; n],
            last: vec![None; n + 1],
            open: vec![],
        }
    }

    fn run(mut self) -> String {
        let (tokens, comments) = (&self.p.tokens, &self.p.comments);
        let mut pieces = Vec::with_capacity(tokens.len() + comments.len());
        let mut c = 0;
        for (i, t) in tokens.iter().enumerate() {
            while c < comments.len() && comments[c].lo < t.hi.max(t.lo + 1) && comments[c].lo <= t.lo {
                pieces.push(Piece::Comment(c, i));
                c += 1;
            }
            if !t.is_eof() {
                pieces.push(Piece::Token(i));
            }
        }
        let eof = tokens.len() - 1;
        pieces.extend((c..comments.len()).map(|c| Piece::Comment(c, eof)));

        let mut prev: Option<Piece> = None;
        let mut line_indent = 0;
        for (k, &piece) in pieces.iter().enumerate() {
            let (line, _) = self.lines(piece);
            if let Piece::Token(i) = piece {
                self.enter(i);
            }
            let starts = prev.is_none_or(|p| self.lines(p).1 < line);
            if starts {
                line_indent = match piece {
                    Piece::Token(i) => self.token_indent(i),
                    Piece::Comment(c, next) => self.comment_indent(c, next, prev),
                };
                if let Some(p) = prev {
                    self.break_line(p, piece, line, line_indent);
                }
                self.out.extend(std::iter::repeat(' ').take(line_indent));
            } else if let Some(p) = prev {
                let last_on_line = pieces.get(k + 1).is_none_or(|&n| self.lines(n).0 > self.lines(piece).1);
                self.gap(p, piece, last_on_line);
            }
            let text = self.text(piece);
            self.out.push_str(text);
            if let Piece::Token(i) = piece {
                self.indent[i] = line_indent;
                self.leave(i);
            }
            prev = Some(piece);
        }
        if !self.out.is_empty() {
            self.out.push('\n');
        }
        self.out
    }

    fn range(&self, p: Piece) -> (usize, usize) {
        match p {
            Piece::Token(i) => (self.p.tokens[i].lo as usize, self.p.tokens[i].hi as usize),
            Piece::Comment(c, _) => (self.p.comments[c].lo as usize, self.p.comments[c].hi as usize),
        }
    }
    fn lines(&self, p: Piece) -> (u32, u32) {
        match p {
            Piece::Token(i) => (self.p.tokens[i].line, self.p.tokens[i].end_line),
            Piece::Comment(c, _) => (self.p.comments[c].line, self.p.comments[c].end_line),
        }
    }
    fn text(&self, p: Piece) -> &'a str {
        let (lo, hi) = self.range(p);
        match p {
            Piece::Token(_) => &self.src[lo..hi],
            Piece::Comment(..) => self.src[lo..hi].trim_end(),
        }
    }
    fn marked(&self, i: usize, flag: u16) -> bool {
        self.p.layout.marks[i] & flag != 0
    }

    fn slot(&self, block: u32) -> usize {
        if block == TOP {
            self.last.len() - 1
        } else {
            block as usize
        }
    }

    /// The block that a token stands in; those of the tokens before it are known.
    fn block_of(&self, i: usize) -> u32 {
        let parent = self.p.layout.parent[i];
        if parent != NONE {
            parent
        } else if i > 0 {
            // Behind the brace of a block the surrounding one goes on.
            match self.p.tokens[i - 1].is(Op::RBrace) && self.marked(i - 1, mark::BLOCK_CLOSE) {
                true => self.block[self.opener[i - 1]],
                false => self.block[i - 1],
            }
        } else {
            TOP
        }
    }

    /// Updates the block a token stands in, before its line is laid out.
    fn enter(&mut self, i: usize) {
        self.block[i] = self.block_of(i);
        let parent = self.p.layout.parent[i];
        if parent != NONE {
            let slot = self.slot(parent);
            self.last[slot] = Some(i);
        }
        if self.p.tokens[i].op().is_some_and(Op::is_closer) {
            self.open.pop();
        }
    }

    fn leave(&mut self, i: usize) {
        if self.p.tokens[i].op().is_some_and(Op::is_opener) {
            self.open.push(i);
        }
    }

    /// Indentation of the statements in a block.
    fn inside(&self, block: u32) -> usize {
        if block == TOP {
            0
        } else {
            self.indent[self.p.layout.anchor[block as usize] as usize] + STEP
        }
    }

    /// Indentation of a line inside brackets that belong to an expression.
    fn in_bracket(&self) -> Option<usize> {
        let &o = self.open.last()?;
        (!self.marked(o, mark::BLOCK_OPEN)).then(|| self.indent[o] + STEP)
    }

    fn token_indent(&self, i: usize) -> usize {
        let layout = &self.p.layout;
        if layout.parent[i] != NONE {
            // `else` stands where the line of its `if` starts.
            let owner = layout.anchor[i];
            return if owner == NONE { self.inside(layout.parent[i]) } else { self.indent[owner as usize] };
        }
        if self.marked(i, mark::BLOCK_CLOSE) || self.marked(i, mark::BLOCK_OPEN) {
            return self.indent[layout.anchor[i] as usize];
        }
        if self.opener[i] != usize::MAX {
            return self.indent[self.opener[i]];
        }
        if let Some(n) = self.in_bracket() {
            return n;
        }
        // Continues a statement: after an operator, a backslash, or with `.method`.
        let start = self.last[self.slot(self.block_of(i))];
        start.map_or(0, |s| self.indent[s]) + STEP
    }

    fn comment_indent(&self, c: usize, next: usize, prev: Option<Piece>) -> usize {
        if let Some(n) = self.in_bracket() {
            return n;
        }
        let layout = &self.p.layout;
        if self.marked(next, mark::BLOCK_CLOSE) {
            return self.indent[layout.anchor[next] as usize] + STEP;
        }
        let eof = self.p.tokens[next].is_eof();
        let target = if eof { TOP } else { layout.parent[next] };
        if target == NONE {
            // Between two lines of one statement.
            return self.token_indent(next);
        }
        let own = if eof { 0 } else { self.token_indent(next) };
        let Some(before) = next.checked_sub(1).filter(|_| prev.is_some()) else { return own };
        // A comment behind the last statement of a block may belong to that block or to one around
        // it; its column tells. Only then the first statement of a block comes next.
        let col = self.p.comments[c].col;
        let mut block = match self.marked(before, mark::BLOCK_CLOSE) {
            true => self.block[self.opener[before]],
            false => self.block[before],
        };
        if self.marked(before, mark::BLOCK_OPEN) {
            return own;
        }
        while block != target && block != TOP {
            if let Some(s) = self.last[self.slot(block)] {
                if self.p.tokens[s].indent <= col {
                    return self.indent[s];
                }
            }
            block = self.block[block as usize];
        }
        own
    }

    /// Ends the previous line and keeps some of the blank lines.
    fn break_line(&mut self, prev: Piece, piece: Piece, line: u32, indent: usize) {
        let next = match piece {
            Piece::Token(i) | Piece::Comment(_, i) => i,
        };
        // Set only if every line break in front of the token was escaped.
        let joined = self.p.tokens[next].joined;
        if joined {
            self.out.push_str(" \\");
        }
        let blank = (line - self.lines(prev).1 - 1) as usize;
        let after_open = matches!(prev, Piece::Token(i) if self.marked(i, mark::BLOCK_OPEN));
        let before_close = matches!(piece, Piece::Token(i) if self.marked(i, mark::BLOCK_CLOSE));
        let max = if after_open || before_close || joined {
            0
        } else if indent == 0 {
            2
        } else {
            1
        };
        for _ in 0..=blank.min(max) {
            self.out.push('\n');
        }
    }

    /// Writes the space between two pieces on one line.
    fn gap(&mut self, a: Piece, b: Piece, last_on_line: bool) {
        let between = self.range(b).0 - self.range(a).1;
        let n = match (a, b) {
            (_, Piece::Comment(..)) if last_on_line => {
                // Keep comments that are aligned in a column where they are.
                let spaces = self.src[self.range(a).1..self.range(b).0].bytes().all(|b| b == b' ');
                if spaces {
                    between.max(2)
                } else {
                    2
                }
            }
            (Piece::Token(i), Piece::Token(j)) => self.space(i, j) as usize,
            _ => (between > 0) as usize,
        };
        self.out.extend(std::iter::repeat(' ').take(n));
    }

    /// Is there a space between these two neighbouring tokens?
    fn space(&self, a: usize, b: usize) -> bool {
        let (ma, mb) = (self.p.layout.marks[a], self.p.layout.marks[b]);
        let (ta, tb) = (self.p.tokens[a].op(), self.p.tokens[b].op());
        if mb & mark::BLOCK_CLOSE != 0 {
            return ma & mark::BLOCK_OPEN == 0;
        }
        if ma & mark::BLOCK_OPEN != 0 {
            return true;
        }
        if mb & mark::BLOCK_OPEN != 0 {
            return tb == Some(Op::LBrace);
        }
        if ma & mark::UNARY != 0 {
            // `- -x` must not become `--x`.
            let sign = |o: Option<Op>| match o {
                Some(Op::Minus | Op::MinusMinus) => 1,
                Some(Op::Plus | Op::PlusPlus) => 2,
                _ => 0,
            };
            return sign(ta) != 0 && sign(ta) == sign(tb);
        }
        if mb & mark::POSTFIX != 0 {
            return ta == Some(Op::Question) && tb == Some(Op::Question);
        }
        match tb {
            Some(Op::Comma | Op::Semi | Op::RParen | Op::RBracket | Op::RBrace | Op::Dot | Op::QDot | Op::Colon) => return false,
            Some(Op::Eq) if mb & mark::TIGHT != 0 => return false,
            _ => {}
        }
        match ta {
            Some(Op::LParen | Op::LBracket | Op::LBrace | Op::Dot | Op::QDot | Op::At) => false,
            Some(Op::Colon) => ma & mark::SLICE == 0,
            Some(Op::Eq) => ma & mark::TIGHT == 0,
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(text: &str) -> String {
        match format(text, &ParseOptions::default()) {
            Ok(s) => s,
            Err(d) => panic!("{text}\n{d:?}"),
        }
    }

    macro_rules! formats {
        ($($from:expr => $to:expr,)*) => { $(
            let once = ok($from);
            assert_eq!(once, $to, "source: {}", $from);
            assert_eq!(ok(&once), once, "not stable: {}", $from);
        )* };
    }

    #[test]
    fn spacing() {
        formats! {
            "x=1+2*  3" => "x = 1 + 2 * 3\n",
            "f( a,b ,c )" => "f(a, b, c)\n",
            "f(a = 1,b=-2)" => "f(a=1, b=-2)\n",
            "x = [ 1,2 ][ 0 ]" => "x = [1, 2][0]\n",
            "x = {1:2,'a' :3}" => "x = {1: 2, 'a': 3}\n",
            "xs[ 1 : 2 ]; xs[ : ]" => "xs[1:2]; xs[:]\n",
            "x : int=1" => "x: int = 1\n",
            "def f( a:int,b : str='x' )->int :return a" => "def f(a: int, b: str = 'x') -> int: return a\n",
            "def f(a,b = 1): pass" => "def f(a, b=1): pass\n",
            "x = - 1\ny = a - -b\nz = ~ a" => "x = -1\ny = a - -b\nz = ~a\n",
            "x = a . b ?. c [0]!" => "x = a.b?.c[0]!\n",
            "f = x=>x+1\ng = ( a,b )=>{return a}" => "f = x => x + 1\ng = (a, b) => { return a }\n",
            "a,b=b,a" => "a, b = b, a\n",
            "x : fn( int )->bool ? = none" => "x: fn(int) -> bool? = none\n",
            "class A( B ):pass" => "class A(B): pass\n",
            "@ static\ndef f ( ): pass" => "@static\ndef f(): pass\n",
            "cetak(a)+b" => "cetak (a) + b\n",
            "print( a )" => "print(a)\n",
            "x = a if b else c" => "x = a if b else c\n",
            "if(a){b}" => "if (a) { b }\n",
            "x = !a && b||c" => "x = !a && b || c\n",
            "s = f'{ a+b }'" => "s = f'{ a+b }'\n",
        }
    }

    #[test]
    fn python_syntax() {
        formats! {
            "def f(a,* args:int,sep = ', '):pass" => "def f(a, *args: int, sep=', '): pass\n",
            "def f(a,*,b:int=1): pass" => "def f(a, *, b: int = 1): pass\n",
            "f(* xs,a, * ys,sep='')" => "f(*xs, a, *ys, sep='')\n",
            "x=[* a,4,*b*2]" => "x = [*a, 4, *b * 2]\n",
            "x={** d,'y':2,** e}" => "x = {**d, 'y': 2, **e}\n",
            "a,* b,c=xs" => "a, *b, c = xs\n",
            "* a,b=xs" => "*a, b = xs\n",
            "if (n:=f( x ))>1: pass" => "if (n := f(x)) > 1: pass\n",
            "x:int|None=None" => "x: int | None = None\n",
            "s='%d'%n" => "s = '%d' % n\n",
            "match x:\n  case [a,* _]: b\n  case {'k':v}: c" => "match x:\n    case [a, *_]: b\n    case {'k': v}: c\n",
            "for x in y:\n  a\nelse :\n  b" => "for x in y:\n    a\nelse:\n    b\n",
            "@ lru_cache( maxsize = None )\ndef f(): pass" => "@lru_cache(maxsize=None)\ndef f(): pass\n",
            "raise A( 1 )from  e" => "raise A(1) from e\n",
            "async   def f( ):\n  async for x in  y:\n   z=await  g( x )\n  else:\n   w\n  async with a as b:c" =>
                "async def f():\n    async for x in y:\n        z = await g(x)\n    else:\n        w\n    async with a as b: c\n",
            "class A:\n  @ b\n  async def f(self): return[await x async for x in y]" =>
                "class A:\n    @b\n    async def f(self): return [await x async for x in y]\n",
            "f(lambda x:x,key = str.lower)" => "f(lambda x: x, key=str.lower)\n",
        }
    }

    #[test]
    fn indentation() {
        formats! {
            "if a:\n  b\n  if c:\n   d\nelse:\n\te" => "if a:\n    b\n    if c:\n        d\nelse:\n    e\n",
            "if a {\nb\nc}\nelse {\n      d\n  }" => "if a {\n    b\n    c }\nelse {\n    d\n}\n",
            "f(\n1,\n    2\n)" => "f(\n    1,\n    2\n)\n",
            "x = [\n[1,\n2],\n]" => "x = [\n    [1,\n        2],\n]\n",
            "x = a\n.b()\n      .c()" => "x = a\n    .b()\n    .c()\n",
            "f(() => {\na\nb\n})" => "f(() => {\n    a\n    b\n})\n",
            "match x:\n case 1:\n  a\n case _: b" => "match x:\n    case 1:\n        a\n    case _: b\n",
            "def f():\n  a\n  ;if b:\n   c\n  else:\n   d" => "def f():\n    a\n    ; if b:\n        c\n    else:\n        d\n",
            "x = 1 /* a */ \\\n+ /* b */ \\\n /* c */ \\\n2" => "x = 1  /* a */ \\\n    +  /* b */ \\\n    /* c */ \\\n    2\n",
            "s = '''\n  a\n b'''\nx" => "s = '''\n  a\n b'''\nx\n",
        }
    }

    #[test]
    fn comments_and_blank_lines() {
        formats! {
            // Between the lines of one statement, also inside a block
            "def f(xs):\n    return xs\n        # small\n        |> filter(g)\n  # in order\n        |> sorted" => "def f(xs):\n    return xs\n        # small\n        |> filter(g)\n        # in order\n        |> sorted\n",
            "if a:\n    if b:\n        s\n            # first\n            .strip()\n    # second\n    c" => "if a:\n    if b:\n        s\n            # first\n            .strip()\n    # second\n    c\n",
            "#a\nx  #b\n" => "#a\nx  #b\n",
            "if a:\n  # one\n  b\n  # two\n# three\nc" => "if a:\n    # one\n    b\n    # two\n# three\nc\n",
            "\n\n\na\n\n\n\n\nb\n\n\n" => "a\n\n\nb\n",
            "a   \nb\t" => "a\nb\n",
            "" => "",
            "# only" => "# only\n",
            "a\r\n  .b" => "a\r\n    .b\r\n",
        }
    }

    #[test]
    fn broken_files_are_not_touched() {
        let diags = format("if a\n  b = = 1", &ParseOptions::default()).expect_err("an error");
        assert_eq!(diags.len(), 2);
    }
}
