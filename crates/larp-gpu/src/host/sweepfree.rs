use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{
    AtomicBool,
    Ordering::{Acquire, Release},
};
use std::sync::{Arc, Mutex, OnceLock};

use super::Retired;

pub(super) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED
        .get_or_init(|| !std::env::var("LARP_SWEEP").is_ok_and(|v| matches!(v.trim(), "0" | "off")))
}

const CALM_LAG: u64 = 64;
const PRESSURE_LAG: u64 = 4;
const OVER_BUDGET_LAG: u64 = 2;

fn parse_lag_override(value: Option<&str>) -> Option<u64> {
    value.and_then(|v| v.trim().parse().ok())
}

fn explicit_lag() -> Option<u64> {
    static LAG: OnceLock<Option<u64>> = OnceLock::new();
    *LAG.get_or_init(|| {
        let raw = std::env::var("LARP_BURY_LAG").ok();
        parse_lag_override(raw.as_deref())
    })
}

fn effective_lag(
    explicit_override: Option<u64>,
    figures: Option<crate::cardmem::Figures>,
    tight: bool,
) -> u64 {
    if let Some(n) = explicit_override {
        return n;
    }
    if let Some(f) = crate::cardmem::pressure_figures(figures) {
        if f.over_budget() {
            return OVER_BUDGET_LAG;
        }
        if f.used >= f.target() {
            return PRESSURE_LAG;
        }
    }
    if tight {
        return PRESSURE_LAG;
    }
    CALM_LAG
}

fn lag() -> u64 {
    let explicit = explicit_lag();
    if let Some(n) = explicit {
        return n;
    }
    effective_lag(
        None,
        crate::cardmem::figures(),
        crate::cardmem::tight_budget(),
    )
}

thread_local! {
    static SWEEP_RETIRED: RefCell<Option<Vec<Retired>>> = const { RefCell::new(None) };
}

struct Deferred {
    /// Wait for this submission, including its copy-back, to finish.
    tag: u64,
    objects: Vec<Retired>,
}
static PENDING: Mutex<VecDeque<Deferred>> = Mutex::new(VecDeque::new());
static HAS_PENDING: AtomicBool = AtomicBool::new(false);

/// Capture retirements from this thread's sweep before the normal
/// retirement path can drop them or hand them to the reaper.
pub(super) fn capture<T: 'static>(object: T) -> Option<T> {
    let mut object = Some(object);
    let _ = SWEEP_RETIRED.try_with(|retired| {
        if let Some(retired) = retired.borrow_mut().as_mut() {
            retired.push(Retired(Box::new(
                object.take().expect("the object being retired"),
            )));
        }
    });
    object
}

impl super::Host {
    /// All the sweep's shadows wait for the same tag. Keep their existing
    /// vector as one captured object. Like individual shadows, it drops at
    /// burial and never enters the raw D3D12 resource reaper.
    pub(crate) fn retire_idle_shadows(shadows: Vec<Arc<crate::shadow::Shadow>>) {
        retire_idle_batch(shadows, super::retire);
    }
}

fn retire_idle_batch<T: Send + Sync + 'static>(shadows: Vec<Arc<T>>, retire: impl FnMut(Arc<T>)) {
    // Outside a captured sweep, preserve each object's normal fence check,
    // retirement count and target-view invalidation.
    if let Some(shadows) = capture(shadows) {
        shadows.into_iter().for_each(retire);
    }
}

enum DueBatches {
    None,
    One(Vec<Retired>),
    Many(Vec<Deferred>),
}

/// Enqueues newly swept objects behind `started + lag` and clamps older
/// pending batches when pressure shortens the lag horizon.
fn enqueue_or_tighten(
    pending: &Mutex<VecDeque<Deferred>>,
    has_pending: &AtomicBool,
    started: u64,
    lag: u64,
    objects: Vec<Retired>,
) {
    if objects.is_empty() && (!has_pending.load(Acquire) || lag >= CALM_LAG) {
        return;
    }
    let tag = started.saturating_add(lag);
    let mut guard = pending.lock().unwrap_or_else(|e| e.into_inner());
    for batch in guard.iter_mut() {
        batch.tag = batch.tag.min(tag);
    }
    if !objects.is_empty() {
        guard.push_back(Deferred { tag, objects });
    }
    has_pending.store(!guard.is_empty(), Release);
}

fn take_due(pending: &mut VecDeque<Deferred>, finished: u64) -> DueBatches {
    let due_total = pending.iter().filter(|batch| batch.tag <= finished).count();
    if due_total == 0 {
        return DueBatches::None;
    }
    if due_total == 1 {
        let idx = pending
            .iter()
            .position(|batch| batch.tag <= finished)
            .expect("a finished batch");
        let batch = pending.remove(idx).expect("indexed batch");
        return DueBatches::One(batch.objects);
    }
    let prefix = pending
        .iter()
        .take_while(|batch| batch.tag <= finished)
        .count();
    if prefix == due_total {
        return DueBatches::Many(pending.drain(..prefix).collect());
    }
    let mut due = Vec::with_capacity(due_total);
    let mut i = 0;
    while i < pending.len() {
        if pending[i].tag <= finished {
            due.push(pending.remove(i).expect("ready batch"));
        } else {
            i += 1;
        }
    }
    DueBatches::Many(due)
}

fn bury_from(pending: &Mutex<VecDeque<Deferred>>, has_pending: &AtomicBool, finished: u64) {
    if !has_pending.load(Acquire) {
        return;
    }
    let due = {
        let mut guard = pending.lock().unwrap_or_else(|e| e.into_inner());
        let due = take_due(&mut guard, finished);
        has_pending.store(!guard.is_empty(), Release);
        due
    };
    match due {
        DueBatches::None => {}
        DueBatches::One(objects) => super::drop_retired(objects),
        DueBatches::Many(batches) => {
            super::drop_retired(batches.into_iter().flat_map(|batch| batch.objects))
        }
    }
}

/// Runs under the submission lock. The sweep's own idle and reference
/// checks still apply. After unlinking the objects, keep them alive behind
/// the current flights and the extra submission lag.
pub(super) fn sweep() {
    SWEEP_RETIRED.with(|retired| *retired.borrow_mut() = Some(Vec::new()));
    super::sweep();
    let objects =
        SWEEP_RETIRED.with(|retired| retired.borrow_mut().take().expect("the sweep's objects"));
    if objects.is_empty() && !HAS_PENDING.load(Acquire) {
        return;
    }
    enqueue_or_tighten(&PENDING, &HAS_PENDING, super::started(), lag(), objects);
}

/// Take fence-complete batches under the lock and release them outside it.
pub(super) fn bury(finished: u64) {
    bury_from(&PENDING, &HAS_PENDING, finished);
}

#[cfg(test)]
mod idle_sweep_tests {
    use super::*;
    use crate::cardmem::Figures;

    fn card_figures(budget: u64, used: u64) -> Figures {
        Figures {
            budget,
            system: budget,
            used,
        }
    }

    fn retired_token() -> (Retired, std::sync::Weak<u32>) {
        let strong = Arc::new(7u32);
        let weak = Arc::downgrade(&strong);
        (Retired(Box::new(strong)), weak)
    }

    #[test]
    fn one_capture_keeps_every_window_alive_until_burial() {
        let windows = vec![Arc::new(1), Arc::new(2)];
        let weak: Vec<_> = windows.iter().map(Arc::downgrade).collect();
        SWEEP_RETIRED.with(|slot| {
            assert!(slot.replace(Some(Vec::new())).is_none());
            retire_idle_batch(windows, |_| panic!("bypassed sweep capture"));
            let captured = slot.take().unwrap();
            assert_eq!(captured.len(), 1);
            assert!(weak.iter().all(|w| w.strong_count() == 1));
            drop(captured);
            assert!(weak.iter().all(|w| w.strong_count() == 0));
        });
    }

    #[test]
    fn uncaptured_sweep_retires_each_window_normally() {
        let mut retired = Vec::new();
        retire_idle_batch(vec![Arc::new(1), Arc::new(2)], |window| retired.push(*window));
        assert_eq!(retired, [1, 2]);
    }

    #[test]
    fn parse_lag_override_accepts_trimmed_integers_and_ignores_invalid() {
        assert_eq!(parse_lag_override(None), None);
        assert_eq!(parse_lag_override(Some("")), None);
        assert_eq!(parse_lag_override(Some("auto")), None);
        assert_eq!(parse_lag_override(Some("-1")), None);
        assert_eq!(parse_lag_override(Some("0")), Some(0));
        assert_eq!(parse_lag_override(Some(" 16 ")), Some(16));
        assert_eq!(parse_lag_override(Some("128\n")), Some(128));
    }

    #[test]
    fn effective_lag_always_respects_explicit_env_override() {
        let budget = 12 << 30;
        let calm = Some(card_figures(budget, 4 << 30));
        let target = calm.unwrap().target();
        let over_target = Some(card_figures(budget, target));
        let over_budget = Some(card_figures(budget, budget + 1));

        for explicit in [0, 1, 8, 64, 128] {
            for figures in [None, calm, over_target, over_budget] {
                for tight in [false, true] {
                    assert_eq!(effective_lag(Some(explicit), figures, tight), explicit);
                }
            }
        }
    }

    #[test]
    fn effective_lag_preserves_calm_headroom_and_ignores_zero_dxgi_budget() {
        let budget = 16 << 30;
        let base = card_figures(budget, 0);
        let target = base.target();

        assert_eq!(effective_lag(None, None, false), 64);
        assert_eq!(effective_lag(None, Some(card_figures(0, 8 << 30)), false), 64);
        assert_eq!(effective_lag(None, Some(card_figures(budget, 0)), false), 64);
        assert_eq!(effective_lag(None, Some(card_figures(budget, target - 1)), false), 64);
    }

    #[test]
    fn effective_lag_shortens_to_four_when_tight_or_at_and_above_target() {
        let budget = 12 << 30;
        let base = card_figures(budget, 0);
        let target = base.target();

        // Tight budgets use 4 even below target or without valid DXGI figures.
        assert_eq!(effective_lag(None, None, true), 4);
        assert_eq!(effective_lag(None, Some(card_figures(0, 8 << 30)), true), 4);
        assert_eq!(effective_lag(None, Some(card_figures(budget, target - 1)), true), 4);

        // Reaching or exceeding target (up to budget) uses 4 on any card.
        for used in [target, target + 1, budget] {
            assert_eq!(effective_lag(None, Some(card_figures(budget, used)), false), 4);
            assert_eq!(effective_lag(None, Some(card_figures(budget, used)), true), 4);
        }
    }

    #[test]
    fn effective_lag_shortens_to_two_when_over_budget() {
        let budget = 8 << 30;
        for used in [budget + 1, budget + (256 << 20)] {
            assert_eq!(effective_lag(None, Some(card_figures(budget, used)), false), 2);
            assert_eq!(effective_lag(None, Some(card_figures(budget, used)), true), 2);
        }
    }

    #[test]
    fn burial_queue_drains_in_order_and_tightens_calm_batches_under_pressure() {
        let pending = Mutex::new(VecDeque::new());
        let has_pending = AtomicBool::new(false);

        // Sweep 1 during calm headroom at started = 10 -> tag = 74.
        let (tok1, weak1) = retired_token();
        enqueue_or_tighten(&pending, &has_pending, 10, 64, vec![tok1]);
        assert!(has_pending.load(Acquire));
        bury_from(&pending, &has_pending, 13);
        assert_eq!(weak1.strong_count(), 1);

        // Empty sweep at started = 12 when VRAM hits target (lag = 4) tightens tag 74 -> 16.
        enqueue_or_tighten(&pending, &has_pending, 12, 4, Vec::new());
        bury_from(&pending, &has_pending, 15);
        assert_eq!(weak1.strong_count(), 1);

        // Sweep 2 at started = 13 when over budget (lag = 2) tightens tag 16 -> 15 and adds tok2 at 15.
        let (tok2, weak2) = retired_token();
        enqueue_or_tighten(&pending, &has_pending, 13, 2, vec![tok2]);

        // Sweep 3 after recovery to calm headroom at started = 14 -> tag = 78 (does not lengthen 15).
        let (tok3, weak3) = retired_token();
        enqueue_or_tighten(&pending, &has_pending, 14, 64, vec![tok3]);

        bury_from(&pending, &has_pending, 14);
        assert_eq!(weak1.strong_count(), 1);
        assert_eq!(weak2.strong_count(), 1);
        assert_eq!(weak3.strong_count(), 1);

        // At finished = 15, both pressure-clamped batches bury while calm batch 3 stays pending.
        bury_from(&pending, &has_pending, 15);
        assert_eq!(weak1.strong_count(), 0);
        assert_eq!(weak2.strong_count(), 0);
        assert_eq!(weak3.strong_count(), 1);
        assert!(has_pending.load(Acquire));

        bury_from(&pending, &has_pending, 77);
        assert_eq!(weak3.strong_count(), 1);
        bury_from(&pending, &has_pending, 78);
        assert_eq!(weak3.strong_count(), 0);
        assert!(!has_pending.load(Acquire));
    }

    #[test]
    fn take_due_drains_non_monotonic_tags_without_blocking_behind_front_batch() {
        let (tok_late, weak_late) = retired_token();
        let (tok_fast_a, weak_fast_a) = retired_token();
        let (tok_mid, weak_mid) = retired_token();
        let (tok_fast_b, weak_fast_b) = retired_token();

        let pending = Mutex::new(VecDeque::from([
            Deferred { tag: 80, objects: vec![tok_late] },
            Deferred { tag: 14, objects: vec![tok_fast_a] },
            Deferred { tag: 20, objects: vec![tok_mid] },
            Deferred { tag: 16, objects: vec![tok_fast_b] },
        ]));
        let has_pending = AtomicBool::new(true);

        // Single out-of-order batch ready behind tag 80.
        bury_from(&pending, &has_pending, 14);
        assert_eq!(weak_fast_a.strong_count(), 0);
        assert_eq!(weak_late.strong_count(), 1);
        assert_eq!(weak_mid.strong_count(), 1);
        assert_eq!(weak_fast_b.strong_count(), 1);
        assert!(has_pending.load(Acquire));

        // Multiple non-prefix batches ready behind tag 80.
        bury_from(&pending, &has_pending, 20);
        assert_eq!(weak_fast_b.strong_count(), 0);
        assert_eq!(weak_mid.strong_count(), 0);
        assert_eq!(weak_late.strong_count(), 1);
        assert!(has_pending.load(Acquire));

        // Final front batch finishes.
        bury_from(&pending, &has_pending, 80);
        assert_eq!(weak_late.strong_count(), 0);
        assert!(!has_pending.load(Acquire));
    }
}
