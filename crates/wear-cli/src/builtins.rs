//! Short descriptions of keywords, built-in functions and methods for the language server.

pub struct Doc {
    pub name: &'static str,
    pub signature: &'static str,
    pub en: &'static str,
    pub id: &'static str,
}

const fn d(name: &'static str, signature: &'static str, en: &'static str, id: &'static str) -> Doc {
    Doc { name, signature, en, id }
}

pub static FUNCTIONS: &[Doc] = &[
    d("print", "print(a, b, ..., sep=\" \", end=\"\\n\", file=sys.stdout, flush=false)", "Writes values to standard output or to a file.", "Menulis nilai ke keluaran standar atau ke berkas."),
    d("eprint", "eprint(a, b, ..., sep=\" \", end=\"\\n\")", "Writes values to standard error.", "Menulis nilai ke keluaran galat."),
    d("input", "input(prompt=\"\") -> str", "Reads one line; \"\" at the end of the input.", "Membaca satu baris; \"\" di akhir masukan."),
    d("len", "len(x) -> int", "Number of characters or elements.", "Banyaknya karakter atau elemen."),
    d("str", "str(x) -> str", "Text form of a value.", "Bentuk teks sebuah nilai."),
    d("repr", "repr(x) -> str", "Text form with strings in quotes.", "Bentuk teks dengan string dalam tanda kutip."),
    d("int", "int(x) -> int", "Truncates a number, or parses text (raises ParseError).", "Memotong bilangan, atau mengurai teks (melempar ParseError)."),
    d("float", "float(x) -> float", "Converts a number or text to float.", "Mengubah bilangan atau teks menjadi float."),
    d("bool", "bool(x) -> bool", "Truth value: not zero, not empty.", "Nilai kebenaran: bukan nol, tidak kosong."),
    d("abs", "abs(x)", "Absolute value.", "Nilai mutlak."),
    d("min", "min(a, b, ...) / min(xs, key=)", "Smallest value.", "Nilai terkecil."),
    d("max", "max(a, b, ...) / max(xs, key=)", "Largest value.", "Nilai terbesar."),
    d("sum", "sum(xs)", "Sum of the elements.", "Jumlah semua elemen."),
    d("round", "round(x) -> int / round(x, digits) -> float", "Rounds, ties to even.", "Membulatkan, setengah ke bilangan genap."),
    d("floor", "floor(x) -> int", "Rounds down.", "Membulatkan ke bawah."),
    d("ceil", "ceil(x) -> int", "Rounds up.", "Membulatkan ke atas."),
    d("pow", "pow(a, b)", "Power, like `a ** b`.", "Pangkat, seperti `a ** b`."),
    d("divmod", "divmod(a, b) -> (q, r)", "Floor quotient and remainder.", "Hasil bagi bulat dan sisa."),
    d("sorted", "sorted(xs, key=, reverse=false) -> list", "New sorted list.", "Daftar baru yang terurut."),
    d("reversed", "reversed(xs) -> list", "Elements in reverse order.", "Elemen dalam urutan terbalik."),
    d("list", "list(iterable) -> list", "Collects the elements into a list.", "Mengumpulkan elemen ke dalam daftar."),
    d("set", "set(iterable) -> set", "Collects the elements into a set.", "Mengumpulkan elemen ke dalam himpunan."),
    d("dict", "dict(pairs) -> dict", "Builds a dict from pairs.", "Membuat kamus dari pasangan."),
    d("range", "range(end) / range(start, end, step=1)", "Counts from start (0) up to end, without end.", "Menghitung dari start (0) sampai sebelum end."),
    d("enumerate", "enumerate(xs, start=0)", "Pairs of position and element.", "Pasangan posisi dan elemen."),
    d("zip", "zip(a, b, ...)", "Walks several sequences together.", "Menelusuri beberapa urutan bersamaan."),
    d("map", "map(f, xs) -> list", "Applies f to every element; lazy for a generator.", "Menerapkan f pada setiap elemen; malas untuk generator."),
    d("filter", "filter(f, xs) -> list", "Elements for which f is true; lazy for a generator.", "Elemen yang membuat f benar; malas untuk generator."),
    d("any", "any(xs) -> bool", "True if one element is true.", "Benar jika ada elemen yang benar."),
    d("all", "all(xs) -> bool", "True if every element is true.", "Benar jika semua elemen benar."),
    d("iter", "iter(xs) -> iter[T]", "A generator over the elements, for `next`.", "Generator atas elemen-elemennya, untuk `next`."),
    d("next", "next(it) / next(it, default)", "The next element; raises StopIteration at the end if there is no default.", "Elemen berikutnya; di akhir melempar StopIteration jika tidak ada nilai bawaan."),
    d("ord", "ord(c) -> int", "Code point of a character.", "Kode dari sebuah karakter."),
    d("chr", "chr(n) -> str", "Character with the given code point.", "Karakter dengan kode yang diberikan."),
    d("hex", "hex(n) -> str", "Hexadecimal text, `0xff`.", "Teks heksadesimal, `0xff`."),
    d("bin", "bin(n) -> str", "Binary text, `0b101`.", "Teks biner, `0b101`."),
    d("hash", "hash(x) -> int", "Hash value of a hashable value.", "Nilai hash."),
    d("type", "type(x) -> str", "Name of the type of a value.", "Nama tipe sebuah nilai."),
    d("args", "args() -> list[str]", "Command line arguments.", "Argumen baris perintah."),
    d("exit", "exit(code=0)", "Ends the program.", "Mengakhiri program."),
    d("panic", "panic(message)", "Stops the program because of a programming error.", "Menghentikan program karena kesalahan pemrograman."),
    d("open", "open(path, mode=\"r\", encoding=\"utf-8\") -> File", "Opens a file; use it with `with`. Modes: r, w, a, x, with + for both; rb, wb, ... for bytes.", "Membuka berkas; pakai bersama `dengan`. Mode: r, w, a, x, dengan + untuk keduanya; rb, wb, ... untuk byte."),
    d("read_file", "read_file(path) -> str", "Contents of a text file; raises OSError.", "Isi berkas teks; melempar OSError."),
    d("write_file", "write_file(path, text)", "Replaces the contents of a file.", "Mengganti isi berkas."),
    d("append_file", "append_file(path, text)", "Adds text to the end of a file.", "Menambah teks di akhir berkas."),
    d("file_exists", "file_exists(path) -> bool", "Whether the file exists.", "Apakah berkas ada."),
    d("super", "super().method(...)", "Calls the version of the base class.", "Memanggil versi kelas induk."),
];

/// Indonesian and v1 names of the functions above.
pub static ALIASES: &[(&str, &str)] = &[
    ("cetak", "print"),
    ("masukan", "input"),
    ("panjang", "len"),
    ("teks", "str"),
    ("bulat", "int"),
    ("desimal", "float"),
    ("rentang", "range"),
    ("mutlak", "abs"),
    ("jumlah", "sum"),
    ("terkecil", "min"),
    ("terbesar", "max"),
    ("urutkan", "sorted"),
    ("bulatkan", "round"),
    ("keluar", "exit"),
    ("baca_file", "read_file"),
    ("tulis_file", "write_file"),
];

pub static TYPES: &[&str] = &[
    "int", "float", "bool", "str", "list", "dict", "set", "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32",
    "f64", "byte", "ptr", "jsval", "Error", "ValueError", "KeyError", "IndexError", "OSError", "IOError", "FileNotFoundError", "TypeError",
    "LookupError", "ArithmeticError", "OverflowError", "PermissionError", "TimeoutError", "AssertionError",
    "AttributeError", "StopIteration", "iter", "ZeroDivisionError", "RuntimeError", "NotImplementedError", "ParseError",
    "daftar", "kamus", "himpunan", "logika",
];

/// Offered after a dot. The language server does not know the type there, so all are listed.
pub static METHODS: &[Doc] = &[
    d("append", "xs.append(x)", "Adds an element at the end.", "Menambah elemen di akhir."),
    d("push", "xs.push(x)", "Same as append.", "Sama dengan append."),
    d("pop", "xs.pop(i=-1) / d.pop(k)", "Removes and returns an element.", "Menghapus dan mengembalikan elemen."),
    d("insert", "xs.insert(i, x)", "Inserts before position i.", "Menyisipkan sebelum posisi i."),
    d("remove", "xs.remove(x) / d.remove(k) -> bool", "Removes an element.", "Menghapus elemen."),
    d("extend", "xs.extend(ys)", "Adds all elements of a list, set, generator, ...", "Menambah semua elemen dari daftar, himpunan, generator, ..."),
    d("clear", "xs.clear()", "Removes everything.", "Menghapus semuanya."),
    d("index", "xs.index(x) -> int", "Position of the first match; raises ValueError.", "Posisi pertama yang cocok; melempar ValueError."),
    d("count", "xs.count(x) -> int", "Number of matches.", "Banyaknya yang cocok."),
    d("sort", "xs.sort(key=, reverse=false)", "Sorts in place (stable).", "Mengurutkan di tempat (stabil)."),
    d("reverse", "xs.reverse()", "Reverses in place; for str returns a new one.", "Membalik di tempat; untuk str menghasilkan yang baru."),
    d("copy", "xs.copy()", "Shallow copy.", "Salinan dangkal."),
    d("contains", "xs.contains(x) -> bool", "Same as `x in xs`.", "Sama dengan `x dalam xs`."),
    d("map", "xs.map(f) -> list", "Applies f to every element.", "Menerapkan f pada setiap elemen."),
    d("filter", "xs.filter(f) -> list", "Elements for which f is true.", "Elemen yang membuat f benar."),
    d("reduce", "xs.reduce(f, init)", "Combines all elements.", "Menggabungkan semua elemen."),
    d("any", "xs.any(f) -> bool", "True if f holds for one element.", "Benar jika f berlaku untuk satu elemen."),
    d("all", "xs.all(f) -> bool", "True if f holds for every element.", "Benar jika f berlaku untuk semua elemen."),
    d("first", "xs.first() -> T?", "First element or none.", "Elemen pertama atau none."),
    d("last", "xs.last() -> T?", "Last element or none.", "Elemen terakhir atau none."),
    d("find", "s.find(sub) -> int / xs.find(f) -> T?", "First match.", "Kecocokan pertama."),
    d("rfind", "s.rfind(sub) -> int", "Last position or -1.", "Posisi terakhir atau -1."),
    d("sum", "xs.sum()", "Sum of the elements.", "Jumlah semua elemen."),
    d("min", "xs.min()", "Smallest element.", "Elemen terkecil."),
    d("max", "xs.max()", "Largest element.", "Elemen terbesar."),
    d("slice", "xs.slice(lo, hi)", "Copy of a part.", "Salinan sebagian."),
    d("swap", "xs.swap(i, j)", "Exchanges two elements.", "Menukar dua elemen."),
    d("reserve", "xs.reserve(n)", "Prepares room for n elements.", "Menyiapkan ruang untuk n elemen."),
    d("is_empty", "x.is_empty() -> bool", "Whether there are no elements.", "Apakah kosong."),
    d("join", "sep.join(parts) / parts.join(sep)", "Joins texts with a separator.", "Menggabungkan teks dengan pemisah."),
    d("split", "s.split(sep?) -> list[str]", "Splits at a separator or at blanks.", "Memecah pada pemisah atau spasi."),
    d("splitlines", "s.splitlines() -> list[str]", "The lines of a text.", "Baris-baris teks."),
    d("strip", "s.strip(chars?) -> str", "Removes blanks at both ends.", "Menghapus spasi di kedua ujung."),
    d("lstrip", "s.lstrip(chars?) -> str", "Removes blanks at the start.", "Menghapus spasi di awal."),
    d("rstrip", "s.rstrip(chars?) -> str", "Removes blanks at the end.", "Menghapus spasi di akhir."),
    d("replace", "s.replace(old, new) -> str", "Replaces every occurrence.", "Mengganti semua kemunculan."),
    d("startswith", "s.startswith(p) -> bool", "Whether the text starts with p.", "Apakah teks diawali p."),
    d("endswith", "s.endswith(p) -> bool", "Whether the text ends with p.", "Apakah teks diakhiri p."),
    d("removeprefix", "s.removeprefix(p) -> str", "Text without the prefix.", "Teks tanpa awalan."),
    d("removesuffix", "s.removesuffix(p) -> str", "Text without the suffix.", "Teks tanpa akhiran."),
    d("upper", "s.upper() -> str", "Upper case (ASCII).", "Huruf besar (ASCII)."),
    d("lower", "s.lower() -> str", "Lower case (ASCII).", "Huruf kecil (ASCII)."),
    d("title", "s.title() -> str", "Every word capitalised.", "Setiap kata berhuruf awal besar."),
    d("capitalize", "s.capitalize() -> str", "First letter in upper case.", "Huruf pertama besar."),
    d("center", "s.center(width, fill=\" \") -> str", "Pads on both sides.", "Mengisi di kedua sisi."),
    d("ljust", "s.ljust(width, fill=\" \") -> str", "Pads on the right.", "Mengisi di kanan."),
    d("rjust", "s.rjust(width, fill=\" \") -> str", "Pads on the left.", "Mengisi di kiri."),
    d("zfill", "s.zfill(width) -> str", "Pads with zeros.", "Mengisi dengan nol."),
    d("isdigit", "s.isdigit() -> bool", "Only digits.", "Hanya angka."),
    d("isalpha", "s.isalpha() -> bool", "Only letters.", "Hanya huruf."),
    d("isalnum", "s.isalnum() -> bool", "Only letters and digits.", "Hanya huruf dan angka."),
    d("isspace", "s.isspace() -> bool", "Only blanks.", "Hanya spasi."),
    d("repeat", "s.repeat(n) -> str", "The text n times.", "Teks sebanyak n kali."),
    d("chars", "s.chars() -> list[str]", "The characters.", "Karakter-karakternya."),
    d("bytes", "s.bytes() -> list[u8]", "The UTF-8 bytes.", "Byte UTF-8."),
    d("to_int", "s.to_int() -> int?", "Parsed number or none.", "Bilangan hasil urai atau none."),
    d("to_float", "s.to_float() -> float?", "Parsed number or none.", "Bilangan hasil urai atau none."),
    d("get", "d.get(k) -> V? / d.get(k, default)", "Value of a key or none.", "Nilai sebuah kunci atau none."),
    d("keys", "d.keys()", "All keys.", "Semua kunci."),
    d("values", "d.values()", "All values.", "Semua nilai."),
    d("items", "d.items()", "Pairs of key and value.", "Pasangan kunci dan nilai."),
    d("setdefault", "d.setdefault(k, default)", "Value of a key, inserted if missing.", "Nilai kunci, disisipkan bila belum ada."),
    d("update", "d.update(other)", "Adds all entries of another one.", "Menambah semua isi yang lain."),
    d("add", "s.add(x)", "Adds an element to a set.", "Menambah elemen ke himpunan."),
    d("discard", "s.discard(x)", "Removes an element if present.", "Menghapus elemen bila ada."),
    d("union", "a.union(b)", "Elements of either set.", "Elemen dari salah satu himpunan."),
    d("intersection", "a.intersection(b)", "Elements of both sets.", "Elemen dari kedua himpunan."),
    d("difference", "a.difference(b)", "Elements that b lacks.", "Elemen yang tidak ada di b."),
    d("abs", "x.abs()", "Absolute value.", "Nilai mutlak."),
    d("clamp", "x.clamp(lo, hi)", "Limits to a range.", "Membatasi pada rentang."),
    d("to_str", "x.to_str() -> str", "Text form.", "Bentuk teks."),
    d("bit_count", "n.bit_count() -> int", "Number of one bits.", "Banyaknya bit satu."),
];

/// Keywords by canonical name.
pub static KEYWORDS: &[Doc] = &[
    d("def", "def name(params) -> type:", "Defines a function.", "Mendefinisikan fungsi."),
    d("return", "return value", "Leaves the function with a value.", "Keluar dari fungsi dengan sebuah nilai."),
    d("if", "if condition:", "Runs the block when the condition is true.", "Menjalankan blok jika kondisi benar."),
    d("elif", "elif condition:", "Another condition, checked when the ones before were false.", "Kondisi lain, diperiksa jika yang sebelumnya salah."),
    d("else", "else:", "Runs when no condition was true.", "Dijalankan jika tidak ada kondisi yang benar."),
    d("while", "while condition:", "Repeats while the condition is true.", "Mengulang selama kondisi benar."),
    d("for", "for x in items:", "Repeats for every element.", "Mengulang untuk setiap elemen."),
    d("in", "x in items", "Membership test, or the sequence of a `for`.", "Uji keanggotaan, atau urutan pada `untuk`."),
    d("break", "break", "Leaves the innermost loop.", "Keluar dari perulangan terdalam."),
    d("continue", "continue", "Goes on with the next iteration.", "Lanjut ke putaran berikutnya."),
    d("pass", "pass", "Does nothing.", "Tidak melakukan apa-apa."),
    d("and", "a and b", "True if both are true.", "Benar jika keduanya benar."),
    d("or", "a or b", "True if one is true.", "Benar jika salah satunya benar."),
    d("not", "not a", "Opposite truth value.", "Kebalikan nilai kebenaran."),
    d("true", "true", "The true value of type bool.", "Nilai benar bertipe bool."),
    d("false", "false", "The false value of type bool.", "Nilai salah bertipe bool."),
    d("none", "none", "No value, for optional types `T?`.", "Tidak ada nilai, untuk tipe opsional `T?`."),
    d("var", "var x = value", "New variable in this block; may shadow another one.", "Variabel baru di blok ini; boleh menutupi yang lain."),
    d("const", "const X = value", "A variable that cannot be assigned again.", "Variabel yang tidak bisa diubah lagi."),
    d("class", "class Name(Base):", "Reference type with fields, methods and inheritance.", "Tipe acuan dengan field, metode, dan pewarisan."),
    d("struct", "struct Name:", "Value type: assignment copies.", "Tipe nilai: penugasan menyalin."),
    d("enum", "enum Name:", "Type with a fixed set of variants.", "Tipe dengan sejumlah varian tetap."),
    d("self", "self", "The object a method was called on.", "Objek tempat metode dipanggil."),
    d("import", "import module", "Makes a module available.", "Memakai sebuah modul."),
    d("from", "from module import name", "Imports single names.", "Mengimpor nama tertentu."),
    d("as", "import m as n / except E as e", "Gives another name.", "Memberi nama lain."),
    d("try", "try:", "Handles errors raised in the block.", "Menangani galat yang terjadi di blok."),
    d("except", "except ValueError as e:", "Handles errors of the given classes.", "Menangani galat dari kelas yang disebut."),
    d("finally", "finally:", "Always runs at the end of `try`.", "Selalu dijalankan di akhir `coba`."),
    d("raise", "raise ValueError(\"text\")", "Raises an error.", "Melempar galat."),
    d("yield", "yield x / yield from xs", "Hands out the next element; the function becomes a generator.", "Memberikan elemen berikutnya; fungsinya menjadi generator."),
    d("match", "match value:", "Chooses a `case` by pattern.", "Memilih `kasus` berdasarkan pola."),
    d("case", "case Pattern(x) if condition:", "One branch of `match`.", "Satu cabang `cocokkan`."),
    d("lambda", "lambda x: x + 1", "Function without a name; also `x => x + 1`.", "Fungsi tanpa nama; juga `x => x + 1`."),
    d("is", "x is none / x is Dog", "Tests for none, identity or class.", "Menguji none, identitas, atau kelas."),
    d("del", "del d[key]", "Removes an element.", "Menghapus elemen."),
    d("assert", "assert condition, \"text\"", "Stops the program when the condition is false.", "Menghentikan program jika kondisi salah."),
    d("global", "global x", "Lets a function assign a top-level variable.", "Mengizinkan fungsi mengubah variabel tingkat atas."),
    d("with", "with open(path) as f:", "Closes `f` at the end of the block, whatever happens.", "Menutup `f` di akhir blok, apa pun yang terjadi."),
    d("extern", "extern c def puts(s: str) -> i32", "Declares a C or JavaScript function.", "Mendeklarasikan fungsi C atau JavaScript."),
    d("export", "export def f(x: int) -> int:", "Makes a function visible to the host program.", "Membuat fungsi terlihat oleh program luar."),
    d("extend", "extend str:", "Adds methods to an existing type.", "Menambah metode pada tipe yang ada."),
    d("type", "type Grid = list[list[int]]", "Gives a type another name.", "Memberi nama lain pada tipe."),
    d("weak", "weak Node", "Reference that does not keep the object alive.", "Acuan yang tidak mempertahankan objek."),
    d("div", "a div b", "Integer division, rounded down.", "Pembagian bulat, dibulatkan ke bawah."),
];

/// Finds the description of a keyword or function; `name` may be localized.
pub fn lookup(name: &str) -> Option<&'static Doc> {
    let canonical = ALIASES.iter().find(|a| a.0 == name).map_or(name, |a| a.1);
    FUNCTIONS.iter().find(|doc| doc.name == canonical)
}

pub fn keyword(canonical: &str) -> Option<&'static Doc> {
    KEYWORDS.iter().find(|doc| doc.name == canonical)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_lead_to_functions() {
        for (alias, name) in ALIASES {
            assert!(lookup(alias).is_some_and(|doc| doc.name == *name), "{alias}");
        }
        assert!(lookup("nothing").is_none());
    }
}
