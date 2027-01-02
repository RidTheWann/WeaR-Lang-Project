//! The variant of the runtime that finds mistakes in the counting of references. There is one for Linux only.

use super::*;

fn checked() -> &'static Stub {
    static STUB: std::sync::OnceLock<Stub> = std::sync::OnceLock::new();
    STUB.get_or_init(|| Stub::checked(Path::new(env!("CARGO_TARGET_TMPDIR"))).unwrap_or_else(|e| panic!("{e}")))
}

/// Runs a program with the checks. In its message the names of functions replace the addresses.
fn run_checked(p: &Program, code: i32, stdout: &str, stderr: &str) {
    let stub = checked();
    let mut end = start(System::Linux, &p.link(stub), &[]);
    let text = &mut end.stderr;
    while let Some(at) = text.find("0x80") {
        let end = text[at + 2..].find(|c: char| !c.is_ascii_hexdigit()).map_or(text.len(), |n| at + 2 + n);
        let address = u32::from_str_radix(&text[at + 2..end], 16).expect("hexadecimal");
        let name = stub.function_at(address, &p.module, &p.code).expect("a function of the program");
        text.replace_range(at..end, name.split('+').next().unwrap_or(""));
    }
    check(end, code, stdout, stderr);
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
    let text = start(System::Linux, &p.link(checked()), &[("WRK_LEAKS", "1")]).stderr;
    assert!(text.contains(" alive (reference cycle? use `weak`)\n  block 1 of 40 bytes, made by 0x80"), "{text}");
    assert!(text.contains(", count 1\n") && text.contains("\n  block 2 of 1 bytes, made by 0x80"), "{text}");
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
    let end = start(System::Linux, &p.link(checked()), &[]);
    assert!(end.stderr.starts_with("checked run: retain of a dead object, by 0x4"), "{end:?}");
    assert_eq!(end.code, Some(99));
}
