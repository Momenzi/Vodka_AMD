//! Draw-record pool expansion and exhaustion guard for Series 1.0.2.1, from @sanleesam (PR #3802).
//!
//! The title keeps a 48-byte record for each set of resources a draw names (`gpupool_record48_rebuild_q`), in a
//! pool of 20,000 made once at start. When all are in use, its allocator (title+0x4f3fad0) looks once more under a
//! lock, returns null and writes the record there: an access violation writing 0x10 at title+0x4f3fc13, on every
//! thread that wants a record at that moment (skuza-oss/vodka #3166, #3594).
//!
//! The pool lies behind the frame heaps in a memory region the title reserves and commits whole, and the rest of
//! that region stays unused. Right after the title lays the region out, the pool's size is raised into that rest.
//! The title makes the pool, its free list and the cards' view of it from this size. R3 needs no extra memory. Twice the
//! title's records is the most: those given back in a frame go into a list of 40,000 places that nothing checks.
//!
//! When even that is full, the allocator gives the title's own record for none: what each set is created with, and
//! what the title never gives back. The caller writes to thread-local scratch space. The affected draw may lack
//! textures until the title rebuilds its record.
//!
//! Pool 9 (32-byte GPU records) lives in R4. Its consumers share one lookup,
//! which reports a larger count only after the extra 4 MiB is backed.

#[path = "poolfull.rs"]
mod poolfull;

use larp_game::hooks::{RecordPools, RecordRoom};
use std::cell::UnsafeCell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// Records the pool is made for: twice the title's, and the most ([`RecordRoom::most`]).
const RECORDS: usize = 40_000;

struct Room {
    base: usize,
    room: RecordRoom,
    pools: RecordPools,
    records: usize,
}

static ROOM: OnceLock<Room> = OnceLock::new();

// The allocator releases its lock before the 48-byte write. Each worker needs its
// own destination until that write finishes. No scratch pointer enters the pool.
#[repr(align(64))]
struct Scratch {
    cell: UnsafeCell<[u8; 64]>,
}

thread_local! {
    static SCRATCH: Scratch = const { Scratch { cell: UnsafeCell::new([0; 64]) } };
}

/// Records asked for with none left.
static REFUSED: AtomicU64 = AtomicU64::new(0);

/// The pool is full: where to write the record instead.
extern "system" fn full() -> *mut u8 {
    let n = REFUSED.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::warn!(count = n, "record pool: full; affected draws may temporarily lack textures");
    }
    SCRATCH.with(|scratch| scratch.cell.get().cast())
}

/// In place of [`RecordRoom::taken`]: the same, after a null record is turned into [`full`]'s memory and the index of
/// the record for none (at `none`).
fn taken_stub(full: usize, none: usize) -> Vec<u8> {
    let mut stub = vec![0x48, 0x85, 0xFF, 0x75, 0]; // test rdi,rdi; jnz behind
    stub.extend([0x48, 0x83, 0xEC, 0x28, 0x48, 0xB8]); // sub rsp,28h; mov rax, full
    stub.extend((full as u64).to_le_bytes());
    stub.extend([0xFF, 0xD0, 0x48, 0x83, 0xC4, 0x28, 0x48, 0x89, 0xC7, 0x48, 0xB9]); // call rax; add rsp,28h; mov rdi,rax; mov rcx, none
    stub.extend((none as u64).to_le_bytes());
    stub.extend([0x8B, 0x01]); // mov eax,[rcx]
    stub[4] = (stub.len() - 5) as u8;
    stub.extend([0x89, 0x06, 0x48, 0x89, 0xF8, 0xC3]); // mov [rsi],eax; mov rax,rdi; ret
    stub
}

/// Both record pools share a ceiling fixed by the deferred-free list.
fn asked(value: Option<&str>) -> Option<usize> {
    let text = value.unwrap_or_default().trim();
    match text.to_ascii_lowercase().as_str() {
        "0" | "off" | "false" | "no" => None,
        "" | "1" | "on" | "true" | "auto" | "yes" => Some(RECORDS),
        _ => match text.parse::<usize>() {
            Ok(0) => None,
            Ok(n) => Some(n.clamp(20_000, RECORDS)),
            Err(_) => {
                tracing::warn!("record pool: invalid LARP_RECORD_POOL={text}, using {RECORDS}");
                Some(RECORDS)
            }
        },
    }
}

const R4_EXTRA_BYTES: u64 = 4 * 1024 * 1024;
static R4_GROWN: AtomicBool = AtomicBool::new(false);
static SLABS: AtomicUsize = AtomicUsize::new(0);
static LOOKUP: AtomicUsize = AtomicUsize::new(0);

/// The allocator tears down partial slabs on failure. Only AL reports success.
fn allocate_r4(stock: u64, mut allocate: impl FnMut(u64) -> u64) -> (u64, bool) {
    if stock != 0 && let Some(larger) = stock.checked_add(R4_EXTRA_BYTES) {
        let result = allocate(larger);
        if result as u8 != 0 {
            return (result, true);
        }
        tracing::warn!("record pool: retrying with the original R4 size");
    }
    (allocate(stock), false)
}

extern "system" fn gpu_slabs_init() -> u64 {
    let t = ROOM.get().unwrap();
    let size = (t.base + t.pools.r4_slab_size) as *mut u64;
    R4_GROWN.store(false, Ordering::Release);
    // SAFETY: the boot thread owns this size global. The trampoline has the original ABI.
    let (result, grown) = unsafe {
        let orig: extern "system" fn() -> u64 = std::mem::transmute(SLABS.load(Ordering::Acquire));
        allocate_r4(size.read(), |bytes| {
            size.write(bytes);
            orig()
        })
    };
    R4_GROWN.store(grown, Ordering::Release);
    result
}

/// All consumers (layout, pool setup and both shader views) must see the same count.
fn gpu_count(stock: u32, index: u32, target: u32, records: usize, grown: bool) -> u32 {
    if grown && index == target && stock != 0 {
        stock.max(records.clamp(20_000, RECORDS) as u32)
    } else {
        stock
    }
}

extern "system" fn gpupool_count_lookup(index: u32) -> u32 {
    let t = ROOM.get().unwrap();
    // SAFETY: the trampoline is published before any code reaches this detour.
    let orig: extern "system" fn(u32) -> u32 = unsafe { std::mem::transmute(LOOKUP.load(Ordering::Acquire)) };
    gpu_count(orig(index), index, t.pools.record32_pool_index, t.records, R4_GROWN.load(Ordering::Acquire))
}

/// Install the count first. Even if restoring its entry fails it is inert without slab growth.
///
/// # Safety
/// Both functions belong to the mapped image and no title code runs yet.
unsafe fn install_r4(base: usize, pools: RecordPools, lookup: &AtomicUsize, slabs: &AtomicUsize) -> Result<(), String> {
    let count = pools.gpupool_count_lookup;
    let init = pools.gpu_slabs_init;
    for f in [count, init] {
        // SAFETY: mapped code for this build.
        if unsafe { std::slice::from_raw_parts((base + f.rva) as *const u8, f.entry.len()) } != f.entry {
            return Err(format!("unexpected code at +{:#x}", f.rva));
        }
    }
    let target = base + count.rva;
    // SAFETY: verified whole instructions, matching signatures, on the startup thread.
    unsafe {
        if let Err(error) = larp_loader::detour(target, count.entry, count.rip_relative, gpupool_count_lookup as *const () as usize, lookup) {
            // The loader publishes the trampoline before changing the entry's protection.
            lookup.store(0, Ordering::Release);
            return Err(error.to_string());
        }
        if let Err(error) = larp_loader::detour(base + init.rva, init.entry, init.rip_relative, gpu_slabs_init as *const () as usize, slabs) {
            slabs.store(0, Ordering::Release);
            let jump = std::slice::from_raw_parts(target as *const u8, count.entry.len()).to_vec();
            larp_loader::patch(target, &jump, count.entry).map_err(|why| format!("{error}, lookup rollback failed: {why}"))?;
            lookup.store(0, Ordering::Release);
            return Err(error.to_string());
        }
    }
    Ok(())
}

/// The pool's size in bytes for `records`, from its extent as the title laid it out (address, bytes) and the region
/// it lies in (address, bytes): as much of the region's rest as that takes, and none where the extent is not what
/// the title's code makes of it. Never under what the title gave it.
fn bytes(room: &RecordRoom, records: usize, pool: (usize, usize), region: (usize, usize)) -> Option<usize> {
    let end = region.0.checked_add(region.1)?;
    if pool.0 < region.0 || pool.1 == 0 || !pool.1.is_multiple_of(room.record) || pool.0.checked_add(pool.1)? > end {
        return None;
    }
    let wanted = records.min(room.most).checked_mul(room.record)?.min(end - pool.0);
    let wanted = wanted - wanted % room.record;
    (wanted > pool.1).then_some(wanted)
}

/// Right after the title's frame heaps are laid out.
fn laid_out(_: usize, _: usize) {
    let Some(Room { base, room, records, .. }) = ROOM.get() else {
        return;
    };
    // SAFETY: globals of the image the table is for, on the thread that has just written them; the pool is made
    // from them later on this thread.
    unsafe {
        let long = |at: usize| ((base + at) as *const usize).read_volatile();
        let size = (base + room.bytes) as *mut u32;
        let was = size.read_volatile() as usize;
        match bytes(room, *records, (long(room.records), was), (long(room.region), long(room.region_size))) {
            Some(now) => {
                size.write_volatile(now as u32);
                tracing::info!("record pool: room for {} records, the title's {}", now / room.record, was / room.record);
            }
            None => tracing::info!("record pool: the title's {} records", was / room.record),
        }
    }
}

// A failed allocation can leave the original path in place. An unexpected image
// or a failed rollback cannot safely continue into the game.
fn check(result: Result<(), larp_loader::DetourError>, fallback: &str) -> Result<(), String> {
    use larp_loader::DetourError::{Finish, NoRoom, Protect, Reach};
    match result {
        Ok(()) => Ok(()),
        Err(e @ (NoRoom(_) | Reach(_) | Protect(_) | Finish(_))) => {
            tracing::warn!("record pool: {fallback} ({e})");
            Ok(())
        }
        Err(e) => Err(format!("record pool: {e}")),
    }
}

/// Raises the pool and guards exhaustion when requested on a supported build.
///
/// # Safety
/// The verified image with this hash must be mapped at `base` before any title code runs.
pub unsafe fn install(hash: &str, base: usize) -> Result<(), String> {
    poolfull::install(hash, base);
    let Some(records) = asked(std::env::var("LARP_RECORD_POOL").ok().as_deref()) else {
        return Ok(());
    };
    let Some((room, pools)) = larp_game::hooks::hooks(hash).and_then(|h| h.record_room.zip(h.record_pools)) else {
        return Ok(());
    };
    ROOM.set(Room { base, room, records, pools }).map_err(|_| "record pool already installed")?;
    // SAFETY: matched build, during startup before the title runs.
    if let Err(why) = unsafe { install_r4(base, pools, &LOOKUP, &SLABS) } {
        tracing::warn!("record pool: R4 expansion unavailable ({why})");
    }
    // SAFETY: the table names a call in this exact image, whose bytes are compared; the function it names returns;
    // no title code runs yet.
    let layout = unsafe { larp_loader::call_after(base + room.laid_out.rva, &room.laid_out.bytes, laid_out, 0) };
    check(layout, "the title's size kept")?;
    let stub = taken_stub(full as *const () as usize, base + room.none);
    // SAFETY: two whole instructions of this exact image, whose bytes are compared, entered by no branch but at the
    // first; the stub does the same and leaves what the allocator's last lines need (rsi and rdi are its own, and it
    // sets rcx, rdx and xmm0 again or not at all); the stack is aligned there; no title code runs yet.
    let guard = unsafe { larp_loader::call_stub(base + room.taken.rva, room.taken.entry, &stub) };
    check(guard, "its end not caught")
}

#[cfg(test)]
mod test_memory {
    pub const MEM_COMMIT: u32 = 0x1000;
    pub const MEM_RESERVE: u32 = 0x2000;
    pub const MEM_RELEASE: u32 = 0x8000;
    pub const PAGE_EXECUTE_READWRITE: u32 = 0x40;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn VirtualAlloc(at: *const u8, bytes: usize, how: u32, protect: u32) -> *mut u8;
        pub fn VirtualFree(at: *mut u8, bytes: usize, how: u32) -> i32;
    }
}

#[cfg(test)]
mod tests {
    use super::test_memory::*;
    use super::*;

    const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

    #[test]
    fn optional_failures_must_leave_the_original_instructions_intact() {
        use larp_loader::DetourError::*;
        assert!(check(Ok(()), "test").is_ok());
        for e in [NoRoom(1), Reach(2), Protect(3), Finish(4)] {
            assert!(check(Err(e), "test").is_ok());
        }
        for e in [OtherCode(5), Stuck(6), Length(7), Displacement(8)] {
            assert!(check(Err(e), "test").is_err());
        }
    }

    fn room() -> RecordRoom {
        larp_game::hooks::hooks(BUILD).unwrap().record_room.unwrap()
    }

    // As the title lays it out on the Series X profile.
    const REGION: (usize, usize) = (0x4EBD_0000, 49_283_072);
    const POOL: (usize, usize) = (0x50FD_0000, 20_000 * 48);

    #[test]
    fn the_pool_grows_into_the_rest_of_its_region_only() {
        let r = room();
        assert_eq!(bytes(&r, RECORDS, POOL, REGION), Some(40_000 * 48));
        assert_eq!(bytes(&r, 25_000, POOL, REGION), Some(25_000 * 48));
        // Not past what the title's code is safe with, nor the region.
        for records in [40_001, 60_000, usize::MAX] {
            assert_eq!(bytes(&r, records, POOL, REGION), Some(40_000 * 48));
        }
        assert_eq!(bytes(&r, RECORDS, POOL, (REGION.0, POOL.0 - REGION.0 + 30_000 * 48 + 7)), Some(30_000 * 48));
        // Never smaller, and nothing to do without room.
        assert_eq!(bytes(&r, 20_000, POOL, REGION), None);
        assert_eq!(bytes(&r, 5_000, POOL, REGION), None);
        assert_eq!(bytes(&r, RECORDS, POOL, (REGION.0, POOL.0 - REGION.0 + POOL.1)), None);
    }

    #[test]
    fn an_extent_the_title_would_not_make_is_left_alone() {
        let r = room();
        for pool in [(0, 0), (POOL.0, 0), (POOL.0, 100), (REGION.0 - 48, POOL.1), (REGION.0 + REGION.1, 48), (usize::MAX - 8, 48)] {
            assert_eq!(bytes(&r, RECORDS, pool, REGION), None, "{pool:x?}");
        }
        assert_eq!(bytes(&r, RECORDS, POOL, (0, 0)), None);
        assert_eq!(bytes(&r, RECORDS, POOL, (usize::MAX - 5, 10)), None);
    }

    static NONE: u32 = 77;
    type Allocator = extern "system" fn(&mut u32, *mut u8, u32) -> *mut u8;

    /// Run the stub as the title does: rsi points at the caller's index, rdi is the record or null, eax its index.
    fn with_stub(test: impl FnOnce(Allocator)) {
        let stub = taken_stub(full as *const () as usize, &raw const NONE as usize);
        assert_eq!(room().taken.entry, &stub[stub.len() - 6..stub.len() - 1]);
        // push rsi; push rdi; sub rsp,28h; mov rsi,rcx; mov rdi,rdx; mov eax,r8d; call behind; add rsp,28h; pop rdi;
        // pop rsi; ret. The call leaves the stack as the title's own does.
        let mut code = vec![0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0xCE, 0x48, 0x89, 0xD7, 0x44, 0x89, 0xC0];
        code.extend([0xE8, 7, 0, 0, 0, 0x48, 0x83, 0xC4, 0x28, 0x5F, 0x5E, 0xC3]);
        code.extend(&stub);
        // SAFETY: code of ours in a page of its own, called with the signature it is written for.
        unsafe {
            let page = VirtualAlloc(std::ptr::null(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
            assert!(!page.is_null());
            std::ptr::copy_nonoverlapping(code.as_ptr(), page, code.len());
            test(std::mem::transmute::<*mut u8, Allocator>(page));
            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn a_full_pool_gives_the_record_for_none_and_memory_of_ours() {
        with_stub(|run| {
            let mut index = 0;
            let mut record = [0u8; 48];
            assert_eq!(run(&mut index, record.as_mut_ptr(), 5), record.as_mut_ptr());
            assert_eq!(index, 5);
            let fallback = run(&mut index, std::ptr::null_mut(), 0xDEAD);
            assert_eq!(fallback, SCRATCH.with(|scratch| scratch.cell.get().cast()));
            assert_eq!(index, NONE);
        });
    }

    #[test]
    fn concurrent_full_pool_writes_have_distinct_scratch_records() {
        const WORKERS: usize = 8;
        assert_eq!(room().record, 48);
        assert_eq!(size_of::<Scratch>(), 64);
        let ready = std::sync::Barrier::new(WORKERS);
        with_stub(|run| std::thread::scope(|scope| {
            let mut workers = Vec::new();
            for pattern in 1..=WORKERS as u8 {
                let ready = &ready;
                workers.push(scope.spawn(move || {
                    let mut index = 0;
                    let ptr = run(&mut index, std::ptr::null_mut(), 0xDEAD);
                    ready.wait(); // Keep every TLS allocation live before comparing addresses.
                    assert_eq!(index, NONE);
                    assert_eq!(ptr, SCRATCH.with(|scratch| scratch.cell.get().cast()));
                    assert_eq!(ptr.addr() % 64, 0);
                    // SAFETY: checked against this worker's own 64-byte cell above.
                    unsafe {
                        ptr.write_bytes(pattern, 48);
                        assert_eq!(ptr.cast::<[u8; 48]>().read(), [pattern; 48]);
                    }
                    ptr.addr()
                }));
            }
            let addresses: std::collections::HashSet<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
            assert_eq!(addresses.len(), WORKERS);
        }));
    }

    #[test]
    fn r4_retries_at_stock_and_only_grows_the_backed_gpu_pool() {
        let stock = 100 << 20;
        let mut sizes = Vec::new();
        let retry = allocate_r4(stock, |size| {
            sizes.push(size);
            if size == stock { 0x101 } else { 0x100 }
        });
        assert_eq!(retry, (0x101, false));
        assert_eq!(sizes, [104 << 20, stock]);
        assert_eq!(allocate_r4(stock, |_| 0x101), (0x101, true));
        for size in [0, u64::MAX] {
            let unchanged = allocate_r4(size, |n| {
                assert_eq!(n, size);
                1
            });
            assert_eq!(unchanged, (1, false));
        }
        for (index, count, grown, expected) in [
            (9, 16_384, true, 40_000),
            (9, 16_384, false, 16_384),
            (8, 20_000, true, 20_000),
            (9, 0, true, 0),
            (9, 50_000, true, 50_000),
        ] {
            assert_eq!(gpu_count(count, index, 9, RECORDS, grown), expected);
        }
        assert_eq!(gpu_count(20_000, 9, 9, 32_000, true), 32_000);
    }

    #[cfg(windows)]
    #[test]
    fn failed_second_detour_restores_the_lookup_code_and_slot() {
        let mut p = larp_game::hooks::hooks(BUILD).unwrap().record_pools.unwrap();
        p.gpupool_count_lookup.rva = 0;
        p.gpu_slabs_init.rva = 32;
        p.gpu_slabs_init.rip_relative = &[99]; // Force refusal after the byte checks.
        let lookup = AtomicUsize::new(0);
        let slabs = AtomicUsize::new(0);
        // SAFETY: an isolated page with both signatures, never executed.
        unsafe {
            let page = VirtualAlloc(std::ptr::null(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
            assert!(!page.is_null());
            for f in [p.gpupool_count_lookup, p.gpu_slabs_init] {
                std::ptr::copy_nonoverlapping(f.entry.as_ptr(), page.add(f.rva), f.entry.len());
            }
            let why = install_r4(page as usize, p, &lookup, &slabs).unwrap_err();
            assert!(why.contains("99"), "{why}");
            assert_eq!(lookup.load(Ordering::Acquire), 0);
            assert_eq!(slabs.load(Ordering::Acquire), 0);
            for f in [p.gpupool_count_lookup, p.gpu_slabs_init] {
                assert_eq!(std::slice::from_raw_parts(page.add(f.rva), f.entry.len()), f.entry);
            }
            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn the_switch_names_records_or_turns_it_off() {
        for value in ["off", "NO", " False ", "0"] {
            assert_eq!(asked(Some(value)), None);
        }
        for value in ["1", "ON", "true", " auto ", ""] {
            assert_eq!(asked(Some(value)), Some(RECORDS));
        }
        assert_eq!(asked(Some("2")), Some(20_000));
        assert_eq!(asked(Some("50000")), Some(40_000));
        assert_eq!(asked(None), Some(RECORDS));
        assert_eq!(asked(Some(" ")), Some(RECORDS));
        assert_eq!(asked(Some("0")), None);
        assert_eq!(asked(Some(" 30000 ")), Some(30_000));
        assert_eq!(asked(Some("many")), Some(RECORDS));
    }
}
