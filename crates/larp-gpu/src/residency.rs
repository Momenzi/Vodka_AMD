//! Asynchronous paging for committed, read-only textures.
//! Adapted from iPixzl/larp, a0267cf.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

// Committed read-only textures can be created before paging completes.
// Submitted lists wait on the GPU. A descriptor rewritten in place may
// already be visible to an earlier list, so its writer waits on the CPU.
// Placed resources stay under their heap's existing residency policy.

struct PagingFence {
    fence: ID3D12Fence,
    value: u64,
}

/// Keep the resource alive until its fence signals. Record a wait only
/// once per queue, even across concurrent command list submissions.
struct Pending {
    resource: ID3D12Resource,
    fence: ID3D12Fence,
    value: u64,
    waited: Vec<usize>,
}

struct Paging {
    /// Fences whose last signal came, for the next enqueue (one fence per
    /// enqueue in flight: the paging queue need not signal them in order).
    free: Vec<PagingFence>,
    pending: Vec<Pending>,
}

// VODKA owns one device for the lifetime of the process.
static DEVICE: OnceLock<Option<ID3D12Device3>> = OnceLock::new();
static PAGING: Mutex<Paging> = Mutex::new(Paging {
    free: Vec::new(),
    pending: Vec::new(),
});

/// Entries in [`Paging::pending`]: 0 lets [`gate`] and [`settle`] go by
/// without the lock.
static PENDING: AtomicU64 = AtomicU64::new(0);

/// Textures made resident asynchronously, enqueues refused, CPU waits in
/// [`settle`], queue waits put by [`gate`].
static ASYNC_COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Run totals only. Gate time includes any CPU fallback. Never add it
/// to CPU fence waits, which also include waits outside gate in settle.
static TIMING: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
const T_CPU_WAIT_US: usize = 0;
const T_GATE_US: usize = 1;
const T_GATE_BUSY: usize = 2;
const T_PEAK_PENDING: usize = 3;

// Keep the original override for both ways of backing frame targets.
fn priority_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::enabled_by_default("LARP_RESIDENCY_ALIAS_POOL"))
}

fn priority(
    device: &ID3D12Device, allocation: &ID3D12Pageable, class: &'static str,
    request: Option<D3D12_RESIDENCY_PRIORITY>, first: &std::sync::Once,
) {
    let result = if let Some(value) = request {
        device.cast::<ID3D12Device1>().and_then(|d| {
            // SAFETY: one whole heap or committed texture, never a placed
            // resource. The object and matching priority outlive the call.
            unsafe { d.SetResidencyPriority(1, [Some(allocation.clone())].as_ptr(), &value) }
        })
    } else {
        Ok(())
    };
    first.call_once(|| {
        let requested = match request {
            None => "default",
            Some(D3D12_RESIDENCY_PRIORITY_HIGH) => "high",
            Some(_) => "normal",
        };
        tracing::info!(class, requested, applied = request.is_some() && result.is_ok(), "target residency priority");
    });
    if let Err(error) = result {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| tracing::warn!(class, %error, "target residency priority unavailable"));
    }
}

fn heap_class(active: bool) -> Option<D3D12_RESIDENCY_PRIORITY> {
    priority_enabled().then_some(if active {
        D3D12_RESIDENCY_PRIORITY_HIGH
    } else {
        D3D12_RESIDENCY_PRIORITY_NORMAL
    })
}

fn committed_class() -> Option<D3D12_RESIDENCY_PRIORITY> {
    (priority_enabled() && crate::vendor::policy().committed_target_priority)
        .then_some(D3D12_RESIDENCY_PRIORITY_HIGH)
}

pub(crate) fn heap_priority(device: &ID3D12Device, heap: &ID3D12Heap, active: bool) {
    static ACTIVE: std::sync::Once = std::sync::Once::new();
    static RETIRED: std::sync::Once = std::sync::Once::new();
    let (name, first) = if active { ("AliasPool", &ACTIVE) } else { ("AliasPool/retired", &RETIRED) };
    priority(device, heap, name, heap_class(active), first);
}

/// The card's copy of the title's graphics heap (`crate::shadow`, some 174 MB):
/// every frame's shaders read it, but at the default priority Windows moved it to
/// the PC's memory when a nearly full card had to take a new heap at HIGH, and it
/// stayed there. After Darner pull request 1180 by Baphomet (GPL-3.0-or-later).
/// `LARP_RESIDENCY_TITLE_HEAP=0` leaves it at the default.
pub(crate) fn title_heap(device: &ID3D12Device, heap: &ID3D12Heap) {
    static FIRST: std::sync::Once = std::sync::Once::new();
    let on = title_heap_wanted(priority_enabled(), crate::enabled_by_default("LARP_RESIDENCY_TITLE_HEAP"));
    priority(device, heap, "TitleHeap", on.then_some(D3D12_RESIDENCY_PRIORITY_HIGH), &FIRST);
}

fn title_heap_wanted(all: bool, own: bool) -> bool {
    all && own
}

fn prioritize_committed(budget: Option<u64>, sharing: impl FnOnce() -> bool) -> bool {
    budget.is_some_and(|b| b != 0) && !sharing()
}

/// Follow the same run-wide choice as the shared heap, including an
/// explicit sharing override. A later budget dip cannot change the backing.
/// Until the first valid sample, share_pool's false is only provisional.
pub(crate) fn committed_target(device: &ID3D12Device, texture: &ID3D12Resource) {
    if prioritize_committed(crate::cardmem::figures().map(|f| f.budget), crate::cardmem::share_pool) {
        static FIRST: std::sync::Once = std::sync::Once::new();
        priority(device, texture, "Textures/writable", committed_class(), &FIRST);
    }
}

fn paging() -> std::sync::MutexGuard<'static, Paging> {
    PAGING.lock().unwrap_or_else(|e| e.into_inner())
}

/// A resource created with CREATE_NOT_RESIDENT must be enqueued before
/// publication. Older drivers keep the resident creation path.
pub(crate) fn texture_heap_flag(device: &ID3D12Device) -> D3D12_HEAP_FLAGS {
    let paging = DEVICE.get_or_init(|| {
        if !crate::perf_flags::async_resident() {
            return None;
        }
        device
            .cast::<ID3D12Device3>()
            .map_err(|err| {
                tracing::info!(%err, "ID3D12Device3 unavailable, using synchronous texture residency");
            })
            .ok()
    });
    if paging.is_some() {
        D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT
    } else {
        D3D12_HEAP_FLAG_NONE
    }
}

/// Hands `resource`, created not resident ([`texture_heap_flag`]), to the
/// paging queue. `false` where that was refused: the caller lets it go and
/// creates it resident, as before.
pub(crate) fn enqueue(device: &ID3D12Device, resource: &ID3D12Resource) -> bool {
    let Ok(pageable) = resource.cast::<ID3D12Pageable>() else {
        return false;
    };
    let Some(Some(paging_device)) = DEVICE.get() else {
        return false;
    };
    // Creation and enqueue can enter the driver. Keep them out of the lock
    // used by queue submission. The caller has yet to publish the texture.
    let free = paging().free.pop();
    let mut f = match free {
        Some(f) => f,
        // SAFETY: a plain creation.
        None => match unsafe { device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) } {
            Ok(fence) => PagingFence { fence, value: 0 },
            Err(_) => {
                ASYNC_COUNTS[1].fetch_add(1, Ordering::Relaxed);
                return false;
            }
        },
    };
    let value = f.value + 1;
    // SAFETY: a live pageable of the device and a fence of ours, used by
    // this enqueue alone; the paging queue signals `value` once it is resident.
    let asked = unsafe { paging_device.EnqueueMakeResident(D3D12_RESIDENCY_FLAG_NONE, &[Some(pageable)], &f.fence, value) };
    let mut p = paging();
    if let Err(e) = asked {
        p.free.push(f);
        ASYNC_COUNTS[1].fetch_add(1, Ordering::Relaxed);
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::Relaxed) {
            tracing::info!(error = %e, "residency: EnqueueMakeResident refused; that texture made resident at its creation (said once)");
        }
        return false;
    }
    f.value = value;
    p.pending.push(Pending {
        resource: resource.clone(),
        fence: f.fence,
        value,
        waited: Vec::new(),
    });
    PENDING.store(p.pending.len() as u64, Ordering::Release);
    TIMING[T_PEAK_PENDING].fetch_max(p.pending.len() as u64, Ordering::Relaxed);
    ASYNC_COUNTS[0].fetch_add(1, Ordering::Relaxed);
    true
}

/// Takes the entries whose fence came out of the table, their fences back
/// for the next enqueues.
fn prune(p: &mut Paging, retired: &mut Vec<ID3D12Resource>) {
    let mut i = 0;
    while i < p.pending.len() {
        // SAFETY: a plain query (`u64::MAX` once the device is removed).
        if unsafe { p.pending[i].fence.GetCompletedValue() } >= p.pending[i].value {
            let done = p.pending.swap_remove(i);
            retired.push(done.resource);
            p.free.push(PagingFence {
                fence: done.fence,
                value: done.value,
            });
        } else {
            i += 1;
        }
    }
    PENDING.store(p.pending.len() as u64, Ordering::Release);
}

/// Submit a host command list batch behind pending texture paging work.
///
/// # Safety
/// The lists must be closed, valid for this queue, and their resources
/// kept alive until the GPU completes the batch.
pub(crate) unsafe fn execute(queue: &ID3D12CommandQueue, lists: &[Option<ID3D12CommandList>]) {
    gate(queue);
    // SAFETY: the caller meets ExecuteCommandLists' requirements.
    unsafe { queue.ExecuteCommandLists(lists) };
}

// A failed queue wait must remain retryable and keep the fence alive until
// the CPU fallback runs outside the paging lock.
fn wait_once<F: Clone, E>(
    waited: &mut Vec<usize>, key: usize, fence: &F, value: u64,
    fallback: &mut Vec<(F, u64)>, submit: impl FnOnce() -> Result<(), E>,
) -> Result<bool, E> {
    if waited.contains(&key) {
        return Ok(false);
    }
    if let Err(error) = submit() {
        fallback.push((fence.clone(), value));
        return Err(error);
    }
    waited.push(key);
    Ok(true)
}

fn gate(queue: &ID3D12CommandQueue) {
    if PENDING.load(Ordering::Acquire) == 0 {
        return;
    }
    let started = std::time::Instant::now();
    TIMING[T_GATE_BUSY].fetch_add(1, Ordering::Relaxed);
    let mut retired = Vec::new(); // Release COM references outside the paging lock.
    let key = queue.as_raw() as usize;
    let mut p = paging();
    prune(&mut p, &mut retired);
    let mut fallback = Vec::new();
    for e in &mut p.pending {
        let submit = || {
            // SAFETY: our queue and a fence of ours.
            unsafe { queue.Wait(&e.fence, e.value) }
        };
        match wait_once(&mut e.waited, key, &e.fence, e.value, &mut fallback, submit) {
            Ok(true) => {
                ASYNC_COUNTS[3].fetch_add(1, Ordering::Relaxed);
            }
            Ok(false) => {}
            Err(err) => {
                static SAID: AtomicBool = AtomicBool::new(false);
                if !SAID.swap(true, Ordering::Relaxed) {
                    tracing::warn!(error = %err, "residency: a queue could not be told to wait for a texture's residency (said once)");
                }
            }
        }
    }
    drop(p);
    for (fence, value) in fallback {
        wait_for(&fence, value);
    }
    record_elapsed(&TIMING, T_GATE_US, started.elapsed(), crate::host::note_hitch_us);
}

/// Before a view of `resource` is written where a list already sent may
/// read it: waits (on this thread) until the resource is resident, if its
/// residency is still pending.
pub(crate) fn settle(resource: &ID3D12Resource) {
    if PENDING.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut retired = Vec::new();
    let key = resource.as_raw() as usize;
    let wait = {
        let mut p = paging();
        prune(&mut p, &mut retired);
        p.pending
            .iter()
            .find(|e| e.resource.as_raw() as usize == key)
            .map(|e| (e.fence.clone(), e.value))
    };
    if let Some((fence, value)) = wait {
        ASYNC_COUNTS[2].fetch_add(1, Ordering::Relaxed);
        let _zone = larp_tracy::zone!("residency: a view waits for its texture");
        wait_for(&fence, value);
    }
}

fn wait_for(fence: &ID3D12Fence, value: u64) {
    let _noted = crate::stall::doing(crate::stall::Doing::PagingWait, value);
    let started = std::time::Instant::now();
    wait_for_untimed(fence, value);
    record_elapsed(&TIMING, T_CPU_WAIT_US, started.elapsed(), crate::host::note_hitch_us);
}

fn record_elapsed(timing: &[AtomicU64; 4], slot: usize, elapsed: std::time::Duration, note: impl FnOnce(usize, u64)) {
    let us = elapsed.as_micros() as u64;
    timing[slot].fetch_add(us, Ordering::Relaxed);
    if slot == T_CPU_WAIT_US {
        note(crate::host::HITCH_RESIDENCY, us);
    }
}

fn wait_for_untimed(fence: &ID3D12Fence, value: u64) {
    // SAFETY: a null event waits synchronously. On failure, poll until
    // completion or device removal (GetCompletedValue returns u64::MAX).
    unsafe {
        if fence
            .SetEventOnCompletion(value, windows::Win32::Foundation::HANDLE::default())
            .is_err()
        {
            while fence.GetCompletedValue() < value {
                std::thread::yield_now();
            }
        }
    }
}

/// For the line of `crate::made`: textures made resident asynchronously,
/// enqueues refused, views that waited, queue waits.
pub(crate) fn async_counts() -> [u64; 4] {
    ASYNC_COUNTS.each_ref().map(|c| c.load(Ordering::Relaxed))
}

/// Instrumentation for the line of `crate::made`: microseconds the CPU
/// blocked on residency, microseconds inside [`gate`], [`gate`] calls that
/// found paging pending, and the most textures pending at once.
pub(crate) fn timing_counts() -> [u64; 4] {
    TIMING.each_ref().map(|c| c.load(Ordering::Relaxed))
}

/// Whether critical long-lived GPU heaps (`FedHeap`, RT/DS pools, placed card
/// heaps, owned-copy slabs) are pinned at `D3D12_RESIDENCY_PRIORITY_HIGH` on
/// creation (`LARP_RESIDENCY_HOT_HEAPS`: unset or anything other than `0` is on).
pub(crate) fn hot_heaps_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("LARP_RESIDENCY_HOT_HEAPS")
            .is_none_or(|v| v.to_str().map(str::trim) != Some("0"));
        tracing::info!(
            on,
            "residency: hot GPU heaps pinned at HIGH priority (LARP_RESIDENCY_HOT_HEAPS)"
        );
        on
    })
}

/// Whether post-spill WDDM re-promotion runs after VRAM returns below budget
/// (`LARP_RESIDENCY_RECOVERY`: unset or anything other than `0` is on).
pub(crate) fn recovery_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("LARP_RESIDENCY_RECOVERY")
            .is_none_or(|v| v.to_str().map(str::trim) != Some("0"));
        tracing::info!(
            on,
            "residency: post-spill WDDM heap re-promotion (LARP_RESIDENCY_RECOVERY)"
        );
        on
    })
}

/// Best-effort `ID3D12Device1::SetResidencyPriority` on a single `ID3D12Heap`.
/// Never fails the caller and never calls `Evict()`.
pub(crate) fn set_heap_priority(
    device: &ID3D12Device,
    heap: &ID3D12Heap,
    priority: D3D12_RESIDENCY_PRIORITY,
) {
    if let Ok(dev1) = device.cast::<ID3D12Device1>()
        && let Ok(pageable) = heap.cast::<ID3D12Pageable>()
    {
        let objects = [Some(pageable)];
        let priorities = [priority];
        // SAFETY: single valid heap pageable and matching priority pointer.
        let _ = unsafe { dev1.SetResidencyPriority(1, objects.as_ptr(), priorities.as_ptr()) };
    }
}

/// Pin a long-lived hot GPU heap (e.g. `FedHeap`, Bind/transient card heaps,
/// local copy slabs) at `HIGH` residency priority.
pub(crate) fn pin_hot_heap(device: &ID3D12Device, heap: &ID3D12Heap) {
    if hot_heaps_enabled() {
        set_heap_priority(device, heap, D3D12_RESIDENCY_PRIORITY_HIGH);
    }
}

/// Pin a committed hot GPU resource (e.g. RT/DS/UAV render texture, shadow map,
/// depth twin) at `HIGH` residency priority. Callers MUST pass committed
/// resources only (never placed resources).
pub(crate) fn pin_hot_resource(device: &ID3D12Device, resource: &ID3D12Resource) {
    if !hot_heaps_enabled() || !crate::vendor::policy().committed_target_priority {
        return;
    }
    if let Ok(dev1) = device.cast::<ID3D12Device1>()
        && let Ok(pageable) = resource.cast::<ID3D12Pageable>()
    {
        let objects = [Some(pageable)];
        let priorities = [D3D12_RESIDENCY_PRIORITY_HIGH];
        // SAFETY: single valid committed resource pageable and matching priority pointer.
        let _ = unsafe { dev1.SetResidencyPriority(1, objects.as_ptr(), priorities.as_ptr()) };
    }
}

/// Weak registries of committed `HostTexture`s (`HIGH` RT/DS/UAV vs `NORMAL`
/// read-only committed textures) so post-spill WDDM recovery can re-promote
/// demoted textures without extending their lifetime or leaking COM refs.
static HOT_TEXTURES: Mutex<Vec<std::sync::Weak<crate::resource::HostTexture>>> = Mutex::new(Vec::new());
static NORMAL_TEXTURES: Mutex<Vec<std::sync::Weak<crate::resource::HostTexture>>> = Mutex::new(Vec::new());

fn track_texture(
    list: &Mutex<Vec<std::sync::Weak<crate::resource::HostTexture>>>,
    tex: &std::sync::Arc<crate::resource::HostTexture>,
) {
    let mut guard = list.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= 1024 && guard.len().is_multiple_of(256) {
        guard.retain(|w| w.strong_count() > 0);
    }
    guard.push(std::sync::Arc::downgrade(tex));
}

fn live_textures(
    list: &Mutex<Vec<std::sync::Weak<crate::resource::HostTexture>>>,
) -> Vec<ID3D12Resource> {
    let Ok(mut guard) = list.try_lock() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    guard.retain(|w| match w.upgrade() {
        Some(tex) => {
            out.push(tex.texture.clone());
            true
        }
        None => false,
    });
    out
}

pub(crate) fn track_hot_texture(tex: &std::sync::Arc<crate::resource::HostTexture>) {
    track_texture(&HOT_TEXTURES, tex);
}

pub(crate) fn track_normal_texture(tex: &std::sync::Arc<crate::resource::HostTexture>) {
    track_texture(&NORMAL_TEXTURES, tex);
}

/// Free VRAM headroom required below DXGI budget before re-promoting heaps.
const RECOVERY_HEADROOM: u64 = 224 << 20;
/// Duration VRAM must remain comfortably below budget (and at pressure level <= 1)
/// before nudging WDDM to migrate demoted heaps back into local VRAM.
const RECOVERY_STABLE_MS: u64 = 2_000;
/// Minimum interval between consecutive WDDM re-promotion passes.
const RECOVERY_COOLDOWN_MS: u64 = 15_000;

/// Pure state machine tracking post-spill WDDM residency recovery.
#[derive(Debug, Default)]
struct SpillRecovery {
    spill_pending: bool,
    stable_since: Option<u64>,
    last_recovery_ms: Option<u64>,
}

impl SpillRecovery {
    fn observe(
        &mut self,
        now_ms: u64,
        used: u64,
        budget: u64,
        pressure_level: u32,
        saw_over_budget: bool,
    ) -> bool {
        if budget == 0 {
            return false;
        }
        // Arm both on formal over-budget spills and on level >= 3 near-budget
        // pressure where WDDM may already have started trimming normal heaps.
        if saw_over_budget || used > budget || pressure_level >= 3 {
            self.spill_pending = true;
            self.stable_since = None;
            return false;
        }
        if !self.spill_pending {
            return false;
        }
        let healthy = pressure_level <= 1 && used.saturating_add(RECOVERY_HEADROOM) <= budget;
        if !healthy {
            self.stable_since = None;
            return false;
        }
        let since = *self.stable_since.get_or_insert(now_ms);
        if now_ms.saturating_sub(since) < RECOVERY_STABLE_MS {
            return false;
        }
        if let Some(last) = self.last_recovery_ms
            && now_ms.saturating_sub(last) < RECOVERY_COOLDOWN_MS
        {
            return false;
        }
        self.spill_pending = false;
        self.stable_since = None;
        self.last_recovery_ms = Some(now_ms);
        true
    }
}

static OVER_BUDGET_SEEN: AtomicBool = AtomicBool::new(false);
static SPILL_RECOVERY: Mutex<SpillRecovery> = Mutex::new(SpillRecovery {
    spill_pending: false,
    stable_since: None,
    last_recovery_ms: None,
});

/// Record that DXGI reported `used > budget` on a frame so the once-per-second
/// host sweep will trigger WDDM heap re-promotion once headroom returns.
pub(crate) fn note_over_budget() {
    OVER_BUDGET_SEEN.store(true, Ordering::Release);
}

/// Re-assert a rising residency priority transition (`step_down -> target`) on
/// live pageables so Windows WDDM (`dxgmms2`) re-evaluates preferred local
/// GDDR6 placement for any heap or committed resource silently auto-demoted
/// to system RAM during a transient VRAM spike.
///
/// Uses `SetResidencyPriority` exclusively (never `Evict()`), so it is safe
/// while the GPU is executing and cannot cause device removal (`0x887A0006`).
fn repromote_pageables(
    device: &ID3D12Device,
    pageables: &[Option<ID3D12Pageable>],
    step_down: D3D12_RESIDENCY_PRIORITY,
    target: D3D12_RESIDENCY_PRIORITY,
) -> usize {
    if pageables.is_empty() {
        return 0;
    }
    let Ok(dev1) = device.cast::<ID3D12Device1>() else {
        return 0;
    };
    let count = pageables.len() as u32;
    let first = vec![step_down; pageables.len()];
    let second = vec![target; pageables.len()];
    // SAFETY: `pageables`, `first`, and `second` all have identical length `count`
    // and hold valid `ID3D12Pageable` COM references for the duration of both calls.
    unsafe {
        let _ = dev1.SetResidencyPriority(count, pageables.as_ptr(), first.as_ptr());
        let _ = dev1.SetResidencyPriority(count, pageables.as_ptr(), second.as_ptr());
    }
    pageables.len()
}

/// Called from the once-per-second host sweep (`host.rs`). After a confirmed
/// DXGI over-budget or near-budget spike followed by sustained free VRAM
/// headroom, nudges WDDM to migrate demoted heaps, committed textures, and
/// D3D12MA texture pools back into local GDDR6 VRAM without restarting.
pub(crate) fn maybe_recover_after_spill() {
    if !recovery_enabled() {
        return;
    }
    let saw_over_budget = OVER_BUDGET_SEEN.swap(false, Ordering::AcqRel);
    let Some(f) = crate::cardmem::figures().filter(|f| f.budget != 0) else {
        if saw_over_budget {
            OVER_BUDGET_SEEN.store(true, Ordering::Release);
        }
        return;
    };
    let now_ms = crate::host::now_ms();
    let level = crate::cardmem::pressure_level();
    let should_recover = {
        let mut state = SPILL_RECOVERY.lock().unwrap_or_else(|e| e.into_inner());
        state.observe(now_ms, f.used, f.budget, level, saw_over_budget)
    };
    if !should_recover {
        return;
    }
    let Some(host) = crate::host::host() else {
        return;
    };
    let (card_high, card_normal) = crate::heaps::live_card_heaps();
    let mut high_pageables: Vec<Option<ID3D12Pageable>> = Vec::new();
    let push_heap = |dst: &mut Vec<Option<ID3D12Pageable>>, h: &ID3D12Heap| {
        if let Ok(p) = h.cast::<ID3D12Pageable>() {
            dst.push(Some(p));
        }
    };
    let push_res = |dst: &mut Vec<Option<ID3D12Pageable>>, r: &ID3D12Resource| {
        if let Ok(p) = r.cast::<ID3D12Pageable>() {
            dst.push(Some(p));
        }
    };
    if let Some(fed) = crate::heapfeed::fed_heap() {
        push_heap(&mut high_pageables, &fed);
    }
    for h in crate::poolheap::live_heaps() {
        push_heap(&mut high_pageables, &h);
    }
    for h in &card_high {
        push_heap(&mut high_pageables, h);
    }
    for h in crate::ownedslab::live_card_heaps() {
        push_heap(&mut high_pageables, &h);
    }
    for r in live_textures(&HOT_TEXTURES) {
        push_res(&mut high_pageables, &r);
    }
    let mut normal_pageables: Vec<Option<ID3D12Pageable>> = Vec::new();
    for h in &card_normal {
        push_heap(&mut normal_pageables, h);
    }
    for r in live_textures(&NORMAL_TEXTURES) {
        push_res(&mut normal_pageables, &r);
    }
    let high_promoted = repromote_pageables(
        &host.device,
        &high_pageables,
        D3D12_RESIDENCY_PRIORITY_NORMAL,
        D3D12_RESIDENCY_PRIORITY_HIGH,
    );
    let normal_promoted = repromote_pageables(
        &host.device,
        &normal_pageables,
        D3D12_RESIDENCY_PRIORITY_LOW,
        D3D12_RESIDENCY_PRIORITY_NORMAL,
    );
    let tex_heaps = crate::texheap::repromote_heaps(&host.device);
    if high_promoted > 0 || normal_promoted > 0 || tex_heaps > 0 {
        tracing::info!(
            high_objs = high_promoted,
            normal_objs = normal_promoted,
            tex_heaps,
            used_mb = f.used >> 20,
            budget_mb = f.budget >> 20,
            headroom_mb = f.budget.saturating_sub(f.used) >> 20,
            "residency: post-spill WDDM re-promotion completed"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_wine_keeps_high_priority_on_the_shared_heap_only() {
        // Both the adapter and the override are process-wide, latched at first use.
        const CHILD: &str = "TEST_RESIDENCY_CASE";
        let cases = [
            // Wine, override, shared heap enabled, committed target enabled.
            (true, None, true, false),
            (false, None, true, true),
            (true, Some(" 1 "), true, true),
            (true, Some(" Off "), false, false),
            (false, Some("0"), false, false),
        ];
        let Ok(index) = std::env::var(CHILD) else {
            for (i, (_, value, _, _)) in cases.iter().enumerate() {
                let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
                cmd.args(["--exact", "residency::tests::nvidia_wine_keeps_high_priority_on_the_shared_heap_only"])
                    .env(CHILD, i.to_string())
                    .env_remove("LARP_RESIDENCY_ALIAS_POOL");
                if let Some(value) = value {
                    cmd.env("LARP_RESIDENCY_ALIAS_POOL", value);
                }
                let result = cmd.output().unwrap();
                let stdout = String::from_utf8_lossy(&result.stdout);
                assert!(
                    result.status.success() && stdout.contains("1 passed"),
                    "case {i}: {stdout}\n{}", String::from_utf8_lossy(&result.stderr)
                );
            }
            return;
        };
        let (wine, _, heap, committed) = cases[index.parse::<usize>().unwrap()];
        crate::vendor::select_test_rtx(wine);
        // An 8 GiB card normally shares the heap. Retired heaps lose HIGH.
        assert_eq!(heap_class(true), heap.then_some(D3D12_RESIDENCY_PRIORITY_HIGH));
        assert_eq!(heap_class(false), heap.then_some(D3D12_RESIDENCY_PRIORITY_NORMAL));
        assert_eq!(committed_class(), committed.then_some(D3D12_RESIDENCY_PRIORITY_HIGH));
    }

    #[test]
    fn either_switch_leaves_the_title_heap_at_the_default() {
        assert!(title_heap_wanted(true, true));
        assert!(!title_heap_wanted(true, false));
        assert!(!title_heap_wanted(false, true));
    }

    #[test]
    fn committed_priority_tracks_the_sharing_decision_across_budget_changes() {
        for budget in [None, Some(0)] {
            assert!(!prioritize_committed(budget, || panic!("no usable figures")));
        }
        // Automatic sharing stays latched across a dip. Explicit sharing
        // and disabling sharing use the same decision at either budget.
        for budget in [12 << 30, 9953 << 20, 8 << 30, 12 << 30] {
            assert!(prioritize_committed(Some(budget), || false));
            assert!(!prioritize_committed(Some(budget), || true));
        }
    }

    #[test]
    fn failed_queue_wait_keeps_fallback_and_only_deduplicates_success() {
        let mut waited = Vec::new();
        let mut fallback = Vec::new();
        let mut submit = |key, result| wait_once(&mut waited, key, &42, 7, &mut fallback, || result);
        assert_eq!(submit(1, Err(-1)), Err(-1));
        assert_eq!(submit(1, Ok(())), Ok(true));
        assert_eq!(submit(1, Err(-2)), Ok(false));
        assert_eq!(submit(2, Ok(())), Ok(true));
        assert_eq!(waited, [1, 2]);
        assert_eq!(fallback, [(42, 7)]);
    }

    #[test]
    fn inclusive_gate_never_double_charges_the_fallback_to_a_hitch() {
        use std::time::Duration;
        let timing = [const { AtomicU64::new(0) }; 4];
        let mut charges = Vec::new();
        let mut note = |slot, us| charges.push((slot, us));
        record_elapsed(&timing, T_CPU_WAIT_US, Duration::from_micros(5000), &mut note);
        record_elapsed(&timing, T_GATE_US, Duration::from_micros(5200), &mut note);
        record_elapsed(&timing, T_CPU_WAIT_US, Duration::from_micros(300), &mut note);
        assert_eq!(timing[T_GATE_US].load(Ordering::Relaxed), 5200);
        assert_eq!(timing[T_CPU_WAIT_US].load(Ordering::Relaxed), 5300);
        assert_eq!(charges, [(crate::host::HITCH_RESIDENCY, 5000), (crate::host::HITCH_RESIDENCY, 300)]);
    }

    #[test]
    fn spill_recovery_waits_for_headroom_stability_and_respects_cooldown() {
        let budget = 7305u64 << 20;
        let healthy = 6000u64 << 20;
        let tight = budget - (200u64 << 20);
        let over = budget + (257u64 << 20);
        let mut r = SpillRecovery::default();

        // Never fires without a prior over-budget spill.
        assert!(!r.observe(1_000, healthy, budget, 0, false));
        assert!(!r.observe(10_000, healthy, budget, 0, false));

        // Arm on spill.
        assert!(!r.observe(20_000, over, budget, 4, true));
        // Does not fire while pressure level > 1 or headroom < RECOVERY_HEADROOM.
        assert!(!r.observe(21_000, healthy, budget, 2, false));
        assert!(!r.observe(25_000, tight, budget, 0, false));
        // Healthy headroom starts the 2 s stability timer.
        assert!(!r.observe(26_000, healthy, budget, 0, false));
        assert!(!r.observe(27_999, healthy, budget, 0, false));
        // Fires once stable for >= 2 s.
        assert!(r.observe(28_000, healthy, budget, 0, false));
        // Disarmed after firing.
        assert!(!r.observe(40_000, healthy, budget, 0, false));

        // Second spill inside 15 s cooldown waits until cooldown expires.
        assert!(!r.observe(32_000, over, budget, 4, true));
        assert!(!r.observe(33_000, healthy, budget, 0, false));
        assert!(!r.observe(42_999, healthy, budget, 0, false));
        assert!(r.observe(43_000, healthy, budget, 0, false));

        // Near-budget level-3 pressure also arms recovery once cooldown has passed.
        assert!(!r.observe(60_000, tight, budget, 3, false));
        assert!(!r.observe(61_000, healthy, budget, 1, false));
        assert!(r.observe(63_000, healthy, budget, 1, false));
    }
}
