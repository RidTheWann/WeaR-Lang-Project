//! Links programs whose machine code is written by hand, and runs them.
//!
//! Without a C compiler at build time there is no runtime, and nothing to test.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use wear_backend_native::mir::{Fun, Sym};
use wear_backend_native::rt::{Rt, NAMES};
use wear_backend_native::stub::{Stub, CODE_BASE, DATA_BASE};
use wear_backend_native::{Code, Module, Reloc, RelocKind, System};

/// What goes into an argument register.
#[derive(Clone, Copy)]
enum Arg {
    Number(u32),
    Address(Sym),
    /// The result of the last call.
    Result,
    /// What `keep` has put aside.
    Kept,
}
use Arg::{Address, Kept, Number, Result};

/// Writes the code of one function. It saves rbx, so that `keep` can use it; that also aligns the stack for calls.
struct Asm(Code);

impl Asm {
    fn new() -> Asm {
        Asm(Code { bytes: vec![0x53], relocs: vec![] }) // push rbx
    }
    fn bytes(mut self, b: &[u8]) -> Asm {
        self.0.bytes.extend_from_slice(b);
        self
    }
    fn reloc(mut self, sym: Sym, add: i32, kind: RelocKind) -> Asm {
        self.0.relocs.push(Reloc { at: self.0.bytes.len() as u32, sym, add, kind });
        self.bytes(&[0; 4])
    }
    /// An instruction with a register and a place in memory at a fixed address. `code` ends with a ModRM byte for
    /// the register and `100`, which means that the address comes as SIB byte without registers and 32 bits.
    fn at(self, code: &[u8], sym: Sym, add: i32) -> Asm {
        self.bytes(code).bytes(&[0x25]).reloc(sym, add, RelocKind::Absolute)
    }
    fn call(mut self, sym: Sym, args: &[Arg]) -> Asm {
        // edi, esi, edx, ecx as the opcode of `mov r32, imm32` and as operand of `mov r64, r64`
        const REGISTERS: [(u8, u8); 4] = [(0xBF, 7), (0xBE, 6), (0xBA, 2), (0xB9, 1)];
        for (arg, (mov, register)) in args.iter().zip(REGISTERS) {
            self = match *arg {
                Number(n) => self.bytes(&[mov]).bytes(&n.to_le_bytes()),
                Address(sym) => self.bytes(&[mov]).reloc(sym, 0, RelocKind::Absolute),
                Result => self.bytes(&[0x48, 0x89, 0xC0 | register]),
                Kept => self.bytes(&[0x48, 0x89, 0xD8 | register]),
            };
        }
        self.bytes(&[0xE8]).reloc(sym, -4, RelocKind::Relative)
    }
    fn rt(self, f: Rt, args: &[Arg]) -> Asm {
        self.call(f.sym(), args)
    }
    /// Puts the result of the last call aside: `mov rbx, rax`.
    fn keep(self) -> Asm {
        self.bytes(&[0x48, 0x89, 0xC3])
    }
    fn ret(self) -> Code {
        self.bytes(&[0x5B, 0xC3]).0 // pop rbx; ret
    }
}

/// A program: function 0 runs, function 1 reports errors.
struct Program {
    module: Module,
    code: Vec<Code>,
}

const RUN: Sym = Sym::Fun(0);
const UNCAUGHT: Sym = Sym::Fun(1);

impl Program {
    fn new() -> Program {
        const SIZE: usize = 6 * 8;
        let module = Module { funs: vec![], data: vec![0; SIZE], pointers: vec![(0, RUN), (8, UNCAUGHT)], quiet: false };
        let mut p = Program { module, code: vec![] };
        p.fun("run", Asm::new().ret());
        p.fun("uncaught", Asm::new().ret());
        let file = p.text("main.wr");
        let files = p.words(&[0]);
        p.module.pointers.extend([(offset(files), file), (16, files)]);
        p
    }
    fn fun(&mut self, name: &str, code: Code) -> Sym {
        self.module.funs.push(Fun { name: name.to_string(), ..Fun::default() });
        self.code.push(code);
        Sym::Fun(self.code.len() as u32 - 1)
    }
    fn words(&mut self, words: &[u64]) -> Sym {
        let data = &mut self.module.data;
        data.resize(data.len().next_multiple_of(8), 0);
        let at = data.len() as u32;
        words.iter().for_each(|w| data.extend_from_slice(&w.to_le_bytes()));
        Sym::Data(at)
    }
    /// Bytes that end with a zero.
    fn text(&mut self, text: &str) -> Sym {
        let at = self.module.data.len() as u32;
        self.module.data.extend_from_slice(text.as_bytes());
        self.module.data.push(0);
        Sym::Data(at)
    }
    /// Writes a text to `fd`.
    fn say(&mut self, asm: Asm, fd: u32, text: &str) -> Asm {
        let at = self.text(text);
        asm.rt(Rt::wr_write, &[Number(fd), Address(at), Number(text.len() as u32)])
    }
    fn run(&self) -> Output {
        start(&stub().link(&self.module, &self.code), &[])
    }
}

fn offset(data: Sym) -> u32 {
    match data {
        Sym::Data(at) => at,
        _ => panic!("not data: {data:?}"),
    }
}

fn stub() -> &'static Stub {
    Stub::pick(System::Linux).expect("the tests need a C compiler at build time")
}

/// A new path for a file of these tests.
fn path(name: &str) -> PathBuf {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}-{n}", std::process::id()))
}

/// Runs an executable.
fn start(file: &[u8], env: &[(&str, &str)]) -> Output {
    let path = path("program");
    fs::write(&path, file).expect("the folder is writable");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("it is our file");
    // Another thread that starts a process at this moment has the file still open for writing in its copy.
    let output = loop {
        match Command::new(&path).args(["first", "second"]).envs(env.to_vec()).stdin(Stdio::null()).output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => std::thread::yield_now(),
            result => break result.expect("it starts"),
        }
    };
    fs::remove_file(path).expect("it is there");
    output
}

#[track_caller]
fn check(output: Output, code: i32, stdout: &str, stderr: &str) {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    assert_eq!((text(&output.stdout), text(&output.stderr)), (stdout.to_string(), stderr.to_string()));
    assert_eq!((output.status.code(), output.status.signal()), (Some(code), None));
}

/// Whether the system has to load libraries for it.
fn is_dynamic(file: &[u8]) -> bool {
    file.windows(7).any(|w| w == b"/ld-lin")
}

#[test]
fn says_hello() {
    let mut p = Program::new();
    p.code[0] = p.say(Asm::new(), 1, "Halo dunia\n").ret();
    check(p.run(), 0, "Halo dunia\n", "");
    assert!(!is_dynamic(&stub().link(&p.module, &p.code)));
}

#[test]
fn uses_libm_when_it_is_needed() {
    let mut p = Program::new();
    let numbers = p.words(&[2f64.to_bits(), 0.5f64.to_bits()]);
    // movsd xmm0, [numbers]; movsd xmm1, [numbers + 8]
    let asm = Asm::new().at(&[0xF2, 0x0F, 0x10, 0x04], numbers, 0).at(&[0xF2, 0x0F, 0x10, 0x0C], numbers, 8);
    let asm = asm.rt(Rt::wr_pow, &[]).rt(Rt::wr_write_f64, &[Number(1)]);
    p.code[0] = asm.ret();
    check(p.run(), 0, "1.4142135623730951", "");
    assert!(is_dynamic(&stub().link(&p.module, &p.code)));
}

#[test]
fn panics_with_a_position() {
    let mut p = Program::new();
    let message = p.text("no such thing");
    let asm = p.say(Asm::new(), 1, "before, ");
    p.code[0] = asm.rt(Rt::wr_panic, &[Address(message), Number(12)]).ret();
    check(p.run(), 101, "before, ", "panic: no such thing\n  at main.wr:12\n");
}

#[test]
fn ends_with_a_code() {
    let mut p = Program::new();
    let asm = p.say(Asm::new(), 1, "bye");
    p.code[0] = asm.rt(Rt::wr_exit, &[Number(7)]).ret();
    check(p.run(), 7, "bye", "");
}

#[test]
fn reports_an_error_that_nobody_caught() {
    let mut p = Program::new();
    // mov dword [wr_err], 1
    p.code[0] = Asm::new().at(&[0xC7, 0x04], Rt::wr_err.sym(), 0).bytes(&[1, 0, 0, 0]).ret();
    p.code[1] = p.say(Asm::new(), 2, "uncaught").rt(Rt::wr_exit, &[Number(1)]).ret();
    check(p.run(), 1, "", "uncaught");
}

#[test]
fn survives_a_full_stack() {
    let mut p = Program::new();
    let endless = Sym::Fun(2);
    p.fun("endless", Asm::new().call(endless, &[]).ret());
    p.code[0] = p.say(Asm::new(), 1, "down ").call(endless, &[]).ret();
    check(p.run(), 101, "down ", "panic: stack overflow (infinite recursion?)\n");
}

/// Functions of all sizes at their addresses, all kinds of relocations, writable data.
#[test]
fn places_functions_and_data() {
    let mut p = Program::new();
    let counter = p.words(&[1000]);
    let table = p.words(&[0; 40]);
    let mut asm = Asm::new();
    for i in 0..40u32 {
        // add dword [counter], i; then bytes that never run
        let mut code = Asm::new().at(&[0x83, 0x04], counter, 0).bytes(&[i as u8]).ret();
        code.bytes.resize(code.bytes.len() + i as usize, 0x90);
        let f = p.fun(&format!("add{i}"), code);
        p.module.pointers.push((offset(table) + 8 * i, f));
        asm = if i % 2 == 0 {
            asm.call(f, &[])
        } else {
            // call [table + 8 * i]
            asm.bytes(&[0xFF, 0x15]).reloc(table, 8 * i as i32 - 4, RelocKind::Relative)
        };
    }
    // mov rsi, [counter], relative to the instruction pointer
    let asm = asm.bytes(&[0x48, 0x8B, 0x35]).reloc(counter, -4, RelocKind::Relative).bytes(&[0xBF, 1, 0, 0, 0]);
    p.code[0] = asm.rt(Rt::wr_write_i64, &[]).ret();
    check(p.run(), 0, "1780", "");

    let stub = stub();
    let mut last = CODE_BASE - 1;
    for n in 0..p.code.len() as u32 {
        let address = stub.address_of(Sym::Fun(n), &p.code);
        assert!(address % 16 == 0 && address > last, "{address:#x} behind {last:#x}");
        last = address + p.code[n as usize].bytes.len() as u32 - 1;
    }
    assert_eq!(stub.address_of(counter, &p.code), DATA_BASE + offset(counter));
}

#[test]
fn has_arguments_and_the_environment() {
    let mut p = Program::new();
    let mut literal = |text: &str| {
        // A static wr_str: count with the mark of immortal objects, three lengths, text.
        let size = text.len() as u64;
        let sym = p.words(&[1 << 31, size, size, size]);
        p.text(text);
        sym
    };
    let (comma, name) = (literal(", "), literal("WRK_TEST"));
    let asm = Asm::new().rt(Rt::wrk_args, &[]).rt(Rt::wrk_join, &[Address(comma), Result]).keep();
    // wr_write(1, text + 32, its length): lea rsi, [rbx + 32]; mov edx, [rbx + 8]
    let write = |asm: Asm| asm.bytes(&[0x48, 0x8D, 0x73, 32, 0x8B, 0x53, 8, 0xBF, 1, 0, 0, 0]).rt(Rt::wr_write, &[]);
    p.code[0] = write(write(asm).rt(Rt::wr_env, &[Address(name)]).keep()).ret();
    check(start(&stub().link(&p.module, &p.code), &[("WRK_TEST", " hé")]), 0, "first, second hé", "");
}

/// The functions that `extern` declarations name, in both variants.
#[test]
fn finds_native_functions() {
    let external = |name| Sym::Abs(stub().external(name).unwrap_or_else(|| panic!("no {name}")));
    let mut p = Program::new();
    let asm = p.say(Asm::new(), 1, "left");
    p.code[0] = asm.call(external("wr_os_leave"), &[Number(3)]).ret();
    check(p.run(), 3, "left", "");
    assert!(!is_dynamic(&stub().link(&p.module, &p.code)));

    // Never called, but it needs libc.
    let local_time = Asm::new().call(external("wr_time_offset"), &[]).ret();
    p.fun("offset", local_time);
    check(p.run(), 3, "left", "");
    assert!(is_dynamic(&stub().link(&p.module, &p.code)));
    assert_eq!(stub().external("wr_no_such_function"), None);
}

#[test]
fn knows_all_names() {
    let stub = stub();
    let mut all: Vec<u32> = (0..NAMES.len() as u16).map(|n| stub.rt(n)).collect();
    let (least, most) = (0x40_0000, CODE_BASE);
    let std = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
    let mut externals = 0;
    for file in ["_host.wr", "_process.wr", "game.wr", "http.wr", "os.wr", "time.wr"] {
        let text = fs::read_to_string(std.join(file)).expect("a module of the library");
        for name in text.split('"').filter(|t| t.starts_with("wr_") && !t.contains(' ')) {
            all.push(stub.external(name).unwrap_or_else(|| panic!("{file} names {name}")));
            externals += 1;
        }
    }
    assert!(externals > 90, "{externals}");
    for (i, address) in all.iter().enumerate() {
        assert!((least..most).contains(address), "{i}: {address:#x}");
    }
    all.sort();
    all.dedup();
    assert!(all.len() > NAMES.len() + externals - 5, "different names have the same address");
}

#[test]
fn writes_a_symbol_table() {
    let mut p = Program::new();
    let helper = p.fun("module.Class.héllo", Asm::new().ret());
    p.code[0] = p.say(Asm::new(), 1, "x").call(helper, &[]).ret();
    let file = stub().link_with(&p.module, &p.code, true);
    check(start(&file, &[]), 0, "x", "");

    let Some(listing) = tool("nm", &["--defined-only"], &file) else { return };
    let find = |name: &str| {
        let line = listing.lines().find(|l| l.ends_with(&format!(" t {name}")));
        let address = line.and_then(|l| l.split(' ').next()).unwrap_or_else(|| panic!("no {name} in\n{listing}"));
        u32::from_str_radix(address, 16).expect("hexadecimal")
    };
    assert_eq!(find("module.Class.héllo"), stub().address_of(helper, &p.code));
    assert_eq!(find("run"), CODE_BASE);
    assert!(listing.lines().count() > 200);
    let problems = tool("readelf", &["-a", "-W"], &file).expect("it came with nm");
    assert!(!problems.contains("readelf: "), "{problems}");
}

/// Output of a program of binutils for a file. `None` if it is not installed.
fn tool(name: &str, options: &[&str], file: &[u8]) -> Option<String> {
    let path = path(name);
    fs::write(&path, file).expect("the folder is writable");
    let output = Command::new(name).args(options).arg(&path).output();
    fs::remove_file(path).expect("it is there");
    let output = output.ok()?;
    Some([output.stdout, output.stderr].map(|b| String::from_utf8_lossy(&b).into_owned()).concat())
}

#[test]
fn links_big_programs() {
    let mut p = Program::new();
    // Each function adds one to the number in eax and calls the next one.
    let count = 30_000;
    for i in 0..count {
        let asm = Asm::new().bytes(&[0xFF, 0xC0]);
        let code = if i + 1 < count { asm.call(Sym::Fun(i + 3), &[]).ret() } else { asm.ret() };
        p.fun("", code);
    }
    let asm = Asm::new().bytes(&[0x31, 0xC0]).call(Sym::Fun(2), &[]);
    p.code[0] = asm.bytes(&[0x48, 0x89, 0xC6, 0xBF, 1, 0, 0, 0]).rt(Rt::wr_write_i64, &[]).ret();
    p.module.data.resize(3 << 20, 1);
    check(p.run(), 0, "30000", "");
}

// ------------------------------------------------------------ the checked variant

fn checked() -> &'static Stub {
    static STUB: std::sync::OnceLock<Stub> = std::sync::OnceLock::new();
    STUB.get_or_init(|| Stub::checked(Path::new(env!("CARGO_TARGET_TMPDIR"))).unwrap_or_else(|e| panic!("{e}")))
}

/// Runs a program with the checks. In its message the names of functions replace the addresses.
fn run_checked(p: &Program, code: i32, stdout: &str, stderr: &str) {
    let stub = checked();
    let mut output = start(&stub.link(&p.module, &p.code), &[]);
    let mut text = String::from_utf8_lossy(&output.stderr).into_owned();
    while let Some(at) = text.find("0x100") {
        let end = text[at + 2..].find(|c: char| !c.is_ascii_hexdigit()).map_or(text.len(), |n| at + 2 + n);
        let address = u32::from_str_radix(&text[at + 2..end], 16).expect("hexadecimal");
        let name = stub.function_at(address, &p.module, &p.code).expect("a function of the program");
        text.replace_range(at..end, name.split('+').next().unwrap_or(""));
    }
    output.stderr = text.into_bytes();
    check(output, code, stdout, stderr);
}

/// A program with an object of 40 bytes in rbx, whose count is 1.
fn with_object() -> (Program, Asm) {
    let mut p = Program::new();
    // mov dword [rax], 1
    let make = Asm::new().rt(Rt::wrk_checked_alloc, &[Number(40)]).bytes(&[0xC7, 0x00, 1, 0, 0, 0]).ret();
    let make = p.fun("make", make);
    (p, Asm::new().call(make, &[]).keep())
}

#[test]
fn checked_programs_run() {
    let (mut p, asm) = with_object();
    let asm = p.say(asm, 1, "fine");
    let asm = asm.rt(Rt::wrk_checked_retain, &[Kept]).rt(Rt::wrk_checked_release, &[Kept]);
    p.code[0] = asm.rt(Rt::wrk_checked_release, &[Kept]).rt(Rt::wrk_checked_free, &[Kept, Number(40)]).ret();
    run_checked(&p, 0, "fine", "");
}

#[test]
fn checked_programs_report_leaks() {
    let (mut p, asm) = with_object();
    p.code[0] = asm.rt(Rt::wrk_checked_alloc, &[Number(1)]).ret();
    run_checked(&p, 0, "", "leak: 2 objects still alive (reference cycle? use `weak`)\n");
    let output = start(&checked().link(&p.module, &p.code), &[("WRK_LEAKS", "1")]);
    let text = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(text.contains(" alive (reference cycle? use `weak`)\n  block 1 of 40 bytes, made by 0x100"), "{text}");
    assert!(text.contains(", count 1\n") && text.contains("\n  block 2 of 1 bytes, made by 0x100"), "{text}");
}

/// Changes the code that uses an object.
type Use = fn(Asm) -> Asm;

#[test]
fn checked_programs_find_dead_objects() {
    let cases: [(Use, &str, bool); 5] = [
        (|a| a.rt(Rt::wrk_checked_retain, &[Kept]), "retain of a dead object, by run", true),
        (|a| a.rt(Rt::wrk_checked_release, &[Kept]), "release of a dead object, by run", true),
        (|a| a.rt(Rt::wrk_checked_free, &[Kept, Number(40)]), "a block was freed twice, by run", true),
        // mov byte [rbx + 7], 1
        (|a| a.bytes(&[0xC6, 0x43, 7, 1]), "a dead block was changed", true),
        // What is read from a dead object is no address: mov rax, [rbx + 8]; mov eax, [rax]
        (|a| a.bytes(&[0x48, 0x8B, 0x43, 8, 0x8B, 0]), "signal 11 (a dead or uninitialised object?), by run", false),
    ];
    for (then, message, block) in cases {
        let (mut p, asm) = with_object();
        // mov rbx, rdi
        let end = Asm::new().bytes(&[0x48, 0x89, 0xFB]).rt(Rt::wrk_checked_release, &[Kept]);
        let end = p.fun("end", end.rt(Rt::wrk_checked_free, &[Kept, Number(40)]).ret());
        p.code[0] = then(asm.call(end, &[Kept])).ret();
        let block = if block { " (block 1 of 40 bytes, made by make, ended by end)" } else { "" };
        run_checked(&p, 99, "", &format!("checked run: {message}{block}\n"));
    }
}

#[test]
fn checked_programs_find_other_mistakes() {
    let cases: [(Use, &str); 5] = [
        (
            |a| a.rt(Rt::wrk_checked_release, &[Kept]).rt(Rt::wrk_checked_release, &[Kept]),
            "release of an object whose count is 0, by run (block 1 of 40 bytes, made by make)",
        ),
        (
            |a| a.rt(Rt::wrk_checked_release, &[Kept]).rt(Rt::wrk_checked_retain, &[Kept]),
            "retain of an object whose count is 0, by run (block 1 of 40 bytes, made by make)",
        ),
        (
            |a| a.rt(Rt::wrk_checked_free, &[Kept, Number(48)]),
            "a block was freed with the wrong size, by run (block 1 of 40 bytes, made by make)",
        ),
        // add rbx, 8
        (
            |a| a.bytes(&[0x48, 0x83, 0xC3, 8]).rt(Rt::wrk_checked_retain, &[Kept]),
            "retain of something that is no object, by run",
        ),
        // mov byte [rbx + 40], 1
        (
            |a| a.bytes(&[0xC6, 0x43, 40, 1]).rt(Rt::wrk_checked_free, &[Kept, Number(40)]),
            "something was written behind a block, by run (block 1 of 40 bytes, made by make)",
        ),
    ];
    for (then, message) in cases {
        let (mut p, asm) = with_object();
        p.code[0] = then(asm).ret();
        run_checked(&p, 99, "", &format!("checked run: {message}\n"));
    }
}

/// The runtime uses the same checks for what it does itself.
#[test]
fn the_runtime_counts_through_the_checks() {
    let (mut p, asm) = with_object();
    let kind = p.words(&[8 | 1 << 32, 0, 0]); // a wrk_elem: 8 bytes, WRK_REF
    let elements = p.words(&[0]);
    // mov [elements], rbx
    let asm = asm.at(&[0x48, 0x89, 0x1C], elements, 0);
    let asm = asm.rt(Rt::wrk_checked_release, &[Kept]).rt(Rt::wrk_checked_free, &[Kept, Number(40)]);
    p.code[0] = asm.rt(Rt::wrk_list_of, &[Address(elements), Number(1), Address(kind)]).ret();
    let output = start(&checked().link(&p.module, &p.code), &[]);
    let text = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(text.starts_with("checked run: retain of a dead object, by 0x4"), "{text}");
    assert_eq!(output.status.code(), Some(99));
}

#[test]
fn finds_functions_by_address() {
    let mut p = Program::new();
    p.code[0] = p.say(Asm::new(), 1, "x").ret();
    let find = |address| stub().function_at(address, &p.module, &p.code);
    assert_eq!(find(CODE_BASE + 5), Some("run+0x5".to_string()));
    assert_eq!(find(stub().address_of(UNCAUGHT, &p.code)), Some("uncaught+0x0".to_string()));
    assert_eq!(find(stub().address_of(Rt::wr_panic.sym(), &p.code) + 1), Some("wr_panic+0x1".to_string()));
    assert_eq!(find(1), None);
}
