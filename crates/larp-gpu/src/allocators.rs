//! The host's command allocators, shared by the lists a thread records one
//! after another in a frame.
//!
//! D3D12's rules: an allocator backs any number of lists, but only one of
//! them may be recording at a time; it may be reset only once the card
//! runs no list recorded from it; a list may be reset onto any allocator of
//! its type once it is closed, its earlier submission still running or
//! not. Its memory grows with what is recorded and is reused, not given
//! back, at its reset.
//!
//! Under Wine, vkd3d-proton retains command buffers across resets. RADV
//! can keep each buffer's peak allocation in VRAM. Over a long session,
//! heavy lists eventually grow every allocator in the pool. Release an
//! idle allocator after [`RETIRE_AFTER_WINE`] resets to return that memory,
//! at most once per frame. Native Windows keeps allocators indefinitely.
//! `LARP_ALLOCATOR_RESETS` overrides either default, with zero disabling
//! retirement.
//!
//! So an allocator is taken by a thread for the frame (`crate::queue`'s
//! presents) it is taken in, and every list that thread opens in that frame
//! records from it while no other list is recording from it (a second list
//! the thread has open at the same time takes a second allocator). Each
//! list opened on it holds a [`Lease`] until its recording is done with:
//! the list is opened again (its submission has finished by then), given
//! back once its flight has landed, or dropped. When the frame has moved on
//! and every lease is back, the allocator is reset and kept for the next
//! thread that needs one. The lists the card may still run hold their
//! leases, and only those: that is what keeps an allocator from being reset
//! under them, whichever thread recorded, submitted or landed them.
//!
//! A carrier is a host list that takes several title recordings
//! (`crate::host::carriers_on`), one thread after another. D3D12 asks for one
//! writer at a time, not for one thread. Its allocator comes from the frame's
//! allocators for carriers, which belong to no thread: one that is parked or
//! ends keeps none of them from being reset. `crate::host::HostList` keeps the
//! list, sends it in the host's flights and holds its lease ([`open_carried`])
//! until its flight has landed.

use std::cell::RefCell;
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

/// The kinds of allocator: direct lists, copy queue lists, and compute queue lists.
pub(crate) const DIRECT: usize = 0;
pub(crate) const COPY: usize = 1;
pub(crate) const COMPUTE: usize = 2;
const KINDS: [D3D12_COMMAND_LIST_TYPE; 3] = [
    D3D12_COMMAND_LIST_TYPE_DIRECT,
    D3D12_COMMAND_LIST_TYPE_COPY,
    D3D12_COMMAND_LIST_TYPE_COMPUTE,
];

/// One allocator and what it is used for.
struct Pooled {
    allocator: ID3D12CommandAllocator,
    kind: usize,
    /// Where it goes back to.
    home: &'static Home,
    /// An exclusive native recording. Check busy allocators without
    /// acquiring their lease-state locks.
    recording: AtomicBool,
    /// Its resets since it was made ([`retire_after`]).
    resets: AtomicU32,
    state: Mutex<State>,
}

// SAFETY: D3D12 allocators may be used from any thread; every use of this
// one (a list opened on it, its reset) is claimed under `state` first, so
// two threads never use it at once.
unsafe impl Send for Pooled {}
// SAFETY: as above.
unsafe impl Sync for Pooled {}

#[derive(Default)]
struct State {
    /// Leases out: lists recorded from it since its reset whose recording
    /// is not done with.
    leases: u32,
    /// In a thread's or the carriers' allocators for the frame ([`Taken`]):
    /// lists may still be opened on it.
    taken: bool,
    /// The last frame a list was opened on it, for the counts.
    frame: u64,
}

impl Drop for Pooled {
    fn drop(&mut self) {
        COUNTS[ALIVE].fetch_sub(1, Relaxed);
    }
}

/// What a list holds of the allocator it was opened on, until its recording
/// is done with: dropped, it gives the allocator back.
pub(crate) struct Lease {
    pooled: Arc<Pooled>,
    /// The list is recording (opened and not closed yet).
    recording: AtomicBool,
}

impl Lease {
    /// The list was closed: the allocator may take another list.
    pub(crate) fn closed(&self) {
        if self.recording.swap(false, Relaxed) {
            self.pooled.recording.store(false, Release);
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = lock(&self.pooled);
        if *self.recording.get_mut() {
            self.pooled.recording.store(false, Release);
        }
        state.leases -= 1;
        if state.leases == 0 && !state.taken {
            drop(state);
            free(self.pooled.clone());
        }
    }
}

fn lock(pooled: &Pooled) -> std::sync::MutexGuard<'_, State> {
    pooled.state.lock().unwrap_or_else(|e| e.into_inner())
}

/// The allocators of one device.
struct Home {
    /// Reset, with no list recorded from them, by kind.
    free: Mutex<[Vec<Arc<Pooled>>; 3]>,
    /// The carriers' for the frame. Never held over an allocator's making or
    /// reset. A [`State`] may be locked under it, never the other way round.
    carriers: Mutex<Taken>,
}

impl Home {
    const fn new() -> Self {
        Home { free: Mutex::new([const { Vec::new() }; 3]), carriers: Mutex::new(Taken::at(0)) }
    }

    fn free(&self) -> MutexGuard<'_, [Vec<Arc<Pooled>>; 3]> {
        self.free.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The host device's.
static HOME: Home = Home::new();

/// About fifteen seconds for an allocator reset every frame at 40 FPS.
const RETIRE_AFTER_WINE: u32 = 600;

fn retirement_limit(asked: Option<&str>, wine: bool) -> u32 {
    asked.and_then(|s| s.trim().parse().ok()).unwrap_or(if wine { RETIRE_AFTER_WINE } else { 0 })
}

/// A zero limit disables retirement.
fn retire_after() -> u32 {
    static AFTER: OnceLock<u32> = OnceLock::new();
    *AFTER.get_or_init(|| {
        let asked = std::env::var("LARP_ALLOCATOR_RESETS").ok();
        let after = retirement_limit(asked.as_deref(), crate::host::on_wine());
        if after != 0 {
            tracing::info!(
                "command allocators: each is released after {after} resets, one a frame at most, so the host driver \
                 gives back the command buffers it keeps for it (LARP_ALLOCATOR_RESETS; 0 keeps them for good)"
            );
        }
        after
    })
}

/// The frame an allocator was last retired in: one a frame at most, so the
/// release of its command buffers is no hitch.
static RETIRED_AT: AtomicU64 = AtomicU64::new(u64::MAX);

fn claim_retirement(last: &AtomicU64, frame: u64) -> bool {
    // A delayed thread with an older frame must not reopen the current one.
    last.fetch_update(Relaxed, Relaxed, |prev| (prev == u64::MAX || prev < frame).then_some(frame)).is_ok()
}

/// Whether `pooled`, with no lease and no thread, is to be released now
/// rather than reset and kept.
fn retires(pooled: &Pooled) -> bool {
    let after = retire_after();
    if after == 0 {
        return false;
    }
    // Only free() can reach this allocator here. A due allocator that
    // misses this frame's slot stays due without growing the counter.
    let resets = pooled.resets.load(Relaxed);
    if resets < after {
        pooled.resets.store(resets + 1, Relaxed);
        return false;
    }
    claim_retirement(&RETIRED_AT, crate::queue::presented())
}

/// Resets an allocator no lease and no thread holds and keeps it for reuse,
/// or lets it go where it is due ([`retires`]).
/// (Nothing else can reach it: no thread takes it, no list is on it.)
fn free(pooled: Arc<Pooled>) {
    if retires(&pooled) {
        // Every list recorded from it has landed (no lease is out), which is
        // all D3D12 asks before an allocator's release. The last reference
        // goes with `pooled` here or with the lease that called.
        COUNTS[RETIRED].fetch_add(1, Relaxed);
        return;
    }
    // SAFETY: every list recorded from it since its reset gave its lease
    // back: none is recording, and none the card may still run.
    if let Err(e) = unsafe { pooled.allocator.Reset() } {
        crate::host::fail(format_args!("a command allocator did not reset ({e})"));
    }
    COUNTS[RESET].fetch_add(1, Relaxed);
    let kind = pooled.kind;
    let home = pooled.home;
    home.free()[kind].push(pooled);
}

/// The allocators of a thread, or of the carriers, for the frame, by kind.
struct Taken {
    frame: u64,
    by_kind: [Vec<Arc<Pooled>>; 3],
}

fn drain_preserving_capacity<T>(items: &mut Vec<T>, mut consume: impl FnMut(T)) {
    for item in items.drain(..) {
        consume(item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retirement_defaults_to_wine_and_respects_explicit_limits() {
        assert_eq!(retirement_limit(None, false), 0);
        assert_eq!(retirement_limit(None, true), 600);
        assert_eq!(retirement_limit(Some(" 0 "), true), 0);
        assert_eq!(retirement_limit(Some("12"), false), 12);
        assert_eq!(retirement_limit(Some("invalid"), true), 600);
    }

    #[test]
    fn retirement_allows_one_release_per_frame_even_with_late_callers() {
        let last = AtomicU64::new(u64::MAX);
        assert!(claim_retirement(&last, 0));
        assert!(!claim_retirement(&last, 0));
        assert!(claim_retirement(&last, 2));
        assert!(!claim_retirement(&last, 1));
        assert!(!claim_retirement(&last, 2));
        assert!(claim_retirement(&last, 3));
    }

    /// A bench whose allocators are a static of the test: the host device's
    /// pool is not touched, and nothing is leaked for a `'static` one.
    macro_rules! bench {
        () => {{
            static HOME: Home = Home::new();
            let Some(bench) = Bench::new(&HOME) else { return };
            bench
        }};
    }

    /// The card stands here until it is opened, at the latest with the test.
    struct Gate(ID3D12Fence);

    impl Gate {
        fn open(&self) {
            // SAFETY: a live fence the queue waits for.
            let _ = unsafe { self.0.Signal(1) };
        }
    }

    impl Drop for Gate {
        fn drop(&mut self) {
            self.open();
        }
    }

    /// A device without hardware, a queue and its fence.
    struct Bench {
        device: ID3D12Device,
        queue: ID3D12CommandQueue,
        fence: ID3D12Fence,
        home: &'static Home,
    }

    impl Bench {
        fn new(home: &'static Home) -> Option<Self> {
            use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
            use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
            // SAFETY: plain creation of a standalone software device.
            let made = unsafe {
                CreateDXGIFactory1::<IDXGIFactory4>().and_then(|f| f.EnumWarpAdapter::<IDXGIAdapter>()).and_then(|adapter| {
                    let mut device: Option<ID3D12Device> = None;
                    D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device)?;
                    let device = device.unwrap();
                    Ok(Bench {
                        queue: device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default())?,
                        fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                        device,
                        home,
                    })
                })
            };
            made.inspect_err(|e| eprintln!("no software device here, not tested: {e}")).ok()
        }

        fn list(&self) -> ID3D12GraphicsCommandList {
            closed_list(DIRECT, &self.device).unwrap()
        }

        fn claim(&self, frame: u64) -> Arc<Pooled> {
            // SAFETY: plain object creation.
            carriers_claim(self.home, frame, DIRECT, || unsafe { self.device.CreateCommandAllocator(KINDS[DIRECT]) }).unwrap()
        }

        fn gate(&self) -> Gate {
            // SAFETY: plain object creation, and a wait on this queue.
            let gate: ID3D12Fence = unsafe { self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
            unsafe { self.queue.Wait(&gate, 1) }.unwrap();
            Gate(gate)
        }

        fn execute(&self, lists: &[Option<ID3D12CommandList>], value: u64) -> windows::core::Result<u64> {
            // SAFETY: closed lists of this device, kept by the test.
            unsafe {
                self.queue.ExecuteCommandLists(lists);
                self.queue.Signal(&self.fence, value)?;
            }
            Ok(value)
        }

        fn wait(&self, value: u64) {
            // SAFETY: no event: the call blocks until the value is reached.
            unsafe { self.fence.SetEventOnCompletion(value, Default::default()) }.unwrap();
        }

        fn kept(&self) -> usize {
            self.home.free()[DIRECT].len()
        }

        /// The frame after `frame`, in which nothing is opened.
        fn end(&self, frame: u64) {
            let past = std::mem::replace(&mut *self.home.carriers.lock().unwrap(), Taken::at(frame + 1));
            drop(past);
        }

        /// Neither reset nor released, with the list's lease still out.
        fn assert_leased(&self, allocator: &std::sync::Weak<Pooled>) {
            let pooled = allocator.upgrade().expect("not released");
            assert_eq!(lock(&pooled).leases, 1);
            assert!(!self.home.free()[DIRECT].iter().any(|p| Arc::ptr_eq(p, &pooled)), "not reset");
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let past = std::mem::replace(&mut *self.home.carriers.lock().unwrap_or_else(|e| e.into_inner()), Taken::at(0));
            drop(past);
            let free = std::mem::take(&mut *self.home.free());
            drop(free);
        }
    }

    /// A host list as a carrier: opened once, two title recordings made in it
    /// by two threads with no reset or close between them, closed by a third.
    /// Its allocator is the carriers', kept from every reset until the lease
    /// goes, which is after the card has run the list.
    #[test]
    fn carried_list_takes_segments_from_threads_in_turn_with_one_reset_and_close() {
        use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
        let b = bench!();
        let b = &b;
        let gate = b.gate();
        let list = b.list();
        let pooled = b.claim(3);
        let allocator = Arc::downgrade(&pooled);
        let lease = std::thread::scope(|s| s.spawn(|| open_carried_on(pooled, &list).unwrap()).join().unwrap());
        // While it is open no other carrier of the frame records from its
        // allocator, whichever thread asks.
        let other = std::thread::scope(|s| s.spawn(|| b.claim(3)).join().unwrap());
        assert!(!std::ptr::eq(Arc::as_ptr(&other), allocator.as_ptr()));
        drop(Lease { pooled: other, recording: AtomicBool::new(true) });
        // Two segments: the second sets nothing the first set again, and
        // records on with the state the list has.
        for reference in [1, 2] {
            std::thread::scope(|s| {
                s.spawn(|| {
                    // SAFETY: an open list with one writer at a time.
                    unsafe {
                        if reference == 1 {
                            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                            list.OMSetBlendFactor(Some(&[0.5; 4]));
                        }
                        list.OMSetStencilRef(reference);
                    }
                });
            });
        }
        // SAFETY: the open list, no writer left.
        std::thread::scope(|s| s.spawn(|| unsafe { list.Close() }.unwrap()).join().unwrap());
        assert!(allocator.upgrade().unwrap().recording.load(Relaxed), "open: no other list records from it");
        lease.closed();
        // Closed: the frame's next carrier may follow on the same allocator.
        assert!(!allocator.upgrade().unwrap().recording.load(Relaxed));
        use windows::core::Interface;
        b.execute(&[Some(list.cast().unwrap())], 1).unwrap();
        // The frame is over: the other allocator is reset, this one is not.
        b.end(3);
        b.assert_leased(&allocator);
        assert_eq!(b.kept(), 1);
        gate.open();
        b.wait(1);
        // The holder says when its flight has landed, not the fence.
        b.assert_leased(&allocator);
        std::thread::scope(|s| s.spawn(move || drop(lease)).join().unwrap());
        assert_eq!(b.kept(), 2);
        // SAFETY: plain query.
        assert!(unsafe { b.device.GetDeviceRemovedReason() }.is_ok());
    }

    /// The leases of the lists there are already: opened on one thread's
    /// allocators, closed on a second, let go on a third after the first ended.
    #[test]
    fn thread_lease_still_outlives_its_thread_and_returns_once() {
        let b = bench!();
        let b = &b;
        let lease = std::thread::scope(|s| {
            s.spawn(|| {
                let mut mine = Taken::at(1);
                // SAFETY: plain object creation.
                let make = || unsafe { b.device.CreateCommandAllocator(KINDS[DIRECT]) };
                let p = take_from(b.home, DIRECT, true, make).unwrap();
                assert!(claim(&p, 1));
                mine.by_kind[DIRECT].push(p.clone());
                let list = b.list();
                // SAFETY: a closed list, onto an allocator claimed for it.
                let (lease, ()) = record_on(p, |a| unsafe { list.Reset(a, None) }).unwrap();
                assert!(mine.claimed(DIRECT, 1).is_none(), "one list records on it at a time");
                // SAFETY: the open list.
                unsafe { list.Close() }.unwrap();
                std::thread::scope(|s| s.spawn(|| lease.closed()).join().unwrap());
                let next = mine.claimed(DIRECT, 1).expect("closed elsewhere: free for the next");
                drop(Lease { pooled: next, recording: AtomicBool::new(true) });
                lease
            }).join().unwrap()
        });
        assert_eq!(b.kept(), 0, "its thread ended, its list may still run");
        std::thread::scope(|s| s.spawn(move || drop(lease)).join().unwrap());
        assert_eq!(b.kept(), 1);
    }

    #[test]
    fn next_carrier_reuses_a_landed_allocator_before_growing_the_pool() {
        use windows::core::Interface;
        let b = bench!();
        let list = b.list();
        let first = b.claim(1);
        let previous = Arc::downgrade(&first);
        let lease = open_carried_on(first, &list).unwrap();
        // SAFETY: the open list has a single writer.
        unsafe { list.Close() }.unwrap();
        lease.closed();
        b.execute(&[Some(list.cast().unwrap())], 1).unwrap();
        b.wait(1);
        drop(lease);
        assert_eq!(b.kept(), 0, "still owned by the first frame");

        let next = carriers_claim(b.home, 2, DIRECT, || panic!("unnecessary allocation")).unwrap();
        assert!(std::ptr::eq(previous.as_ptr(), Arc::as_ptr(&next)));
        let lease = open_carried_on(next, &list).unwrap();
        // SAFETY: the first submission landed before the list was reopened.
        unsafe { list.Close() }.unwrap();
        lease.closed();
    }

    #[test]
    fn draining_allocators_keeps_the_per_kind_vector_allocation() {
        let mut allocators = Vec::with_capacity(8);
        allocators.extend([1, 2, 3]);
        let allocation = allocators.as_ptr();
        let capacity = allocators.capacity();
        let mut released = Vec::new();

        drain_preserving_capacity(&mut allocators, |allocator| released.push(allocator));

        assert_eq!(released, [1, 2, 3]);
        assert!(allocators.is_empty());
        assert_eq!(allocators.as_ptr(), allocation);
        assert_eq!(allocators.capacity(), capacity);
    }
}

impl Taken {
    const fn at(frame: u64) -> Self {
        Taken { frame, by_kind: [const { Vec::new() }; 3] }
    }

    /// One of them no list is recording on, claimed.
    fn claimed(&self, kind: usize, frame: u64) -> Option<Arc<Pooled>> {
        self.by_kind[kind].iter().rev().find(|p| claim(p, frame)).cloned()
    }

    /// The frame moved on (or the thread ends): its allocators take no
    /// more lists, and those with no lease out are reset.
    fn let_go(&mut self) {
        for kind in &mut self.by_kind {
            drain_preserving_capacity(kind, |pooled| {
                let mut state = lock(&pooled);
                state.taken = false;
                if state.leases == 0 {
                    drop(state);
                    free(pooled);
                }
            });
        }
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        self.let_go();
    }
}

thread_local! {
    static TAKEN: RefCell<Taken> = const { RefCell::new(Taken::at(0)) };
}

/// Opens a list on an allocator of `kind` of this thread's (`with` resets a
/// list onto it, or makes one on it): the lease it holds, and what `with`
/// gave.
fn open_with<T>(
    kind: usize,
    with: impl FnOnce(&ID3D12CommandAllocator) -> windows::core::Result<T>,
) -> windows::core::Result<(Lease, T)> {
    let frame = crate::queue::presented();
    let pooled = TAKEN
        .try_with(|taken| -> windows::core::Result<Arc<Pooled>> {
            let mut taken = taken.borrow_mut();
            if taken.frame != frame {
                taken.let_go();
                taken.frame = frame;
            }
            match taken.claimed(kind, frame) {
                Some(p) => Ok(p),
                None => {
                    let p = take(kind, true)?;
                    claim(&p, frame);
                    taken.by_kind[kind].push(p.clone());
                    Ok(p)
                }
            }
        })
        .unwrap_or_else(|_| {
            // The thread is ending: one allocator for this list alone.
            let p = take(kind, false)?;
            claim(&p, frame);
            Ok(p)
        })?;
    record_on(pooled, with)
}

/// The lease of a list that `with` opens on the claimed `pooled`.
fn record_on<T>(
    pooled: Arc<Pooled>,
    with: impl FnOnce(&ID3D12CommandAllocator) -> windows::core::Result<T>,
) -> windows::core::Result<(Lease, T)> {
    let lease = Lease { pooled, recording: AtomicBool::new(true) };
    COUNTS[LISTS].fetch_add(1, Relaxed);
    let made = with(&lease.pooled.allocator)?;
    Ok((lease, made))
}

/// Claims `pooled` for a list to record on, if none is recording on it.
fn claim(pooled: &Pooled, frame: u64) -> bool {
    if pooled.recording.load(Relaxed) || pooled.recording.swap(true, Acquire) {
        return false;
    }
    let mut state = lock(pooled);
    state.leases += 1;
    if state.frame != frame {
        state.frame = frame;
        COUNTS[USED].fetch_add(1, Relaxed);
    }
    true
}

/// A reset allocator of `kind`, kept or made, taken by a thread (`taken`)
/// or by one list alone.
fn take(kind: usize, taken: bool) -> windows::core::Result<Arc<Pooled>> {
    take_from(&HOME, kind, taken, || make_allocator(kind))
}

fn make_allocator(kind: usize) -> windows::core::Result<ID3D12CommandAllocator> {
    let Some(host) = crate::host::host() else {
        return Err(windows::core::Error::empty());
    };
    crate::made::at(if kind == COPY { "copy command allocator" } else { "command allocator" }, 0);
    // SAFETY: plain object creation.
    unsafe { host.device.CreateCommandAllocator(KINDS[kind]) }
}

fn take_from(
    home: &'static Home,
    kind: usize,
    taken: bool,
    make: impl FnOnce() -> windows::core::Result<ID3D12CommandAllocator>,
) -> windows::core::Result<Arc<Pooled>> {
    let kept = home.free()[kind].pop();
    let pooled = match kept {
        Some(p) => p,
        None => {
            let allocator = make()?;
            COUNTS[ALIVE].fetch_add(1, Relaxed);
            Arc::new(Pooled {
                allocator,
                kind,
                home,
                recording: AtomicBool::new(false),
                resets: AtomicU32::new(0),
                state: Mutex::default(),
            })
        }
    };
    lock(&pooled).taken = taken;
    Ok(pooled)
}

/// An allocator of `kind` for a carrier opened in `frame`, claimed: one of the
/// carriers' no list is recording on, else another.
fn carriers_claim(
    home: &'static Home,
    frame: u64,
    kind: usize,
    make: impl FnOnce() -> windows::core::Result<ID3D12CommandAllocator>,
) -> windows::core::Result<Arc<Pooled>> {
    let carriers = || home.carriers.lock().unwrap_or_else(|e| e.into_inner());
    let (found, past) = {
        let mut now = carriers();
        // A thread that read the frame before another moved it on does not
        // move it back.
        let past = (frame > now.frame).then(|| std::mem::replace(&mut *now, Taken::at(frame)));
        (now.claimed(kind, now.frame), past)
    };
    // Return idle allocators before looking in the free pool. Reset runs
    // outside the carriers lock, and outstanding leases still defer it.
    drop(past);
    if let Some(found) = found {
        return Ok(found);
    }
    let pooled = take_from(home, kind, true, make)?;
    claim(&pooled, frame);
    carriers().by_kind[kind].push(pooled.clone());
    Ok(pooled)
}

/// Opens the closed list `list`, of `kind`, as a carrier's: on one of the
/// frame's allocators for carriers, which belong to no thread, so the list may
/// be recorded into by one thread after another and stay open past the
/// thread that opened it. The lease it holds until its recording is done
/// with, as [`open`]'s: whoever has the list keeps it until the card has run
/// what was recorded, and lets one thread at a time record.
pub(crate) fn open_carried(kind: usize, list: &ID3D12GraphicsCommandList) -> windows::core::Result<Lease> {
    let pooled = carriers_claim(&HOME, crate::queue::presented(), kind, || make_allocator(kind))?;
    open_carried_on(pooled, list)
}

/// [`open_carried`] on `pooled`, claimed for this list.
fn open_carried_on(pooled: Arc<Pooled>, list: &ID3D12GraphicsCommandList) -> windows::core::Result<Lease> {
    // SAFETY: a closed list of ours, onto an allocator of its type that was
    // claimed for it: no other list is recording on it.
    record_on(pooled, |allocator| unsafe { list.Reset(allocator, None) }).map(|(lease, ())| lease)
}

/// Opens the closed list `list`, of `kind`, for recording on one of this
/// thread's allocators: the lease it holds until its recording is done
/// with. The list's earlier submission need not have finished.
pub(crate) fn open(kind: usize, list: &ID3D12GraphicsCommandList) -> windows::core::Result<Lease> {
    // SAFETY: a closed list of ours, onto an allocator of its type no other
    // list is recording on.
    open_with(kind, |allocator| unsafe { list.Reset(allocator, None) }).map(|(lease, ())| lease)
}

/// A new list of `kind`, open for recording on one of this thread's
/// allocators, and its lease.
pub(crate) fn create(kind: usize, device: &ID3D12Device) -> windows::core::Result<(Lease, ID3D12GraphicsCommandList)> {
    // SAFETY: plain object creation, on an allocator of its type no other
    // list is recording on.
    open_with(kind, |allocator| unsafe { device.CreateCommandList(0, KINDS[kind], allocator, None) })
}

/// A new list of `kind`, closed, on no allocator ([`open`] opens it).
pub(crate) fn closed_list(kind: usize, device: &ID3D12Device) -> windows::core::Result<ID3D12GraphicsCommandList> {
    use windows::core::Interface;
    // SAFETY: plain object creation.
    unsafe { device.cast::<ID3D12Device4>()?.CreateCommandList1(0, KINDS[kind], D3D12_COMMAND_LIST_FLAG_NONE) }
}

const USED: usize = 0;
const RESET: usize = 1;
const LISTS: usize = 2;
const SKIPPED: usize = 3;
const ALIVE: usize = 4;
const RETIRED: usize = 5;
/// Since the last report: allocators a list was opened on in a frame
/// (counted once a frame each), allocator resets, lists opened on them,
/// host lists a submission did not send as they held nothing
/// ([`skipped`]); allocators alive; and, since the start, allocators
/// released for their age ([`retires`]).
static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// A submission did not send a host list: it was given back with nothing
/// recorded since (a title list submitted again with no reset).
pub(crate) fn skipped() {
    COUNTS[SKIPPED].fetch_add(1, Relaxed);
}

/// Since the last report (diagnostics): host lists sent that hold no work
/// by `crate::host::HostList::untouched` (no draw, dispatch, copy, clear,
/// texture state or bottom-of-pipe write; barriers on no texture and state
/// alone do not count).
#[cfg(feature = "diagnostics")]
static UNTOUCHED: AtomicU64 = AtomicU64::new(0);

/// A host list with no work by that measure was sent (diagnostics).
#[cfg(feature = "diagnostics")]
pub(crate) fn sent_untouched() {
    UNTOUCHED.fetch_add(1, Relaxed);
}

/// The report's line, per frame (every build, beside the host objects
/// made).
pub(crate) fn log(frames: f64) {
    let [used, reset, lists, skipped] = [USED, RESET, LISTS, SKIPPED].map(|i| COUNTS[i].swap(0, Relaxed));
    let free = HOME.free().iter().map(Vec::len).sum::<usize>();
    #[cfg(feature = "diagnostics")]
    let untouched = format!(
        "; host lists sent that hold no work (no draw, dispatch, copy, clear, texture state or bottom-of-pipe write) {:.1}",
        UNTOUCHED.swap(0, Relaxed) as f64 / frames
    );
    #[cfg(not(feature = "diagnostics"))]
    let untouched = "";
    tracing::debug!(
        "command allocators a frame: {:.1} recorded into, {:.1} lists opened on them ({:.1} an allocator), {:.1} reset; \
         {} alive, {free} of them reset and free, {} released for their age since the start; host lists not sent as \
         they held nothing {:.1}{untouched}",
        used as f64 / frames,
        lists as f64 / frames,
        lists as f64 / used.max(1) as f64,
        reset as f64 / frames,
        COUNTS[ALIVE].load(Relaxed),
        COUNTS[RETIRED].load(Relaxed),
        skipped as f64 / frames,
    );
}
