//! Optional WDDM priority hints for idle, individually committed textures.
//! The frame thread is the only writer of device priorities.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::HostTexture;

const IDLE_MS: u64 = 60_000;
const PRESSURE_IDLE_MS: u64 = 25_000;
const SWEEP_MS: u64 = 5_000;
const BATCH: usize = 512;

#[inline]
pub(crate) fn idle_low() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::enabled_by_default("LARP_RESIDENCY_IDLE_LOW"))
}

fn idle_ms_for(tight: bool, figures: impl FnOnce() -> Option<crate::cardmem::Figures>) -> u64 {
    if tight || figures().is_some_and(|f| f.budget != 0 && f.used >= f.target()) {
        PRESSURE_IDLE_MS
    } else {
        IDLE_MS
    }
}

fn active_idle_ms() -> u64 {
    idle_ms_for(crate::cardmem::tight_budget(), crate::cardmem::figures)
}

pub(super) fn eligible(committed: bool, flags: u32, rest: Option<u32>) -> bool {
    committed && flags & 7 == 0 && rest.is_none()
}

static RAISE: Mutex<VecDeque<Weak<HostTexture>>> = Mutex::new(VecDeque::new());
static RAISE_PENDING: AtomicBool = AtomicBool::new(false);
static LOWERED: AtomicU64 = AtomicU64::new(0);
static RAISED: AtomicU64 = AtomicU64::new(0);
static MAX_US: AtomicU64 = AtomicU64::new(0);

pub(crate) fn priority_counts() -> [u64; 3] {
    [
        LOWERED.load(Relaxed),
        RAISED.load(Relaxed),
        MAX_US.load(Relaxed),
    ]
}

// Use the host's coarse clock on recording threads, without the frame bits.
fn now_ms() -> u64 {
    (crate::host::moment() & 0xffff_ffff) * 100
}

impl HostTexture {
    #[inline]
    pub(crate) fn note_drawn(self: &Arc<Self>) {
        if !self.idle_ok || !idle_low() {
            return;
        }
        let now = now_ms();
        if self.drawn.load(Relaxed) < now {
            self.drawn.fetch_max(now, SeqCst);
        }
        if !self.noted.load(Relaxed) {
            self.noted.store(true, Release);
        }
        if self.low.load(SeqCst) && self.low.swap(false, SeqCst) {
            // Never keep an unused texture alive just to restore priority.
            let mut queue = RAISE.lock().unwrap_or_else(|e| e.into_inner());
            queue.push_back(Arc::downgrade(self));
            RAISE_PENDING.store(true, Release);
        }
    }

    fn mark_idle(&self, now: u64, idle_ms: u64) -> bool {
        if !self.idle_ok || !self.noted.load(Acquire) || self.low.load(Relaxed) {
            return false;
        }
        let last = self.drawn.load(SeqCst);
        if now.saturating_sub(last) < idle_ms {
            return false;
        }
        // Close the race with note_drawn: either its stamp is visible on
        // recheck or it observes low and schedules a raise for the next tick.
        self.low.store(true, SeqCst);
        if self.drawn.load(SeqCst) != last {
            self.low.store(false, SeqCst);
            return false;
        }
        true
    }
}

fn set_priority(batch: &[Arc<HostTexture>], priority: D3D12_RESIDENCY_PRIORITY) -> bool {
    let Some(host) = crate::host::host() else {
        return false;
    };
    let Ok(device) = host.device.cast::<ID3D12Device1>() else {
        return false;
    };
    let objects: Result<Vec<_>, _> = batch
        .iter()
        .map(|copy| {
            debug_assert!(copy.idle_ok);
            copy.texture.cast::<ID3D12Pageable>().map(Some)
        })
        .collect();
    let Ok(objects) = objects else { return false };
    let priorities = vec![priority; objects.len()];
    let start = Instant::now();
    // SAFETY: each entry owns a committed allocation, held for the call.
    // The two arrays have matching lengths and contain no null objects.
    let result = unsafe {
        device.SetResidencyPriority(objects.len() as u32, objects.as_ptr(), priorities.as_ptr())
    };
    MAX_US.fetch_max(start.elapsed().as_micros() as u64, Relaxed);
    if let Err(error) = result {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::warn!(%error, "idle texture priority update failed"));
        return false;
    }
    true
}

fn raise_pending() {
    let pending: Vec<_> = {
        let mut queue = RAISE.lock().unwrap_or_else(|e| e.into_inner());
        let count = queue.len().min(BATCH);
        let pending = queue.drain(..count).collect();
        RAISE_PENDING.store(!queue.is_empty(), Release);
        pending
    };
    let raised: Vec<_> = pending.iter().filter_map(Weak::upgrade).collect();
    if raised.is_empty() {
        return;
    }
    if set_priority(&raised, D3D12_RESIDENCY_PRIORITY_NORMAL) {
        RAISED.fetch_add(raised.len() as u64, Relaxed);
    } else {
        let mut queue = RAISE.lock().unwrap_or_else(|e| e.into_inner());
        queue.extend(pending);
        RAISE_PENDING.store(true, Release);
    }
}

fn lower_idle(now: u64) {
    lower_idle_with(now, active_idle_ms());
}

fn lower_idle_with(now: u64, idle_ms: u64) {
    let batch: Vec<_> = {
        // Every object leaves this table before its host copy is taken.
        // Clone only Arcs under the lock. Even QueryInterface runs outside.
        let all = super::textures();
        all.objects
            .iter()
            .filter_map(|&at| {
                let (copy, _) = super::resource(at as crate::object::This).host.made.get()?;
                copy.mark_idle(now, idle_ms).then(|| copy.clone())
            })
            .take(BATCH)
            .collect()
    };
    if batch.is_empty() {
        return;
    }
    if set_priority(&batch, D3D12_RESIDENCY_PRIORITY_LOW) {
        LOWERED.fetch_add(batch.len() as u64, Relaxed);
    } else {
        for copy in batch {
            copy.low.store(false, SeqCst);
        }
    }
}

/// Called when enabled (`LARP_RESIDENCY_IDLE_LOW`, default on). Serialize
/// overlapping frame starts without holding a mutex across a driver call or
/// making a second thread wait.
pub(crate) fn residency_tick() {
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = now_ms();
    if !RAISE_PENDING.load(Acquire) && now.saturating_sub(LAST.load(Relaxed)) < SWEEP_MS {
        return;
    }
    if ACTIVE.swap(true, Acquire) {
        return;
    }
    if RAISE_PENDING.load(Acquire) {
        raise_pending();
    } else if now.saturating_sub(LAST.load(Relaxed)) >= SWEEP_MS {
        LAST.store(now, Relaxed);
        lower_idle(now);
    }
    ACTIVE.store(false, Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_committed_read_only_title_copies_are_eligible() {
        assert!(eligible(true, 0, None));
        assert!(!eligible(false, 0, None));
        for flags in 1..=7 {
            assert!(!eligible(true, flags, None));
        }
        assert!(!eligible(true, 0, Some(0)));
    }

    #[test]
    fn default_on_and_off_words_follow_switch_policy() {
        crate::perf_flags::check_default_on(
            "resource::idle::tests::default_on_and_off_words_follow_switch_policy",
            ["LARP_RESIDENCY_IDLE_LOW"],
            || [idle_low()],
        );
    }

    #[test]
    fn opt_out_skips_stamps() {
        if crate::descriptor::stage::run_isolated_with(
            "resource::idle::tests::opt_out_skips_stamps",
            |cmd| {
                cmd.env("LARP_RESIDENCY_IDLE_LOW", "0");
            },
        ) {
            return;
        }
        assert!(!idle_low());
        let memory = Box::new([0u8; 256]);
        let owner = super::super::placed_unmap_tests::anchor(memory.as_ptr() as u64);
        let copy = super::super::host_copy(owner.get()).unwrap();
        assert!(copy.idle_ok);
        copy.note_drawn();
        assert!(!copy.noted.load(Relaxed));
        assert_eq!(copy.drawn.load(Relaxed), 0);
        assert_eq!(priority_counts(), [0; 3]);
    }

    #[test]
    fn pressure_window_activates_on_tight_budget_or_target_usage() {
        use crate::cardmem::Figures;

        const GIB: u64 = 1 << 30;
        assert_eq!(
            idle_ms_for(true, || panic!("tight budget already selects pressure window")),
            PRESSURE_IDLE_MS,
        );
        assert_eq!(idle_ms_for(false, || None), IDLE_MS);
        let zero_budget = Figures { budget: 0, system: 0, used: 16 * GIB };
        assert_eq!(idle_ms_for(false, || Some(zero_budget)), IDLE_MS);

        let roomy = Figures { budget: 16 * GIB, system: 16 * GIB, used: 0 };
        let target = roomy.target();
        assert_eq!(
            idle_ms_for(false, || Some(Figures { used: target - 1, ..roomy })),
            IDLE_MS,
        );
        assert_eq!(
            idle_ms_for(false, || Some(Figures { used: target, ..roomy })),
            PRESSURE_IDLE_MS,
        );
        assert_eq!(
            idle_ms_for(false, || Some(Figures { used: roomy.budget, ..roomy })),
            PRESSURE_IDLE_MS,
        );
    }

    #[test]
    fn default_on_lowers_across_calm_and_pressure_windows_and_raises_on_next_draw() {
        if crate::descriptor::stage::run_isolated_with(
            "resource::idle::tests::default_on_lowers_across_calm_and_pressure_windows_and_raises_on_next_draw",
            |cmd| {
                cmd.env_remove("LARP_RESIDENCY_IDLE_LOW");
            },
        ) {
            return;
        }
        assert!(idle_low());
        let memory = Box::new([0u8; 256]);
        let at = memory.as_ptr() as u64;
        let owner = super::super::placed_unmap_tests::anchor(at);
        let copy = super::super::host_copy(owner.get()).unwrap();
        assert!(copy.idle_ok);
        let placed =
            super::super::texture_at_table(at, &super::super::placed_unmap_tests::DESC).unwrap();
        let synthetic = super::super::host_copy(placed.get().unwrap()).unwrap();
        assert!(!synthetic.idle_ok);
        synthetic.note_drawn();
        assert!(!synthetic.noted.load(Relaxed));
        lower_idle_with(IDLE_MS, IDLE_MS);
        assert!(!copy.low.load(Relaxed));
        copy.note_drawn();
        let last = copy.drawn.load(Relaxed);
        lower_idle_with(last + IDLE_MS - 1, IDLE_MS);
        assert!(!copy.low.load(Relaxed));
        lower_idle_with(last + IDLE_MS, IDLE_MS);
        assert!(copy.low.load(Relaxed));
        lower_idle_with(last + IDLE_MS, IDLE_MS);
        assert_eq!(LOWERED.load(Relaxed), 1);
        copy.note_drawn();
        copy.note_drawn();
        assert!(RAISE_PENDING.load(Acquire));
        assert!(!copy.low.load(Relaxed));
        residency_tick();
        assert!(!RAISE_PENDING.load(Acquire));
        assert_eq!(RAISED.load(Relaxed), 1);

        let last = copy.drawn.load(Relaxed);
        lower_idle_with(last + PRESSURE_IDLE_MS - 1, PRESSURE_IDLE_MS);
        assert!(!copy.low.load(Relaxed));
        lower_idle_with(last + PRESSURE_IDLE_MS, PRESSURE_IDLE_MS);
        assert!(copy.low.load(Relaxed));
        assert_eq!(LOWERED.load(Relaxed), 2);
        copy.note_drawn();
        residency_tick();
        assert!(!RAISE_PENDING.load(Acquire));
        assert_eq!(RAISED.load(Relaxed), 2);
    }

    #[test]
    fn tight_budget_sweep_uses_pressure_window() {
        if crate::descriptor::stage::run_isolated_with(
            "resource::idle::tests::tight_budget_sweep_uses_pressure_window",
            |cmd| {
                cmd.env_remove("LARP_RESIDENCY_IDLE_LOW");
            },
        ) {
            return;
        }
        crate::cardmem::ask(Some(7 << 30));
        let memory = Box::new([0u8; 256]);
        let owner = super::super::placed_unmap_tests::anchor(memory.as_ptr() as u64);
        let copy = super::super::host_copy(owner.get()).unwrap();
        if crate::cardmem::figures().is_none_or(|f| f.budget == 0) {
            return;
        }
        assert!(crate::cardmem::tight_budget());
        assert_eq!(active_idle_ms(), PRESSURE_IDLE_MS);
        copy.note_drawn();
        let last = copy.drawn.load(Relaxed);
        lower_idle(last + PRESSURE_IDLE_MS - 1);
        assert!(!copy.low.load(Relaxed));
        lower_idle(last + PRESSURE_IDLE_MS);
        assert!(copy.low.load(Relaxed));
    }
}
