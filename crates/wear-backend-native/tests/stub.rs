//! Links programs whose machine code is written by hand, and runs them.
//!
//! On Linux they are also made for Windows, and run with Wine if `WINEPREFIX` says where it has its files. They do the
//! same on both systems. Without a C compiler at build time there is no runtime, and nothing to test.

#![cfg(all(any(target_os = "linux", target_os = "windows"), target_arch = "x86_64"))]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use wear_backend_native::mir::{Fun, Sym};
use wear_backend_native::rt::{Rt, NAMES};
use wear_backend_native::stub::{Stub, DATA_BASE};
use wear_backend_native::{Code, Module, Reloc, RelocKind, System};

#[cfg(target_os = "linux")]
#[path = "stub/checked.rs"]
mod checked;

/// What goes into an argument register.
#[derive(Clone, Copy)]
enum Arg {
    Number(u32),
    Address(Sym),
    /// The result of the last call.
    Result,
    /// What `keep` has put aside.
    #[cfg_attr(windows, allow(dead_code))] // only the tests of the checked variant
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
        let pointers = vec![(0, RUN), (8, UNCAUGHT)];
        let module = Module { funs: vec![], data: vec![0; SIZE], pointers, quiet: false };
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
    fn link(&self, stub: &Stub) -> Vec<u8> {
        stub.link(&self.module, &self.code).expect("the runtime has everything")
    }
    /// Runs it on all systems that there are here.
    fn run(&self) -> End {
        self.run_with(&[])
    }
    /// With more variables of the environment.
    fn run_with(&self, env: &[(&str, &str)]) -> End {
        let run = |system: &System| start(*system, &self.link(stub_for(*system)), env);
        let all: Vec<End> = systems().iter().map(run).collect();
        all.iter().for_each(|end| assert_eq!(*end, all[0]));
        all[0].clone()
    }
    /// The address of a symbol.
    fn find(&self, sym: Sym) -> u32 {
        stub().address_of(sym, &self.module, &self.code)
    }
}

fn offset(data: Sym) -> u32 {
    match data {
        Sym::Data(at) => at,
        _ => panic!("not data: {data:?}"),
    }
}

/// The runtime for this system.
fn stub() -> &'static Stub {
    stub_for(System::HOST.expect("these tests are only for systems with a runtime"))
}

fn stub_for(system: System) -> &'static Stub {
    Stub::pick(system).expect("the tests need a C compiler at build time")
}

/// The systems whose programs can run here.
fn systems() -> &'static [System] {
    match std::env::var_os("WINEPREFIX") {
        Some(_) if cfg!(target_os = "linux") => &[System::Linux, System::Windows],
        _ => System::HOST.as_slice(),
    }
}

/// A new path for a file of these tests.
fn path(name: &str) -> PathBuf {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}-{n}", std::process::id()))
}

/// What a program has left: its exit code and its output. Without a code it was stopped by a signal.
#[derive(Clone, PartialEq, Debug)]
struct End {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Runs an executable.
fn start(system: System, file: &[u8], env: &[(&str, &str)]) -> End {
    let (path, outputs) = (path("program").with_extension("exe"), [path("stdout"), path("stderr")]);
    fs::write(&path, file).expect("the folder is writable");
    #[cfg(unix)]
    fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).expect("it is our file");
    // No pipes: Wine starts services with its first program, and they would keep them open.
    let [stdout, stderr] = outputs.each_ref().map(|path| fs::File::create(path).expect("the folder is writable"));
    let mut command = Command::new(if System::HOST == Some(system) { path.as_os_str() } else { "wine".as_ref() });
    if System::HOST != Some(system) {
        // Wine reads arguments and variables as texts of the locale.
        command.arg(&path).env("WINEDEBUG", "-all").env("LC_ALL", "C.UTF-8");
    }
    command.args(["first", "second"]).envs(env.to_vec()).stdin(Stdio::null()).stdout(stdout).stderr(stderr);
    // Another thread that starts a process at this moment has the file still open for writing in its copy.
    let status = loop {
        match command.status() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => std::thread::yield_now(),
            result => break result.expect("it starts"),
        }
    };
    drop(command);
    let [stdout, stderr] = outputs.each_ref().map(|path| {
        let bytes = fs::read(path).expect("it is there");
        String::from_utf8_lossy(&bytes).into_owned()
    });
    // A scanner for viruses may still look at them.
    outputs.iter().chain([&path]).for_each(|path| drop(fs::remove_file(path)));
    End { code: status.code(), stdout, stderr }
}

#[track_caller]
fn check(end: End, code: i32, stdout: &str, stderr: &str) {
    assert_eq!(end, End { code: Some(code), stdout: stdout.to_string(), stderr: stderr.to_string() });
}

/// Whether the system has to load the library for C with the program: only the bigger runtime uses it.
fn loads_libc(file: &[u8], system: System) -> bool {
    let name: &[u8] = if system == System::Windows { b"ucrtbase.dll" } else { b"/ld-linux" };
    file.windows(name.len()).any(|w| w == name)
}

#[test]
fn says_hello() {
    let mut p = Program::new();
    p.code[0] = p.say(Asm::new(), 1, "Halo dunia\n").ret();
    check(p.run(), 0, "Halo dunia\n", "");
    systems().iter().for_each(|s| assert!(!loads_libc(&p.link(stub_for(*s)), *s)));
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
    systems().iter().for_each(|s| assert!(loads_libc(&p.link(stub_for(*s)), *s)));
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

    let mut last = DATA_BASE + p.module.data.len() as u32 - 1;
    for n in 0..p.code.len() as u32 {
        let address = p.find(Sym::Fun(n));
        assert!(address % 16 == 0 && address > last, "{address:#x} behind {last:#x}");
        last = address + p.code[n as usize].bytes.len() as u32 - 1;
    }
    assert_eq!(p.find(counter), DATA_BASE + offset(counter));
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
    check(p.run_with(&[("WRK_TEST", " hé")]), 0, "first, second hé", "");
}

/// The functions that `extern` declarations name. Each runtime has them at its own addresses.
#[test]
fn finds_native_functions() {
    for &system in systems() {
        let external = |name| Sym::Abs(stub_for(system).external(name).unwrap_or_else(|| panic!("no {name}")));
        let mut p = Program::new();
        let asm = p.say(Asm::new(), 1, "left");
        p.code[0] = asm.call(external("wr_os_leave"), &[Number(3)]).ret();
        let small = p.link(stub_for(system));
        check(start(system, &small, &[]), 3, "left", "");
        assert!(!loads_libc(&small, system));

        // Never called, but only the bigger runtime has it.
        let local_time = Asm::new().call(external("wr_time_offset"), &[]).ret();
        p.fun("offset", local_time);
        let big = p.link(stub_for(system));
        check(start(system, &big, &[]), 3, "left", "");
        assert!(loads_libc(&big, system));
        assert_eq!(stub_for(system).external("wr_no_such_function"), None);
    }
}

#[test]
fn knows_all_names() {
    let stub = stub();
    let mut all: Vec<u32> = (0..NAMES.len() as u16).map(|n| stub.rt(n)).collect();
    let (least, most) = (0x40_0000, DATA_BASE);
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

#[cfg(target_os = "linux")]
#[test]
fn writes_a_symbol_table() {
    let mut p = Program::new();
    let helper = p.fun("module.Class.héllo", Asm::new().ret());
    p.code[0] = p.say(Asm::new(), 1, "x").call(helper, &[]).ret();
    let file = stub().link_with(&p.module, &p.code, true).expect("the runtime has everything");
    check(start(System::Linux, &file, &[]), 0, "x", "");

    let Some(listing) = tool("nm", &["--defined-only"], &file) else { return };
    let find = |name: &str| {
        let line = listing.lines().find(|l| l.ends_with(&format!(" t {name}")));
        let address = line.and_then(|l| l.split(' ').next()).unwrap_or_else(|| panic!("no {name} in\n{listing}"));
        u32::from_str_radix(address, 16).expect("hexadecimal")
    };
    assert_eq!(find("module.Class.héllo"), p.find(helper));
    assert_eq!(find("run"), p.find(RUN));
    assert!(listing.lines().count() > 200);
    let problems = tool("readelf", &["-a", "-W"], &file).expect("it came with nm");
    assert!(!problems.contains("readelf: "), "{problems}");
}

/// Output of a program of binutils for a file. `None` if it is not installed.
#[cfg(target_os = "linux")]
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

#[test]
fn finds_functions_by_address() {
    let mut p = Program::new();
    p.code[0] = p.say(Asm::new(), 1, "x").ret();
    let find = |address| stub().function_at(address, &p.module, &p.code);
    assert_eq!(find(p.find(RUN) + 5), Some("run+0x5".to_string()));
    assert_eq!(find(p.find(UNCAUGHT)), Some("uncaught+0x0".to_string()));
    assert_eq!(find(p.find(Rt::wr_panic.sym()) + 1), Some("wr_panic+0x1".to_string()));
    assert_eq!(find(1), None);
}
