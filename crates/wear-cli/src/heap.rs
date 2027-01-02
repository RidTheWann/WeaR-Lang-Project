//! The memory of the compiler.
//!
//! A compiler asks for millions of small pieces, and nearly all of them are given back by the thread that asked for
//! them. So each thread has its own lists of free pieces, one list for every size, and cuts new pieces from large
//! blocks; both takes a few instructions. A piece has no header, as whoever gives it back says how large it is.
//! Anything larger than [`SMALL`] is left to the allocator of the system.
//!
//! Blocks are never given back to the system. What a thread leaves behind is for the next thread that starts.

use std::alloc::{handle_alloc_error, GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering};

/// The sizes of the pieces are multiples of this, and so are their addresses.
const STEP: usize = 16;
const SMALL: usize = 1 << 10;

/// Each block is twice as large as the one before it, within these limits.
const FIRST_BLOCK: usize = 1 << 20;
const LAST_BLOCK: usize = 1 << 25;

/// What the systems do in different ways: telling when a thread ends, and large pages.
#[cfg(target_os = "linux")]
mod system {
    use std::ffi::{c_int, c_uint, c_void};
    use std::sync::OnceLock;

    /// The size of a large page. With these the system has to step in once for what takes 512 small pages.
    pub const PAGE: usize = 1 << 21;
    const MADV_HUGEPAGE: c_int = 14;

    extern "C" {
        fn madvise(at: *mut c_void, len: usize, advice: c_int) -> c_int;
        fn pthread_key_create(key: *mut c_uint, end: extern "C" fn(*mut c_void)) -> c_int;
        fn pthread_setspecific(key: c_uint, value: *const c_void) -> c_int;
    }

    /// Only advice: small pages do as well.
    ///
    /// # Safety
    /// The memory belongs to the caller.
    pub unsafe fn large_pages(at: *mut u8, size: usize) {
        madvise(at.cast(), size, MADV_HUGEPAGE);
    }

    /// Calls [`super::left_behind`] with `heap` when this thread ends.
    pub fn at_end(heap: *mut c_void) {
        extern "C" fn end(heap: *mut c_void) {
            super::left_behind(heap)
        }
        static KEY: OnceLock<c_uint> = OnceLock::new();
        // SAFETY: `key` is there to be written to. Without a key, heaps are lost with their threads, nothing worse.
        unsafe {
            let key = *KEY.get_or_init(|| {
                let mut key = 0;
                pthread_key_create(&mut key, end);
                key
            });
            pthread_setspecific(key, heap);
        }
    }
}

#[cfg(windows)]
mod system {
    use std::ffi::c_void;
    use std::sync::OnceLock;

    /// Large pages need a privilege that nobody has.
    pub const PAGE: usize = 1 << 16;

    extern "system" {
        fn FlsAlloc(end: unsafe extern "system" fn(*mut c_void)) -> u32;
        fn FlsSetValue(index: u32, value: *const c_void) -> i32;
    }

    /// # Safety
    /// None is needed; it is the same as on other systems.
    pub unsafe fn large_pages(_: *mut u8, _: usize) {}

    /// Calls [`super::left_behind`] with `heap` when this thread ends.
    pub fn at_end(heap: *mut c_void) {
        unsafe extern "system" fn end(heap: *mut c_void) {
            super::left_behind(heap)
        }
        static KEY: OnceLock<u32> = OnceLock::new();
        // SAFETY: plain calls of the system. Without a key, heaps are lost with their threads, nothing worse.
        unsafe { FlsSetValue(*KEY.get_or_init(|| FlsAlloc(end)), heap) };
    }
}
use system::PAGE;

pub struct Pieces;

/// A free piece knows the next one of the same size.
struct Free {
    next: *mut Free,
}

/// The memory of one thread. All zeros are an empty one.
struct Heap {
    /// By size in steps.
    free: [*mut Free; SMALL / STEP + 1],
    /// What is left of the newest block.
    at: *mut u8,
    left: usize,
    /// The size of the newest block.
    block: usize,
    /// The next one that has no thread, if this one has none.
    next: *mut Heap,
}

thread_local! {
    static HEAP: Cell<*mut Heap> = const { Cell::new(null_mut()) };
}

/// Heaps of threads that have ended.
static IDLE: AtomicPtr<Heap> = AtomicPtr::new(null_mut());

fn is_small(l: &Layout) -> bool {
    l.size() <= SMALL && l.align() <= STEP
}

// SAFETY: a piece is in a list or in the rest of a block only while nobody has it. Every heap belongs to a single thread
// at a time, see `own` and `left_behind`. The sizes and addresses are multiples of `STEP`, which is as much as a small
// piece may ask for.
unsafe impl GlobalAlloc for Pieces {
    #[inline]
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if is_small(&l) { (*heap()).take(l.size().div_ceil(STEP)) } else { System.alloc(l) }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if !is_small(&l) {
            return System.alloc_zeroed(l);
        }
        let p = self.alloc(l);
        if !p.is_null() {
            p.write_bytes(0, l.size());
        }
        p
    }

    #[inline]
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if is_small(&l) { (*heap()).give(p, l.size().div_ceil(STEP)) } else { System.dealloc(p, l) }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        let to = Layout::from_size_align_unchecked(size, l.align());
        match (is_small(&l), is_small(&to)) {
            (false, false) => return System.realloc(p, l, size),
            (true, true) if l.size().div_ceil(STEP) == size.div_ceil(STEP) => return p,
            _ => {}
        }
        let new = self.alloc(to);
        if !new.is_null() {
            new.copy_from_nonoverlapping(p, l.size().min(size));
            self.dealloc(p, l);
        }
        new
    }
}

/// The heap of this thread.
#[inline]
fn heap() -> *mut Heap {
    let h = HEAP.get();
    if h.is_null() { own() } else { h }
}

/// A thread asks for its first piece: it gets what another one has left behind, or a new heap.
#[cold]
fn own() -> *mut Heap {
    // SAFETY: the exchange makes the whole list our own, so nobody else sees these heaps until they are put back.
    unsafe {
        let mut h = IDLE.swap(null_mut(), Ordering::Acquire);
        if h.is_null() {
            let l = Layout::new::<Heap>();
            h = System.alloc_zeroed(l).cast();
            if h.is_null() {
                handle_alloc_error(l);
            }
        }
        let mut rest = std::mem::replace(&mut (*h).next, null_mut());
        while !rest.is_null() {
            let next = (*rest).next;
            set_aside(rest);
            rest = next;
        }
        HEAP.set(h);
        system::at_end(h.cast());
        h
    }
}

/// The system calls this at the end of a thread. If the thread still asks for something after that, it gets a heap once
/// more, and this is called again.
fn left_behind(h: *mut c_void) {
    HEAP.set(null_mut());
    // SAFETY: it was the heap of this thread, which has just forgotten it.
    unsafe { set_aside(h.cast()) };
}

/// # Safety
/// The heap has no thread.
unsafe fn set_aside(h: *mut Heap) {
    let mut first = IDLE.load(Ordering::Relaxed);
    loop {
        (*h).next = first;
        match IDLE.compare_exchange_weak(first, h, Ordering::Release, Ordering::Relaxed) {
            Ok(_) => return,
            Err(now) => first = now,
        }
    }
}

impl Heap {
    /// A piece of `n` steps, or null if there is no memory.
    #[inline]
    unsafe fn take(&mut self, n: usize) -> *mut u8 {
        let p = self.free[n];
        if !p.is_null() {
            self.free[n] = (*p).next;
            return p.cast();
        }
        let size = n * STEP;
        if size > self.left && !self.refill() {
            return null_mut();
        }
        let p = self.at;
        self.at = p.add(size);
        self.left -= size;
        p
    }

    #[inline]
    unsafe fn give(&mut self, p: *mut u8, n: usize) {
        let p = p.cast::<Free>();
        (*p).next = self.free[n];
        self.free[n] = p;
    }

    /// Makes room for a piece of any size. False: there is no more memory.
    #[cold]
    unsafe fn refill(&mut self) -> bool {
        if self.left > 0 {
            self.give(self.at, self.left / STEP);
            self.left = 0;
        }
        let size = (self.block * 2).clamp(FIRST_BLOCK, LAST_BLOCK);
        let p = System.alloc(Layout::from_size_align_unchecked(size, if size < PAGE { STEP } else { PAGE }));
        if p.is_null() {
            return false;
        }
        if size >= PAGE {
            system::large_pages(p, size);
        }
        (self.at, self.left, self.block) = (p, size, size);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(size: usize, align: usize) -> Layout {
        Layout::from_size_align(size, align).unwrap()
    }

    /// Many pieces of all sizes at once, each filled with a number of its own.
    fn exercise(seed: usize) {
        let (mut all, mut x) = (vec![], seed);
        for i in 0..20_000usize {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let (size, align) = (1 + (x >> 33) % if i % 9 == 0 { 5000 } else { 300 }, 1 << ((x >> 50) % 7));
            let l = layout(size, align);
            unsafe {
                let p = if i % 5 == 0 { Pieces.alloc_zeroed(l) } else { Pieces.alloc(l) };
                assert!(!p.is_null() && p as usize % align == 0);
                assert!(i % 5 != 0 || (0..size).all(|k| *p.add(k) == 0));
                p.write_bytes(i as u8, size);
                all.push((p, l, i as u8));
                if i % 3 == 0 {
                    let (p, l, tag) = all.swap_remove((x >> 20) % all.len());
                    assert!((0..l.size()).all(|k| *p.add(k) == tag));
                    if i % 2 == 0 {
                        let size = 1 + (x >> 40) % 3000;
                        let q = Pieces.realloc(p, l, size);
                        assert!(q as usize % l.align() == 0 && (0..size.min(l.size())).all(|k| *q.add(k) == tag));
                        q.write_bytes(tag, size);
                        all.push((q, layout(size, l.align()), tag));
                    } else {
                        Pieces.dealloc(p, l);
                    }
                }
            }
        }
        for (p, l, tag) in all {
            unsafe {
                assert!((0..l.size()).all(|k| *p.add(k) == tag));
                Pieces.dealloc(p, l);
            }
        }
    }

    #[test]
    fn pieces_do_not_overlap() {
        exercise(1);
    }

    #[test]
    fn threads_leave_their_memory_to_others() {
        for round in 0..20 {
            std::thread::scope(|s| (0..4).for_each(|i| _ = s.spawn(move || exercise(round * 4 + i))));
        }
        let (mut idle, mut at) = (0, IDLE.load(Ordering::Acquire));
        while !at.is_null() {
            idle += 1;
            at = unsafe { (*at).next };
        }
        // Without this, 80 threads would have left 80 heaps behind.
        assert!((1..40).contains(&idle), "{idle}");
    }

    #[test]
    fn a_piece_may_end_in_another_thread() {
        let list: Vec<String> = (0..1000).map(|i| format!("text {i}")).collect();
        let n = std::thread::spawn(move || list.into_iter().map(|t| t.len()).sum::<usize>()).join().unwrap();
        assert_eq!(n, 7890);
    }
}
