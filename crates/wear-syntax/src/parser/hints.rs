//! Messages for statements that do not end where they should: misspelt keywords and habits from
//! other languages.

use super::*;

/// Words of other languages at the start of a statement, with what to write instead.
const HABITS: &[(&str, &str, &str)] = &[
    ("foreach", "write `for x in xs:`", "tulis `untuk x dalam xs:`"),
    ("switch", "write `match x:` with `case ...:` lines", "tulis `cocokkan x:` dengan baris `kasus ...:`"),
    ("unless", "write `if not condition:`", "tulis `jika bukan syarat:`"),
    ("until", "write `while not condition:`", "tulis `selama bukan syarat:`"),
    ("do", "write `while true:` and leave the loop with `break`", "tulis `selama benar:` lalu keluar dengan `berhenti`"),
    ("loop", "write `while true:`", "tulis `selama benar:`"),
    ("repeat", "write `for i in range(n):`", "tulis `untuk i dalam rentang(n):`"),
    ("ulangi", "write `for i in range(n):`", "tulis `untuk i dalam rentang(n):`"),
    ("fun", "write `def name(...):`", "tulis `fungsi nama(...):`"),
    ("fn", "write `def name(...):`", "tulis `fungsi nama(...):`"),
    ("sub", "write `def name(...):`", "tulis `fungsi nama(...):`"),
    ("void", "write `def name(...):`; a result type follows as `-> int`", "tulis `fungsi nama(...):`; tipe hasil ditulis `-> int`"),
    ("async", "functions are not declared `async`", "fungsi tidak dideklarasikan `async`"),
    ("await", "calls do not need `await`", "pemanggilan tidak memerlukan `await`"),
    ("yield", "collect the values in a list and return it, or define a class with `__next__`", "kumpulkan nilainya dalam list lalu kembalikan, atau buat kelas dengan `__next__`"),
    ("public", "everything is public; remove the word", "semuanya publik; hapus kata ini"),
    ("private", "start the name with `_` instead", "awali namanya dengan `_` sebagai gantinya"),
    ("protected", "start the name with `_` instead", "awali namanya dengan `_` sebagai gantinya"),
    ("static", "write `@static` before the method", "tulis `@static` sebelum metodenya"),
    ("interface", "write `class Name:` and override its methods", "tulis `kelas Nama:` dan timpa metodenya"),
    ("abstract", "write `class Name:` and override its methods", "tulis `kelas Nama:` dan timpa metodenya"),
    ("namespace", "every file is a module; use `import name`", "setiap berkas adalah modul; pakai `impor nama`"),
    ("package", "every file is a module; use `import name`", "setiap berkas adalah modul; pakai `impor nama`"),
    ("using", "write `import name`", "tulis `impor nama`"),
    ("include", "write `import \"file.wr\"`", "tulis `impor \"berkas.wr\"`"),
    ("require", "write `import name`", "tulis `impor nama`"),
    ("final", "write `const NAME = value`", "tulis `tetap NAMA = nilai`"),
    ("auto", "write `var name = value`", "tulis `var nama = nilai`"),
    ("mut", "write `var name = value`", "tulis `var nama = nilai`"),
    ("goto", "use a loop with `break` and `continue`", "pakai perulangan dengan `berhenti` dan `lanjut`"),
    ("end", "blocks end by their indentation or with `}`", "blok berakhir menurut indentasinya atau dengan `}`"),
    ("akhir", "blocks end by their indentation or with `}`", "blok berakhir menurut indentasinya atau dengan `}`"),
    ("begin", "blocks start with `:` or `{`", "blok diawali `:` atau `{`"),
    ("echo", "write `print x`", "tulis `cetak x`"),
    ("puts", "write `print x`", "tulis `cetak x`"),
    ("println", "write `print x`", "tulis `cetak x`"),
    ("printf", "write `print f\"...\"`", "tulis `cetak f\"...\"`"),
];

/// Spellings of `else if` from other languages.
const ELSEIF: &[&str] = &["elseif", "elsif", "elif_", "lainnyajika", "lainnya_jika", "tapijika", "else_if"];

fn habit(word: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    HABITS.iter().find(|h| h.0 == word)
}

/// Edits (insert, delete, replace, swap neighbours) between two words, ignoring case. Stops early
/// once the result is certain to exceed `max`.
pub(crate) fn distance(a: &str, b: &str, max: usize) -> usize {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    if a.len().abs_diff(b.len()) > max {
        return max + 1;
    }
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=b.len() {
        rows[0][j] = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = (a[i - 1] != b[j - 1]) as usize;
            let mut d = (rows[i - 1][j] + 1).min(rows[i][j - 1] + 1).min(rows[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = d;
        }
    }
    rows[a.len()][b.len()]
}

/// Number of typos that are still taken for the same word.
fn tolerance(word: &str) -> usize {
    match word.chars().count() {
        0..=2 => 0,
        3..=5 => 1,
        _ => 2,
    }
}

fn starts_like_statement(kw: Kw) -> bool {
    use Kw::*;
    matches!(
        kw,
        Def | Return | If | While | For | Class | Struct | Enum | Import | From | Try | Raise | Match | Var | Const | Extern | Export
            | Extend | Elif | Else | Except | Finally | Case | Assert | Del | Global | Type
    )
}

impl Parser<'_> {
    /// The active keyword that `word` was probably meant to be, among those accepted by `want`.
    fn closest(&self, word: &str, want: &dyn Fn(Kw) -> bool) -> Option<(&'static str, Kw)> {
        let limit = tolerance(word);
        self.words
            .iter()
            .filter(|(_, kw)| want(*kw))
            .map(|(text, kw)| (distance(word, text, limit), text, kw))
            .filter(|(d, _, _)| *d <= limit)
            .min_by_key(|(d, text, _)| (*d, *text))
            .map(|(_, text, kw)| (text, kw))
    }

    /// Turns a misspelt word into the keyword `kw` so that the statement can be read after all.
    fn replace_word(&mut self, i: usize, text: &str, kw: Kw) {
        let wrong = self.word_text(i);
        self.error(
            self.span_of(i),
            format!("unknown keyword `{wrong}`, did you mean `{text}`?"),
            format!("kata kunci `{wrong}` tidak dikenal, maksudnya `{text}`?"),
        );
        self.toks[i].kind = Tok::Word { text: text.into(), kw: Some(kw), soft: false };
    }

    /// At a word where the clause `kw` may stand: `esle:` or `elseif (x) {`. Reports it and replaces
    /// the token by the right keyword.
    pub(super) fn clause_typo(&mut self, kw: Kw) -> bool {
        let t = self.tok();
        let Tok::Word { text, kw: None, .. } = &t.kind else { return false };
        let text = text.clone();
        let next = self.ahead(1);
        let block = next.is(Op::LBrace) || (next.is(Op::Colon) && self.ahead(2).first);
        // Something like `esle = 3` or `esle(3)` is an ordinary statement.
        let fits = match kw {
            Kw::Else | Kw::Finally => block || (kw == Kw::Else && next.kw() == Some(Kw::If)),
            _ => !next.first && !next.is_eof() && (block || (expr::starts_operand(next) && self.header_ends_with_block(self.pos + 1))),
        };
        if !fits {
            return false;
        }
        if kw == Kw::Elif && ELSEIF.contains(&&*text) {
            let i = self.pos;
            self.error(self.span(), format!("`{text}` is not a keyword"), format!("`{text}` bukan kata kunci"));
            self.help("write `elif` or `else if`", "tulis `tapi_jika` atau `lainnya jika`");
            self.toks[i].kind = Tok::Word { text, kw: Some(Kw::Elif), soft: false };
            return true;
        }
        match self.closest(&text, &|k| k == kw) {
            Some((right, _)) => {
                self.replace_word(self.pos, right, kw);
                true
            }
            None => false,
        }
    }

    /// The line from token `i` on ends with `:` or contains a `{` outside brackets. When token `i`
    /// cannot continue an expression that ends before it, any `:` outside brackets counts: `whlie a: b`.
    fn header_ends_with_block(&self, mut i: usize) -> bool {
        let start = i;
        let inline = !self.toks[i].first && self.toks[i].op().is_none() && self.toks[i].hard_kw().is_none();
        while !self.toks[i].is_eof() && !(self.toks[i].first && i > start) {
            let t = &self.toks[i];
            if t.is(Op::LBrace) || (t.is(Op::Colon) && (inline || self.toks[i + 1].first)) {
                return true;
            }
            i = match self.pair(i) {
                Some(c) if t.op().is_some_and(Op::is_opener) => c + 1,
                _ => i + 1,
            };
        }
        false
    }

    /// If token `i` is a word that other languages have and WeaR has not: says what to write instead.
    pub(super) fn report_habit(&mut self, i: usize) -> bool {
        let Some((w, en, id)) = self.toks[i].name().and_then(|w| habit(w)) else { return false };
        if self.defs.contains(*w) {
            return false;
        }
        self.error(self.span_of(i), format!("`{w}` does not exist in WeaR"), format!("`{w}` tidak ada di WeaR"));
        self.help(*en, *id);
        true
    }

    /// The token before the current one is `await` or a similar prefix operator of other languages.
    pub(super) fn habit_operator(&mut self) -> bool {
        let Some(i) = self.pos.checked_sub(1) else { return false };
        let operator = self.toks[i].name().is_some_and(|w| matches!(&**w, "await" | "yield" | "async"));
        operator && !self.tok().first && self.report_habit(i)
    }

    /// Checks that a statement that began at token `s` ends here. True when a misspelt keyword was
    /// repaired and the statement should be read again.
    pub(super) fn end_item(&mut self, s: usize, commas: bool) -> P<bool> {
        let t = self.tok();
        if self.at_end() || t.op().is_some_and(Op::is_closer) || (commas && self.at(Op::Comma)) {
            // `selesai:` never gets here; a call to an unknown name is found later.
            return Ok(false);
        }
        if self.brace_end == self.pos {
            return Ok(false); // `if a { b } c`
        }
        if t.kind == Tok::Bad {
            return Err(Reported);
        }
        if self.repair_keyword(s) {
            return Ok(true);
        }
        Err(self.unexpected_after(s))
    }

    /// Replaces a misspelt keyword at token `s`. A second attempt never happens, because the token is
    /// a real keyword then.
    fn repair_keyword(&mut self, s: usize) -> bool {
        let Tok::Word { text, kw: None, .. } = &self.toks[s].kind else { return false };
        let text = text.clone();
        if habit(&text).is_some() || self.words.is_print(&text) {
            return false;
        }
        let limit = tolerance(&text);
        let print = ["print", "cetak"].into_iter().find(|p| distance(&text, p, limit) <= limit && self.words.is_print(p));
        // A block behind the statement speaks for a block keyword.
        let block = self.header_ends_with_block(s + 1);
        let found = self.closest(&text, &|k| {
            starts_like_statement(k)
                && !matches!(k, Kw::Elif | Kw::Else | Kw::Except | Kw::Finally | Kw::Case)
                && (block || !matches!(k, Kw::If | Kw::While | Kw::For | Kw::Match | Kw::Def | Kw::Class))
        });
        match (found, print) {
            (Some((right, kw)), None) => {
                self.replace_word(s, right, kw);
                true
            }
            (found, Some(p)) if !block || found.is_none() => {
                let wrong = self.word_text(s);
                self.error(
                    self.span_of(s),
                    format!("unknown statement `{wrong}`, did you mean `{p}`?"),
                    format!("pernyataan `{wrong}` tidak dikenal, maksudnya `{p}`?"),
                );
                self.toks[s].kind = Tok::Word { text: p.into(), kw: None, soft: false };
                true
            }
            (Some((right, kw)), _) => {
                self.replace_word(s, right, kw);
                true
            }
            _ => false,
        }
    }

    /// `x not y`
    pub(super) fn misplaced_not(&mut self) {
        let word = self.word_text(self.pos);
        self.error(self.span(), format!("`{word}` cannot stand between two values"), format!("`{word}` tidak bisa berada di antara dua nilai"));
        self.help("write `!=`, `is not` or `not in`", "tulis `!=`, `adalah bukan`, atau `bukan dalam`");
    }

    /// `if a: b else: c`
    pub(super) fn clause_on_same_line(&mut self) {
        let word = self.word_text(self.pos);
        self.error(self.span(), format!("`{word}` must start a new line"), format!("`{word}` harus mengawali baris baru"));
        self.help(
            "or write the whole statement in braces: `if a { b } else { c }`",
            "atau tulis seluruh pernyataan dengan kurung kurawal: `jika a { b } lainnya { c }`",
        );
    }

    /// Explains why the current token cannot follow the statement that began at token `s`.
    pub(super) fn unexpected_after(&mut self, s: usize) -> Reported {
        let word = self.toks[s].word().cloned();
        let span = self.span();
        let kw = self.toks[s].kw();
        if let Some(w) = &word {
            if self.report_habit(s) {
                return Reported;
            }
            // Clauses that lost their statement: `lainya:` far away from its `if`.
            if kw.is_none() && (self.at(Op::Colon) || self.at(Op::LBrace)) {
                let clause = self.closest(w, &|k| matches!(k, Kw::Else | Kw::Elif | Kw::Except | Kw::Finally | Kw::Case | Kw::Try));
                if let Some((right, _)) = clause {
                    self.error(
                        self.span_of(s),
                        format!("unknown keyword `{w}`, did you mean `{right}`?"),
                        format!("kata kunci `{w}` tidak dikenal, maksudnya `{right}`?"),
                    );
                    return Reported;
                }
            }
            if kw == Some(Kw::Case) {
                self.error(self.span_of(s), format!("`{w}` without a matching `match`"), format!("`{w}` tanpa `match` (`cocokkan`) yang cocok"));
                return Reported;
            }
            // `int x = 5`
            let named = self.pos == s + 1 && self.tok().name().is_some();
            if named && self.ahead(1).is(Op::Eq) {
                let var = self.word_text(self.pos);
                self.error(self.span_of(s), "the type stands behind the name", "tipe ditulis setelah nama");
                self.help(
                    format!("write `{var}: {w} = ...`, or simply `{var} = ...`"),
                    format!("tulis `{var}: {w} = ...`, atau cukup `{var} = ...`"),
                );
                return Reported;
            }
            // `int f(int a) {`
            if named && self.ahead(1).is(Op::LParen) && self.header_ends_with_block(self.pos) {
                let f = self.word_text(self.pos);
                self.error(self.span_of(s), "functions are defined with `def`", "fungsi didefinisikan dengan `def` (`fungsi`)");
                self.help(format!("write `def {f}(...) -> {w}:`"), format!("tulis `fungsi {f}(...) -> {w}:`"));
                return Reported;
            }
        }
        if self.tok().hard_kw().is_some_and(|k| matches!(k, Kw::Else | Kw::Elif | Kw::Except | Kw::Finally | Kw::Case)) {
            self.clause_on_same_line();
            return Reported;
        }
        // `x = await f()`
        if self.pos > s && self.habit_operator() {
            return Reported;
        }
        let (fe, fi) = self.found();
        if self.at_kw(Kw::Not) {
            self.misplaced_not();
            return Reported;
        }
        self.error(span, format!("expected the end of the statement, found {fe}"), format!("pernyataan seharusnya berakhir di sini, bukan {fi}"));
        let block = self.at(Op::LBrace) || (self.at(Op::Colon) && self.ahead(1).first);
        if block {
            self.help(
                "a block needs a statement such as `if`, `while` or `def` before it",
                "sebuah blok memerlukan pernyataan seperti `jika`, `selama`, atau `fungsi` di depannya",
            );
        } else if let (Some(f), Tok::Str(_) | Tok::FStr(_) | Tok::Int(_) | Tok::Float(_)) =
            (self.toks[self.pos.saturating_sub(1)].name().cloned(), &self.tok().kind)
        {
            self.help(
                format!("a function is called with parentheses: `{f}(...)`"),
                format!("fungsi dipanggil dengan tanda kurung: `{f}(...)`"),
            );
        } else if expr::starts_operand(self.tok()) {
            self.help(
                "every statement stands on its own line; an operator or a comma may be missing",
                "setiap pernyataan berada di barisnya sendiri; mungkin ada operator atau koma yang kurang",
            );
        }
        Reported
    }
}
