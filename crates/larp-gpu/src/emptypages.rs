//! Empty pages of the title's heaps leave RAM while the PC is short of it.
//!
//! The title's heaps are sized for the console. Large parts of them are in
//! RAM and hold only zeros: about 2.4 GB in one session (a heap of 563 MB
//! without a single other byte, and three quarters of the write-combined
//! heap, whose buffers' bytes are on the card). Windows would page them out
//! in time, together with pages the title does use.
//!
//! With less than [`WANT`] of RAM free, a thread of its own at idle priority
//! walks the heaps and takes the blocks that hold only zeros out of the
//! working set (`VirtualUnlock` on memory that is not locked, as
//! `crate::drivercache` does with its views). Nothing is discarded: a page
//! keeps its bytes, also when the title writes it between the look and the
//! call, and comes back at the next access. Zeros take next to no room where
//! Windows compresses memory. The commit stays as it is.
//!
//! A page that comes back can count as written for the write watch, as after
//! any paging, and is copied once more. Taken buffers (`crate::wcheap`) are
//! never compared. A block that came back [`BACK_MOST`] times is in use and
//! is left alone. The walk reads only pages that are in RAM, through the
//! kernel, since the write-combined heap's pages come and go.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::thread::Thread;
use std::time::{Duration, Instant};

const KERNEL_PAGE: usize = 4096;
const BLOCK: usize = 64 << 10;
const BLOCK_PAGES: usize = BLOCK / KERNEL_PAGE;
/// Asked about and given back at a time.
const STEP: usize = 1 << 20;
/// Free RAM under which the walks start, and at which they end.
const WANT: u64 = 6 << 30;
const ENOUGH: u64 = 8 << 30;
/// Minimum time after a walk. Doubles up to [`REST_MOST`] while walks find little.
const REST: Duration = Duration::from_secs(60);
const REST_MOST: Duration = Duration::from_secs(600);
const LITTLE: u64 = 32 << 20;
const BACK_MOST: u8 = 2;

// Odd while RAM is short. Counting transitions lets a new shortage cut
// short the extra backoff even if recovery happened during a walk.
static PRESSURE: AtomicUsize = AtomicUsize::new(0);

fn wanted(previous: bool, headroom: Option<(u64, u64)>) -> bool {
    headroom.map_or(previous, |(_, physical)| physical < if previous { ENOUGH } else { WANT })
}

fn update_pressure(pressure: &AtomicUsize, headroom: Option<(u64, u64)>) -> bool {
    let before = pressure.load(Relaxed) & 1 != 0;
    let now = wanted(before, headroom);
    if before != now {
        pressure.fetch_add(1, Relaxed);
    }
    now && !before
}

/// Once a second, with the second's shared sample. Only wakes the thread.
pub(crate) fn second(headroom: Option<(u64, u64)>) {
    static THREAD: OnceLock<Option<Thread>> = OnceLock::new();
    if !update_pressure(&PRESSURE, headroom) {
        return;
    }
    let thread = THREAD.get_or_init(|| {
        let on = crate::perf_flags::env_default_on("LARP_TRIM_EMPTY_PAGES", "empty title pages leave RAM when it is short");
        if !on {
            return None;
        }
        if crate::host::on_wine() {
            return None;
        }
        let made = std::thread::Builder::new().name("larp-empty-pages".into()).spawn(run);
        made.ok().map(|handle| handle.thread().clone())
    });
    if let Some(thread) = thread {
        thread.unpark();
    }
}

fn wait_for_pressure(pressure: &AtomicUsize) -> usize {
    loop {
        let current = pressure.load(Relaxed);
        if current & 1 != 0 {
            return current;
        }
        std::thread::park();
    }
}

fn rest_after_walk(pressure: &AtomicUsize, started: usize, minimum: Duration, rest: Duration) {
    let finished = Instant::now();
    loop {
        // A pending startup token or a spurious wake must not skip the minimum.
        let same_shortage = pressure.load(Relaxed) == started;
        let deadline = finished + if same_shortage { rest } else { minimum };
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return;
        };
        std::thread::park_timeout(remaining);
    }
}

fn run() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_IDLE};
    // SAFETY: a plain call on our own thread.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_IDLE) };
    let mut walk = Walk::default();
    let mut rest = REST;
    loop {
        let started = wait_for_pressure(&PRESSURE);
        // The title is still filling its heaps.
        if crate::pipeline::bulk_building() {
            std::thread::sleep(Duration::from_secs(1));
            continue;
        }
        let mut bytes = 0;
        for (base, len) in crate::regions::committed_heaps() {
            bytes += walk.heap(base, len, || {
                std::thread::sleep(Duration::from_millis(1));
                PRESSURE.load(Relaxed) & 1 != 0 && !crate::pipeline::bulk_building()
            });
        }
        crate::ram::gave(crate::ram::Source::EmptyPages, bytes);
        rest = if bytes < LITTLE { (rest * 2).min(REST_MOST) } else { REST };
        rest_after_walk(&PRESSURE, started, REST, rest);
    }
}

struct Walk {
    /// Blocks taken out, by address: how often each was found in RAM again.
    out: HashMap<usize, u8>,
    asked: Vec<[usize; 2]>,
    bytes: Vec<u128>,
}

impl Default for Walk {
    fn default() -> Self {
        Self { out: HashMap::new(), asked: Vec::with_capacity(STEP / KERNEL_PAGE), bytes: vec![0; BLOCK / size_of::<u128>()] }
    }
}

impl Walk {
    /// Takes the empty blocks of `[base, base + len)` out of RAM, and returns
    /// their bytes that were there. `go_on` is asked before each step.
    fn heap(&mut self, base: usize, len: usize, go_on: impl Fn() -> bool) -> u64 {
        let end = (base + len) & !(BLOCK - 1);
        let mut at = base.next_multiple_of(BLOCK);
        let mut given = 0;
        while at < end && go_on() {
            let to = (at + STEP).min(end);
            given += self.step(at, to);
            at = to;
        }
        given
    }

    fn step(&mut self, from: usize, to: usize) -> u64 {
        if !in_ram(from, to, &mut self.asked) {
            return 0;
        }
        let (mut given, mut start) = (0, None);
        for at in (from..to).step_by(BLOCK) {
            let first = (at - from) / KERNEL_PAGE;
            let present = self.empty(at, first);
            if present == 0 {
                if let Some(start) = start.take() {
                    take_out(start, at);
                }
                continue;
            }
            given += (present * KERNEL_PAGE) as u64;
            start.get_or_insert(at);
        }
        if let Some(start) = start {
            take_out(start, to);
        }
        given
    }

    /// The pages in RAM of the block at `at`, whose answers start at `first`,
    /// if they hold only zeros and the block may go. Else 0.
    fn empty(&mut self, at: usize, first: usize) -> usize {
        const VALID: usize = 1;
        const LOCKED_OR_LARGE: usize = 3 << 22;
        let pages: [usize; BLOCK_PAGES] = std::array::from_fn(|i| self.asked[first + i][1]);
        let present = pages.iter().filter(|&&p| p & VALID != 0).count();
        if present == 0 || pages.iter().any(|&p| p & VALID != 0 && p & LOCKED_OR_LARGE != 0) {
            return 0;
        }
        if self.out.get(&at).is_some_and(|&back| back >= BACK_MOST) {
            return 0;
        }
        let mut i = 0;
        while i < BLOCK_PAGES {
            let run = pages[i..].iter().take_while(|&&p| p & VALID != 0).count();
            // One page first: most blocks in use are told by it.
            let n = if i == 0 { run.min(1) } else { run };
            if n != 0 && !zeros(at + i * KERNEL_PAGE, n * KERNEL_PAGE, &mut self.bytes) {
                return 0;
            }
            i += n.max(1);
        }
        self.out.entry(at).and_modify(|back| *back += 1).or_insert(0);
        present
    }
}

/// Asks which pages of `[from, to)` are in RAM. Does not bring any in.
fn in_ram(from: usize, to: usize, asked: &mut Vec<[usize; 2]>) -> bool {
    use windows_sys::Win32::System::ProcessStatus::K32QueryWorkingSetEx;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    asked.clear();
    asked.extend((from..to).step_by(KERNEL_PAGE).map(|at| [at, 0]));
    // SAFETY: our own process; two words an entry, as the call fills them in.
    unsafe { K32QueryWorkingSetEx(GetCurrentProcess(), asked.as_mut_ptr().cast(), size_of_val(&asked[..]) as u32) != 0 }
}

/// Whether `[at, at + len)` could be read and holds only zeros.
fn zeros(at: usize, len: usize, bytes: &mut [u128]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let bytes = &mut bytes[..len / size_of::<u128>()];
    let mut got = 0;
    // SAFETY: the kernel checks the source, and `bytes` holds `len` bytes.
    let read = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, bytes.as_mut_ptr().cast(), len, &mut got) };
    read != 0 && got == len && bytes.iter().all(|&b| b == 0)
}

fn take_out(from: usize, to: usize) {
    use windows_sys::Win32::System::Memory::VirtualUnlock;
    // SAFETY: changes no bytes and no protection. On memory that is not
    // locked the call fails with ERROR_NOT_LOCKED and has taken the pages out
    // of the working set; on memory that is gone it fails.
    unsafe { VirtualUnlock(from as *const _, to - from) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    };

    /// Not in `windows-sys`. The title's heaps are reserved with it.
    const MEM_WRITE_WATCH: u32 = 0x20_0000;

    struct Heap(usize, usize);

    impl Heap {
        fn new(blocks: usize) -> Self {
            let len = blocks * BLOCK;
            // SAFETY: a fresh allocation of the system's choice.
            let at = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE) };
            assert!(!at.is_null());
            // SAFETY: committed above; writing brings each page into RAM.
            unsafe { std::ptr::write_bytes(at.cast::<u8>(), 0, len) };
            Self(at as usize, len)
        }

        fn write(&self, at: usize, byte: u8) {
            // SAFETY: inside the allocation, committed.
            unsafe { ((self.0 + at) as *mut u8).write_volatile(byte) };
        }

        fn read(&self, at: usize) -> u8 {
            // SAFETY: inside the allocation, committed.
            unsafe { ((self.0 + at) as *const u8).read_volatile() }
        }

        fn present(&self, block: usize) -> usize {
            let mut asked = Vec::new();
            let at = self.0 + block * BLOCK;
            assert!(in_ram(at, at + BLOCK, &mut asked));
            asked.iter().filter(|a| a[1] & 1 != 0).count()
        }
    }

    impl Drop for Heap {
        fn drop(&mut self) {
            // SAFETY: the allocation of `new`.
            unsafe { VirtualFree(self.0 as *mut _, 0, MEM_RELEASE) };
        }
    }

    #[test]
    fn only_empty_blocks_leave_ram_and_every_byte_stays() {
        let heap = Heap::new(40);
        // First page, a later page and the last byte of three blocks.
        for at in [3 * BLOCK, 17 * BLOCK + 5 * KERNEL_PAGE, 40 * BLOCK - 1] {
            heap.write(at, 0x5a);
        }
        // SAFETY: a block of the heap given back, as the title's allocator does.
        unsafe { VirtualFree((heap.0 + 8 * BLOCK) as *mut _, BLOCK, MEM_DECOMMIT) };
        let given = Walk::default().heap(heap.0, heap.1, || true);
        assert_eq!(given, 36 * BLOCK as u64);
        for block in 0..40 {
            let kept = [3, 17, 39].contains(&block);
            assert_eq!(heap.present(block), if kept { BLOCK_PAGES } else { 0 }, "block {block}");
        }
        for at in [3 * BLOCK, 17 * BLOCK + 5 * KERNEL_PAGE, 40 * BLOCK - 1] {
            assert_eq!(heap.read(at), 0x5a);
        }
        assert_eq!((heap.read(0), heap.read(20 * BLOCK + 9)), (0, 0));
        heap.write(5 * BLOCK, 7);
        assert_eq!(heap.read(5 * BLOCK), 7);
    }

    #[test]
    fn a_block_that_keeps_coming_back_is_left_alone() {
        let heap = Heap::new(2);
        let mut walk = Walk::default();
        for _ in 0..=BACK_MOST {
            heap.write(BLOCK, 0);
            assert!(walk.heap(heap.0, heap.1, || true) > 0);
        }
        heap.write(BLOCK, 0);
        assert_eq!(walk.heap(heap.0, heap.1, || true), 0);
        assert_eq!(heap.present(1), 1);
        // Pages that are out are not brought in by a look.
        assert_eq!(heap.present(0), 0);
        heap.write(0, 0);
        assert_eq!(walk.heap(heap.0, heap.1, || false), 0, "told to stop");
    }

    const SHORT_REST: Duration = Duration::from_millis(40);

    #[test]
    fn startup_notification_cannot_start_a_second_walk_early() {
        let pressure = AtomicUsize::new(0);
        assert!(update_pressure(&pressure, Some((0, WANT - 1))));
        std::thread::spawn(move || {
            std::thread::current().unpark();
            let first = wait_for_pressure(&pressure);
            let finished = Instant::now();
            rest_after_walk(&pressure, first, SHORT_REST, SHORT_REST);
            assert_eq!(wait_for_pressure(&pressure), first);
            assert!(finished.elapsed() >= SHORT_REST);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn notifications_during_walk_and_rest_do_not_skip_backoff() {
        let pressure = AtomicUsize::new(1);
        let (ready, walking) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let first = wait_for_pressure(&pressure);
            ready.send(()).unwrap();
            std::thread::current().unpark();
            let finished = Instant::now();
            rest_after_walk(&pressure, first, SHORT_REST, SHORT_REST * 2);
            assert!(finished.elapsed() >= SHORT_REST * 2);
        });
        walking.recv().unwrap();
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(5));
            worker.thread().unpark();
        }
        worker.join().unwrap();
    }

    #[test]
    fn recovery_stops_walks_until_pressure_returns() {
        let pressure = AtomicUsize::new(1);
        let (next, walks) = std::sync::mpsc::channel();
        let first = wait_for_pressure(&pressure);
        assert!(!update_pressure(&pressure, Some((0, ENOUGH))));
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                rest_after_walk(&pressure, first, SHORT_REST, SHORT_REST);
                next.send(wait_for_pressure(&pressure)).unwrap();
            });
            assert!(walks.recv_timeout(SHORT_REST * 2).is_err());
            assert!(update_pressure(&pressure, Some((0, WANT - 1))));
            worker.thread().unpark();
            assert_eq!(walks.recv_timeout(Duration::from_secs(2)).unwrap(), 3);
        });
    }

    #[test]
    fn renewed_pressure_shortens_only_the_extra_backoff() {
        let pressure = AtomicUsize::new(1);
        let first = wait_for_pressure(&pressure);
        assert!(!update_pressure(&pressure, Some((0, ENOUGH))));
        assert!(update_pressure(&pressure, Some((0, WANT - 1))));
        let finished = Instant::now();
        rest_after_walk(&pressure, first, SHORT_REST, Duration::from_secs(2));
        assert!(finished.elapsed() >= SHORT_REST);
        assert!(finished.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn walks_start_under_six_gigabytes_and_end_at_eight() {
        let ram = |n: u64| Some((0, n));
        assert!(!wanted(false, ram(WANT)));
        assert!(wanted(false, ram(WANT - 1)));
        assert!(wanted(true, ram(ENOUGH - 1)));
        assert!(!wanted(true, ram(ENOUGH)));
        assert!(wanted(true, None) && !wanted(false, None));
    }
}
