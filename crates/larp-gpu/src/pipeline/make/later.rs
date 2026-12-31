//! A second chance for the previously drawn pipelines the start left out
//! because Windows was short of memory.
//!
//! At the start a pipeline drawn in an earlier session is loaded into memory
//! only above a reserve ([`super::PRELOAD_DRAWN_FLOOR_BYTES`]). Below it all
//! that follow stayed out for the run, and each cost a wait at its first draw:
//! 11,168 pipelines, and freezes of 0.6 to 2.2 s, on a PC with 32 GB of RAM
//! and a small page file. They are noted here and made in play, a few at a
//! time and only while no other pipeline is wanted.
//!
//! The reserve in play is smaller than the start's 2 GiB floor because the
//! game's own large allocations are over and a pipeline drawn before takes this
//! memory at its first draw anyway, some 30 KB. It stays at 1.5 GiB instead of
//! 1 GiB to leave extra margin against running low on commit headroom, pausing
//! below 1.5 GiB and resuming only once both commit headroom and available RAM
//! reach 1.75 GiB.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use super::{NOT_QUEUED, PEAK, Pending, QUEUE, QUEUED, TIER_DRAWN, WAITING, WORKERS, Work, headroom};

/// Minimum headroom to queue or keep a deferred pipeline.
const FLOOR: u64 = 1536 << 20;
/// Require a margin before queuing again after a pause.
const RESUME: u64 = FLOOR + (256 << 20);
/// At most so many are queued at once, every time the queue is found empty
/// (four times a second). Fewer than show the banner.
const BATCH: usize = 8;
/// Workers also take the list lock on completion. Bound the time spent
/// skipping dead or already requested pipelines even when no batch fills.
const SCAN_LIMIT: usize = 64;

/// The world takes its own memory first: they begin so long after the title's
/// render phases were built.
const AFTER_PHASES: Duration = Duration::from_secs(20);
static PHASES_BUILT: OnceLock<Instant> = OnceLock::new();

pub(super) fn phases_built() {
    PHASES_BUILT.get_or_init(Instant::now);
}

/// [`Pending::later`]: made or skipped as any other,
pub(super) const NO: u8 = 0;
/// left out at the start and not noted yet,
const LEFT_OUT: u8 = 1;
/// queued from here,
const AGAIN: u8 = 2;
/// or refused by a worker during a deferred retry; pause until RESUME on re-note.
const PAUSED_OUT: u8 = 3;

static MADE: AtomicU64 = AtomicU64::new(0);

/// `LARP_PRELOAD_LATER=0`: what the start left out stays out.
fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var("LARP_PRELOAD_LATER").is_ok_and(|v| larp_core::switch::is_off(Some(&v))))
}

fn free() -> Option<u64> {
    headroom::sample(headroom::MAX_AGE).map(|(commit, ram, _)| commit.min(ram))
}

/// Whether `p` was queued from here, and then whether it is to stay in memory.
pub(super) fn keeps(p: &Pending) -> Option<bool> {
    (p.later.load(Ordering::Relaxed) == AGAIN).then(|| free().is_some_and(|free| free >= FLOOR))
}

/// Memory did not allow to keep `p`.
pub(super) fn left_out(p: &Pending) {
    if p.preload_tier() == TIER_DRAWN && super::drawn_preload_floor().is_some() && enabled() {
        if p.later.compare_exchange(AGAIN, PAUSED_OUT, Ordering::Relaxed, Ordering::Relaxed).is_err() {
            let _ = p.later.compare_exchange(NO, LEFT_OUT, Ordering::Relaxed, Ordering::Relaxed);
        }
    }
}

struct Later {
    list: VecDeque<Weak<Pending>>,
    paused: bool,
    /// The start of the work was logged.
    told: bool,
}

impl Later {
    const fn new() -> Self {
        Self { list: VecDeque::new(), paused: false, told: false }
    }

    /// The next ones to queue with `free` bytes of memory, none while paused.
    fn next(&mut self, free: Option<u64>) -> Vec<Arc<Pending>> {
        let needed = if self.paused { RESUME } else { FLOOR };
        self.paused = free.is_none_or(|free| free < needed);
        let mut batch = Vec::new();
        for _ in 0..SCAN_LIMIT {
            if self.paused || batch.len() == BATCH {
                break;
            }
            let Some(p) = self.list.pop_front() else { break };
            batch.extend(p.upgrade().filter(|p| wanted(p)));
        }
        batch
    }

    fn note_state(&mut self, p: &Arc<Pending>, state: u8) {
        match state {
            LEFT_OUT if wanted(p) => self.list.push_back(Arc::downgrade(p)),
            PAUSED_OUT => {
                self.paused = true;
                if wanted(p) {
                    self.list.push_back(Arc::downgrade(p));
                }
            }
            _ => {}
        }
    }
}

static LATER: Mutex<Later> = Mutex::new(Later::new());

/// Nothing has drawn with it or made it since.
fn wanted(p: &Pending) -> bool {
    p.asked.load(Ordering::Relaxed) == u64::MAX && p.made.get().is_none()
}

/// A worker is through with `p`.
pub(super) fn note(p: &Arc<Pending>) {
    match p.later.swap(NO, Ordering::Relaxed) {
        LEFT_OUT if wanted(p) => LATER.lock().unwrap_or_else(|e| e.into_inner()).note_state(p, LEFT_OUT),
        PAUSED_OUT => LATER.lock().unwrap_or_else(|e| e.into_inner()).note_state(p, PAUSED_OUT),
        AGAIN if p.made.get().is_some() => {
            MADE.fetch_add(1, Ordering::Relaxed);
        }
        _ => {}
    }
}

/// Marks a released pipeline to be made again. A draw that asks at the same
/// moment is served first: both go through the queue's lock.
fn again(p: &Arc<Pending>) -> bool {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if p.queue_state.load(Ordering::Relaxed) != NOT_QUEUED || !wanted(p) {
        return false;
    }
    p.later.store(AGAIN, Ordering::Relaxed);
    p.warmed.store(false, Ordering::Relaxed);
    if queue.push(p, QUEUED) == Some(true) {
        PEAK.fetch_max(WAITING.fetch_add(1, Ordering::Relaxed) + 1, Ordering::Relaxed);
    }
    Work::Any.signal().notify_one();
    true
}

/// Called while the queue is empty and the start is over.
pub(super) fn tick() {
    if WORKERS.load(Ordering::Relaxed) == 0 || PHASES_BUILT.get().is_none_or(|at| at.elapsed() < AFTER_PHASES) {
        return;
    }
    let (batch, left, first) = {
        let mut later = LATER.lock().unwrap_or_else(|e| e.into_inner());
        if later.list.is_empty() {
            return;
        }
        let batch = later.next(free());
        let first = !batch.is_empty() && !std::mem::replace(&mut later.told, true);
        (batch, later.list.len(), first)
    };
    if first {
        tracing::info!(left = left + batch.len(), "pipelines: those the start left out for want of memory are made now (LARP_PRELOAD_LATER)");
    }
    let last = left == 0 && !batch.is_empty();
    batch.iter().for_each(|p| {
        again(p);
    });
    if last {
        tracing::info!(made = MADE.load(Ordering::Relaxed), "pipelines: the last of those left out at the start are queued");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain_pending() -> Arc<Pending> {
        Arc::new(Pending::new(Vec::new(), None))
    }

    fn drawn() -> Arc<Pending> {
        let p = plain_pending();
        p.preload_tier.store(TIER_DRAWN, Ordering::Relaxed);
        p
    }

    #[test]
    fn they_wait_for_memory_and_pause_with_a_margin() {
        let all: Vec<_> = (0..20).map(|_| drawn()).collect();
        let mut later = Later::new();
        later.list.extend(all.iter().map(Arc::downgrade));
        assert!(later.next(None).is_empty(), "Windows does not say");
        assert!(later.next(Some(RESUME - 1)).is_empty(), "paused until there is a margin");
        assert_eq!(later.next(Some(RESUME)).len(), BATCH);
        assert_eq!(later.next(Some(FLOOR)).len(), BATCH, "goes on down to the floor");
        assert!(later.next(Some(FLOOR - 1)).is_empty());
        assert!(later.next(Some(FLOOR)).is_empty());
        assert_eq!(later.next(Some(RESUME)).len(), 20 - 2 * BATCH);
        assert!(later.list.is_empty() && later.next(Some(u64::MAX)).is_empty());
    }

    #[test]
    fn deferred_pipelines_pause_below_one_and_a_half_gib_and_resume_with_256_mib_to_spare() {
        let floor = 1536 << 20;
        let resume = 1792 << 20;
        let p = drawn();
        let mut later = Later::new();
        later.list.push_back(Arc::downgrade(&p));

        for free in [floor - 1, floor, floor + (128 << 20), resume - 1] {
            assert!(later.next(Some(free)).is_empty(), "{free} bytes free");
        }
        let batch = later.next(Some(resume));
        assert!(matches!(batch.as_slice(), [only] if Arc::ptr_eq(only, &p)));
    }

    #[test]
    fn what_a_draw_asked_for_or_is_gone_is_passed_over() {
        let (asked, gone, kept) = (drawn(), drawn(), drawn());
        let mut later = Later::new();
        later.list.extend([&asked, &gone, &kept].map(Arc::downgrade));
        asked.asked.store(7, Ordering::Relaxed);
        drop(gone);
        let batch = later.next(Some(u64::MAX));
        assert!(matches!(batch.as_slice(), [only] if Arc::ptr_eq(only, &kept)));
    }

    #[test]
    fn a_dead_prefix_is_removed_over_successive_ticks() {
        let kept = drawn();
        let mut later = Later::new();
        later.list.resize_with(SCAN_LIMIT + 1, Weak::new);
        later.list.push_back(Arc::downgrade(&kept));

        assert!(later.next(Some(FLOOR)).is_empty());
        assert_eq!(later.list.len(), 2);
        assert!(later.next(None).is_empty());
        assert_eq!(later.list.len(), 2);
        let batch = later.next(Some(RESUME));
        assert!(matches!(batch.as_slice(), [only] if Arc::ptr_eq(only, &kept)));
        assert!(later.list.is_empty());
    }

    #[test]
    fn live_and_already_requested_entries_count_towards_the_same_limit() {
        let (first, asked, second, third) = (drawn(), drawn(), drawn(), drawn());
        asked.asked.store(7, Ordering::Relaxed);
        let mut later = Later::new();
        later.list.push_back(Arc::downgrade(&first));
        later.list.resize(SCAN_LIMIT, Arc::downgrade(&asked));
        later.list.extend([&second, &third].map(Arc::downgrade));

        let batch = later.next(Some(FLOOR));
        assert!(matches!(batch.as_slice(), [only] if Arc::ptr_eq(only, &first)));
        let batch = later.next(Some(FLOOR));
        assert!(matches!(batch.as_slice(), [a, b] if Arc::ptr_eq(a, &second) && Arc::ptr_eq(b, &third)));
    }

    #[test]
    fn only_previously_drawn_ones_come_again() {
        let p = drawn();
        assert_eq!(keeps(&p), None, "the start's rule");
        left_out(&p);
        assert_eq!(p.later.load(Ordering::Relaxed), LEFT_OUT);
        p.later.store(AGAIN, Ordering::Relaxed);
        assert!(keeps(&p).is_some());
        let unseen = plain_pending();
        unseen.preload_tier.store(super::super::TIER_NO_DEPTH_SHADOW, Ordering::Relaxed);
        left_out(&unseen);
        assert_eq!(unseen.later.load(Ordering::Relaxed), NO);
    }

    #[test]
    fn worker_refusal_pauses_deferred_retries_until_resume() {
        let p = drawn();
        p.later.store(AGAIN, Ordering::Relaxed);
        left_out(&p);
        assert_eq!(p.later.load(Ordering::Relaxed), PAUSED_OUT);
        // A second refusal before note() runs (e.g. from a racing worker) must keep PAUSED_OUT.
        left_out(&p);
        assert_eq!(p.later.load(Ordering::Relaxed), PAUSED_OUT);

        let mut later = Later::new();
        later.note_state(&p, p.later.swap(NO, Ordering::Relaxed));
        assert!(later.paused);
        assert!(later.next(Some(FLOOR)).is_empty());
        assert!(later.next(Some(FLOOR + (128 << 20))).is_empty());
        let batch = later.next(Some(RESUME));
        assert!(matches!(batch.as_slice(), [only] if Arc::ptr_eq(only, &p)));
        assert!(!later.paused);
    }

    #[test]
    fn startup_omission_stays_unpaused_and_starts_at_floor() {
        let p = drawn();
        left_out(&p);
        assert_eq!(p.later.load(Ordering::Relaxed), LEFT_OUT);

        let mut later = Later::new();
        later.note_state(&p, p.later.swap(NO, Ordering::Relaxed));
        assert!(!later.paused);
        let batch = later.next(Some(FLOOR));
        assert!(matches!(batch.as_slice(), [only] if Arc::ptr_eq(only, &p)));
    }

    #[test]
    fn simultaneous_draw_skips_requeue_on_worker_refusal_while_pausing_background() {
        let p = drawn();
        p.later.store(AGAIN, Ordering::Relaxed);
        left_out(&p);
        assert_eq!(p.later.load(Ordering::Relaxed), PAUSED_OUT);
        // A second refusal before note() runs (e.g. from a racing worker) must keep PAUSED_OUT.
        left_out(&p);
        assert_eq!(p.later.load(Ordering::Relaxed), PAUSED_OUT);

        // Concurrent real draw claims the pipeline before the worker finishes noting it.
        p.asked.store(42, Ordering::Relaxed);
        let mut later = Later::new();
        later.note_state(&p, p.later.swap(NO, Ordering::Relaxed));
        assert!(later.paused);
        assert!(later.list.is_empty());
        assert!(later.next(Some(RESUME)).is_empty());
    }
}
