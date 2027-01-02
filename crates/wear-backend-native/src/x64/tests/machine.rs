//! Runs machine code inside the process of the tests.
//!
//! The code lies below 2 GiB, and so do small stubs that lead to the functions of the [`World`]. The stubs destroy
//! all registers that a function may destroy. Faults of the processor come back as errors.

use super::world::*;
use crate::mir::*;
use crate::stub::DATA_BASE;
use crate::{Code, RelocKind};
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, Once};

const DATA: u64 = DATA_BASE as u64;
const REGIONS: u32 = 64;
const CODE_SIZE: usize = 4 << 20;
/// Every function starts at an address that does not depend on the code.
const ENTRIES: usize = 64 * 64;
const STUBS: usize = 256 * 32;
/// What the callee-saved registers contain when the program starts.
const SAVED: [u64; 6] =
    [0x1b1b_1b1b_1b1b_1b1b, 0x2b2b_2b2b_2b2b_2b2b, 0x3c3c_3c3c_3c3c_3c3c, 0x4d4d_4d4d, u64::MAX, 0x6f6f_6f6f];

extern "C" {
    fn mmap(at: *mut c_void, len: usize, protection: i32, flags: i32, file: i32, offset: i64) -> *mut c_void;
    fn munmap(at: *mut c_void, len: usize) -> i32;
    fn sigaction(signal: i32, new: *const SigAction, old: *mut SigAction) -> i32;
    fn sigaltstack(new: *const SigStack, old: *mut SigStack) -> i32;
    fn pthread_self() -> u64;
    fn pthread_kill(thread: u64, signal: i32) -> i32;

    /// The second one is a `Run`.
    fn kilat_test_enter(code: u64, run: *mut c_void) -> u64;
    fn kilat_test_leave();
    fn kilat_test_gate();
}

#[repr(C)]
struct SigAction {
    handler: extern "C" fn(i32, *const c_void, *mut u64),
    mask: [u64; 16],
    flags: i32,
    restorer: usize,
}

#[repr(C)]
struct SigStack {
    at: *mut c_void,
    flags: i32,
    size: usize,
}

/// Registers on the way into a program and out of it. The assembler below knows the offsets.
#[repr(C)]
struct Run {
    /// 0: arguments, then results.
    ints: [u64; 6],
    floats: [u64; 8],
    /// 112: `rsp` of the routine that called the program.
    stack: u64,
    /// 120: `rsp` after the program.
    stack_after: u64,
    /// 128
    saved: [u64; 6],
    /// 176: what the callee-saved registers contained afterwards.
    saved_after: [u64; 6],
    world: *mut World<'static>,
    /// Number of the signal that came, 0: none.
    signal: AtomicI32,
    at: AtomicU64,
    /// A function of the world is running.
    inside: AtomicBool,
}

/// Registers of a call from the program to a stub.
#[repr(C)]
struct Gate {
    ints: [u64; 6],
    floats: [u64; 8],
    stack: *const u64,
    number: u64,
}

thread_local! {
    static RUN: Cell<*mut Run> = const { Cell::new(std::ptr::null_mut()) };
}

// `kilat_test_leave` is where a program ends that does not return. The first value of its frame is the address of the
// `Run`.
std::arch::global_asm!(
    r#"
    .globl kilat_test_enter, kilat_test_leave, kilat_test_gate
kilat_test_enter:
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    push rsi
    mov [rsi + 112], rsp
    mov rax, rdi
    mov r11, rsi
    mov rdi, [r11]
    mov rsi, [r11 + 8]
    mov rdx, [r11 + 16]
    mov rcx, [r11 + 24]
    mov r8, [r11 + 32]
    mov r9, [r11 + 40]
    movsd xmm0, [r11 + 48]
    movsd xmm1, [r11 + 56]
    movsd xmm2, [r11 + 64]
    movsd xmm3, [r11 + 72]
    movsd xmm4, [r11 + 80]
    movsd xmm5, [r11 + 88]
    movsd xmm6, [r11 + 96]
    movsd xmm7, [r11 + 104]
    mov rbx, [r11 + 128]
    mov rbp, [r11 + 136]
    mov r12, [r11 + 144]
    mov r13, [r11 + 152]
    mov r14, [r11 + 160]
    mov r15, [r11 + 168]
    call rax
    mov r11, [rsp]
    mov [r11 + 120], rsp
    mov [r11], rax
    mov [r11 + 8], rdx
    mov [r11 + 16], rcx
    mov [r11 + 24], rsi
    mov [r11 + 32], rdi
    mov [r11 + 40], r8
    movsd [r11 + 48], xmm0
    movsd [r11 + 56], xmm1
    movsd [r11 + 64], xmm2
    movsd [r11 + 72], xmm3
    movsd [r11 + 80], xmm4
    movsd [r11 + 88], xmm5
    movsd [r11 + 96], xmm6
    movsd [r11 + 104], xmm7
    mov [r11 + 176], rbx
    mov [r11 + 184], rbp
    mov [r11 + 192], r12
    mov [r11 + 200], r13
    mov [r11 + 208], r14
    mov [r11 + 216], r15
    xor eax, eax
kilat_test_leave:
    cld
    pop rsi
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret

kilat_test_gate:
    push rbx
    mov rbx, rsp
    sub rsp, 144
    and rsp, -16
    mov [rsp], rdi
    mov [rsp + 8], rsi
    mov [rsp + 16], rdx
    mov [rsp + 24], rcx
    mov [rsp + 32], r8
    mov [rsp + 40], r9
    movsd [rsp + 48], xmm0
    movsd [rsp + 56], xmm1
    movsd [rsp + 64], xmm2
    movsd [rsp + 72], xmm3
    movsd [rsp + 80], xmm4
    movsd [rsp + 88], xmm5
    movsd [rsp + 96], xmm6
    movsd [rsp + 104], xmm7
    lea rax, [rbx + 16]
    mov [rsp + 112], rax
    mov [rsp + 120], r11
    mov rdi, rsp
    call {dispatch}
    test rax, rax
    jz 2f
    mov rsp, rax
    mov eax, 1
    jmp kilat_test_leave
2:
    mov rax, [rsp]
    mov rdx, [rsp + 8]
    mov rcx, [rsp + 16]
    mov rsi, [rsp + 24]
    mov rdi, [rsp + 32]
    mov r8, [rsp + 40]
    mov r9, 0x7999999999999999
    mov r10, -2
    mov r11, 0x7bbbbbbbbbbbbbbb
    movsd xmm0, [rsp + 48]
    movsd xmm1, [rsp + 56]
    movsd xmm2, [rsp + 64]
    movsd xmm3, [rsp + 72]
    movsd xmm4, [rsp + 80]
    movsd xmm5, [rsp + 88]
    movsd xmm6, [rsp + 96]
    movsd xmm7, [rsp + 104]
    pcmpeqd xmm8, xmm8
    pcmpeqd xmm9, xmm9
    pcmpeqd xmm10, xmm10
    pcmpeqd xmm11, xmm11
    pcmpeqd xmm12, xmm12
    pcmpeqd xmm13, xmm13
    pcmpeqd xmm14, xmm14
    pcmpeqd xmm15, xmm15
    mov rsp, rbx
    pop rbx
    ret
"#,
    dispatch = sym dispatch,
);

/// A function of the world. Returns 0, or the stack to go back to when the program ends here.
extern "C" fn dispatch(gate: *mut Gate) -> u64 {
    // SAFETY: the stub made `gate`, and `RUN` is set while a program runs.
    let (gate, run) = unsafe { (&mut *gate, &*RUN.get()) };
    run.inside.store(true, Ordering::SeqCst);
    let back = answer(gate, run);
    run.inside.store(false, Ordering::SeqCst);
    if run.signal.load(Ordering::SeqCst) != 0 { run.stack } else { back }
}

fn answer(gate: &mut Gate, run: &Run) -> u64 {
    // SAFETY: nobody else uses the world while the program runs.
    let world = unsafe { &mut *run.world };
    if gate.stack as u64 % 16 != 0 {
        world.broken = Some(format!("function {} called with a crooked stack", gate.number));
        return run.stack;
    }
    let mut args = |types: &[Ty]| {
        let (mut i, mut x, mut s) = (0, 0, 0);
        let mut from = |regs: &[u64], n: &mut usize| {
            *n += 1;
            regs.get(*n - 1).copied().unwrap_or_else(|| {
                s += 1;
                // SAFETY: the caller has put as many arguments there as the function has.
                unsafe { gate.stack.add(s - 1).read() }
            })
        };
        types
            .iter()
            .map(|t| match t.class() {
                Class::Int => from(&gate.ints, &mut i),
                Class::Float => from(&gate.floats, &mut x),
            })
            .collect()
    };
    let Ok(rets) = world.call(gate.number as u16, &mut args) else { return run.stack };
    gate.ints = [0x5555_6666_7777_8888; 6];
    gate.floats = [0x7ff4_1111_2222_3333; 8];
    let made_up = gate.number.checked_sub(MADE_UP as u64).map(|n| &world.externals[n as usize].rets);
    let float = |k: usize| made_up.is_some_and(|rets| rets[k].class() == Class::Float);
    let (mut i, mut x) = (0, 0);
    for (k, v) in rets.into_iter().enumerate() {
        let (to, n) = if float(k) { (&mut gate.floats[..], &mut x) } else { (&mut gate.ints[..], &mut i) };
        to[*n] = v;
        *n += 1;
    }
    0
}

// Offsets of registers in the `ucontext_t` of the C library, in units of eight bytes.
const CONTEXT_RAX: usize = 5 + 13;
const CONTEXT_RSP: usize = 5 + 15;
const CONTEXT_RIP: usize = 5 + 16;

/// A fault of the processor, or the signal of the watchdog: the program ends.
extern "C" fn fault(signal: i32, _: *const c_void, context: *mut u64) {
    let run = RUN.get();
    if run.is_null() {
        // The watchdog came too late, or it is not a fault of a program.
        if signal != SIGUSR1 {
            std::process::abort();
        }
        return;
    }
    // SAFETY: the system passes the registers, and `run` belongs to this thread.
    unsafe {
        let run = &*run;
        run.signal.store(signal, Ordering::SeqCst);
        if signal == SIGUSR1 && run.inside.load(Ordering::SeqCst) {
            return;
        }
        run.at.store(*context.add(CONTEXT_RIP), Ordering::SeqCst);
        *context.add(CONTEXT_RIP) = kilat_test_leave as *const () as u64;
        *context.add(CONTEXT_RSP) = run.stack;
        *context.add(CONTEXT_RAX) = 2;
    }
}

const SIGILL: i32 = 4;
const SIGTRAP: i32 = 5;
const SIGBUS: i32 = 7;
const SIGFPE: i32 = 8;
const SIGUSR1: i32 = 10;
const SIGSEGV: i32 = 11;

/// Threads: whether a program runs there, and how often the watchdog has seen it.
static RUNNING: Mutex<Vec<(u64, bool, u32)>> = Mutex::new(vec![]);
/// Number of the next region, and the ones that were given back.
static FREE: Mutex<(u32, Vec<u32>)> = Mutex::new((0, vec![]));

fn start() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: plain calls of the C library; nothing else uses these addresses in a process of the tests.
        unsafe {
            let size = (REGIONS * REGION) as usize;
            // Private, without a file, at this address and only if it is free.
            let at = mmap(DATA as *mut c_void, size, 3, 0x10_0022, -1, 0);
            assert_eq!(at as u64, DATA, "no memory for the data of the tests");
            for signal in [SIGILL, SIGTRAP, SIGBUS, SIGFPE, SIGUSR1, SIGSEGV] {
                // With information, on its own stack, and not blocked afterwards.
                let action = SigAction { handler: fault, mask: [0; 16], flags: 0x4800_0004, restorer: 0 };
                assert_eq!(sigaction(signal, &action, std::ptr::null_mut()), 0);
            }
        }
        std::thread::spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let mut seen = RUNNING.lock().unwrap();
            for (thread, _, times) in seen.iter_mut().filter(|r| r.1) {
                *times += 1;
                if *times > 2 {
                    // SAFETY: the thread is in `run` and cannot end while the lock is held.
                    unsafe { pthread_kill(*thread, SIGUSR1) };
                }
            }
        });
    });
}

/// Memory for the code and the data of the programs of one thread.
pub struct Machine {
    region: u32,
    code: *mut u8,
    used: usize,
    _stack: Vec<u8>,
}

impl Machine {
    pub fn new() -> Machine {
        start();
        let mut free = FREE.lock().unwrap();
        let region = free.1.pop().unwrap_or_else(|| {
            free.0 += 1;
            free.0 - 1
        });
        drop(free);
        assert!(region < REGIONS, "too many threads");
        // SAFETY: new memory; the signal stack lives as long as the machine, which stays in its thread.
        let (code, stack) = unsafe {
            // To read, write and run; private, without a file, below 2 GiB.
            let code = mmap(std::ptr::null_mut(), CODE_SIZE, 7, 0x62, -1, 0) as *mut u8;
            assert!((code as u64) < 1 << 31, "no memory below 2 GiB");
            let mut stack = vec![0u8; 1 << 16];
            sigaltstack(&SigStack { at: stack.as_mut_ptr().cast(), flags: 0, size: stack.len() }, std::ptr::null_mut());
            (code, stack)
        };
        let mut m = Machine { region, code, used: ENTRIES, _stack: stack };
        // mov r11d, number; mov r10, gate; jmp r10
        for n in 0..(STUBS / 32) as u32 {
            let mut stub = vec![0x41, 0xbb];
            stub.extend(n.to_le_bytes());
            stub.extend([0x49, 0xba]);
            stub.extend((kilat_test_gate as *const () as u64).to_le_bytes());
            stub.extend([0x41, 0xff, 0xe2]);
            stub.resize(32, 0xcc);
            m.write(ENTRIES + 32 * n as usize, &stub);
        }
        m
    }

    fn write(&mut self, at: usize, bytes: &[u8]) {
        assert!(at + bytes.len() <= CODE_SIZE);
        // SAFETY: inside of the memory of the code.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.code.add(at), bytes.len()) }
    }

    /// Address of the region.
    pub fn base(&self) -> u64 {
        DATA + (self.region * REGION) as u64
    }

    /// A symbol in the region.
    pub fn data(&self, offset: u32) -> Sym {
        Sym::Data(self.region * REGION + offset)
    }

    pub fn address(&self, s: Sym) -> u64 {
        match s {
            Sym::Fun(n) => self.code as u64 + 64 * n as u64,
            Sym::Rt(n) => World::runtime(self.base(), self.code as u64 + ENTRIES as u64, n),
            Sym::Data(n) => DATA + n as u64,
            Sym::Abs(n) => n as u64,
        }
    }

    /// The function that starts at an address.
    pub fn function_at(&self, at: u64) -> Option<Sym> {
        let at = at.checked_sub(self.code as u64)? as usize;
        if at < ENTRIES {
            (at % 64 == 0).then_some(Sym::Fun(at as u32 / 64))
        } else {
            (at < ENTRIES + STUBS && at % 32 == 0).then_some(Sym::Rt(((at - ENTRIES) / 32) as u16))
        }
    }

    /// Puts functions into the memory, in place of the ones before. Returns where they are.
    pub fn load(&mut self, codes: &[Code]) -> Vec<u64> {
        self.used = ENTRIES + STUBS;
        let mut places = vec![];
        for c in codes {
            places.push(self.code as u64 + self.used as u64);
            self.write(self.used, &c.bytes);
            self.used = (self.used + c.bytes.len()).next_multiple_of(16);
        }
        for (n, (c, at)) in codes.iter().zip(&places).enumerate() {
            // The start of function `n` for everybody: a jump.
            let entry = self.address(Sym::Fun(n as u32));
            let mut jump = vec![0xe9];
            jump.extend(((*at as i64 - entry as i64 - 5) as i32).to_le_bytes());
            self.write(64 * n, &jump);
            for r in &c.relocs {
                let to = self.address(r.sym) as i64 + r.add as i64;
                let place = *at + r.at as u64;
                let value = match r.kind {
                    RelocKind::Relative => to - place as i64,
                    RelocKind::Absolute => to,
                };
                assert!(i32::try_from(value).is_ok() && r.at as usize + 4 <= c.bytes.len());
                poke(place, value as i32);
            }
        }
        places
    }

    /// Runs function `n`. `None`: a panic of the program ended it. Results: integers, then floats.
    pub fn run(&mut self, world: &mut World, n: u32, ints: &[u64], floats: &[u64]) -> Result<Option<Vec<u64>>, String> {
        let mut run = Run {
            ints: [0x1234_5678_9abc_def0; 6],
            floats: [0x7ff4_0000_0000_1234; 8],
            stack: 0,
            stack_after: 0,
            saved: SAVED,
            saved_after: [0; 6],
            // SAFETY: only used until `enter` returns.
            world: unsafe { std::mem::transmute::<*mut World, *mut World<'static>>(world) },
            signal: AtomicI32::new(0),
            at: AtomicU64::new(0),
            inside: AtomicBool::new(false),
        };
        run.ints[..ints.len()].copy_from_slice(ints);
        run.floats[..floats.len()].copy_from_slice(floats);
        let me = unsafe { pthread_self() };
        let watched = |runs: bool| {
            let mut all = RUNNING.lock().unwrap();
            match all.iter_mut().find(|r| r.0 == me) {
                Some(r) => (r.1, r.2) = (runs, 0),
                None => all.push((me, runs, 0)),
            }
        };
        let entry = self.address(Sym::Fun(n));
        RUN.set(&mut run);
        watched(true);
        // SAFETY: the point of the tests. Faults come back with a value.
        let end = unsafe { kilat_test_enter(entry, (&raw mut run).cast()) };
        watched(false);
        RUN.set(std::ptr::null_mut());
        if let Some(b) = world.broken.take() {
            return Err(b);
        }
        match run.signal.into_inner() {
            0 => {}
            SIGUSR1 => return Err("endless".to_string()),
            signal => return Err(format!("signal {signal} at {:#x}", run.at.into_inner())),
        }
        if end != 0 {
            return Ok(None);
        }
        if run.stack != run.stack_after {
            return Err(format!("the stack moved by {}", run.stack_after as i64 - run.stack as i64));
        }
        if run.saved_after != SAVED {
            return Err(format!("callee-saved registers changed: {:x?}", run.saved_after));
        }
        Ok(Some(run.ints.into_iter().chain(run.floats).collect()))
    }
}

impl std::ops::Drop for Machine {
    fn drop(&mut self) {
        // SAFETY: nobody runs the code any more. The signal stack is replaced by none.
        unsafe {
            munmap(self.code.cast(), CODE_SIZE);
            sigaltstack(&SigStack { at: std::ptr::null_mut(), flags: 2, size: 0 }, std::ptr::null_mut());
        }
        FREE.lock().unwrap().1.push(self.region);
    }
}
