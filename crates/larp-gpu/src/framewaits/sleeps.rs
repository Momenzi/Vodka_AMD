// VODKA Continued, 2026-12-29. Shared from Normal's framewaits.rs (Antigravity base ce75e9b6).
//! Per-caller Sleep diagnostics. Only enabled callers enter this module.
use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// The places in the title that call `Sleep`, at most, and one more that
/// sums the calls of any further place (its `at` stays 0).
const PLACES: usize = 256;

/// A place in the title that calls `Sleep` (its offset in the title's
/// image plus one; 0: none yet), and since the last report: its calls,
/// their nanoseconds asleep, the nanoseconds between one call's return
/// and the next from the same place where that was a loop ([`LOOP_GAP`]),
/// and the most milliseconds it asked for.
struct Place {
    at: AtomicUsize,
    sums: Mutex<[u64; 4]>,
}

impl Place {
    const fn new() -> Self {
        Self {
            at: AtomicUsize::new(0),
            sums: Mutex::new([0; 4]),
        }
    }

    fn add(&self, ms: u32, elapsed: Duration, gap: Duration) {
        // Publish a complete sample so a concurrent report cannot split its count and duration.
        // Never hold a lock while sleeping or logging.
        let mut sums = self.sums.lock().unwrap_or_else(|e| e.into_inner());
        sums[0] += 1;
        sums[1] += elapsed.as_nanos() as u64;
        sums[2] += gap.as_nanos() as u64;
        sums[3] = sums[3].max(u64::from(ms));
    }

    fn take(&self) -> Option<(usize, [u64; 4])> {
        let mut sums = self.sums.lock().unwrap_or_else(|e| e.into_inner());
        (sums[0] > 0).then(|| (self.at.load(Relaxed), std::mem::take(&mut *sums)))
    }
}

type Places = [Place; PLACES + 1];
static SLEEPS: Places = [const { Place::new() }; PLACES + 1];

/// The sums of the place `key`, which takes a free one the first time.
fn place(places: &Places, key: usize) -> &Place {
    for place in &places[..PLACES] {
        let at = match place.at.load(Relaxed) {
            0 => place
                .at
                .compare_exchange(0, key, Relaxed, Relaxed)
                .err()
                .unwrap_or(key),
            at => at,
        };
        if at == key {
            return place;
        }
    }
    &places[PLACES]
}

/// Two `Sleep` calls from one place on one thread are passes of one loop
/// when the second comes this soon after the first returned: the title's
/// polls test a word and sleep again.
const LOOP_GAP: Duration = Duration::from_micros(100);

thread_local! {
    /// This thread's last `Sleep` counted: the place, and when it returned.
    static LAST_SLEEP: Cell<Option<(usize, Instant)>> = const { Cell::new(None) };
}

fn loop_gap(last: Option<(usize, Instant)>, key: usize, began: Instant) -> Duration {
    last.filter(|(previous, _)| *previous == key)
        .map(|(_, returned)| began.saturating_duration_since(returned))
        .filter(|gap| *gap < LOOP_GAP)
        .unwrap_or_default()
}

pub(super) fn record(at: usize, ms: u32, sleep: impl FnOnce()) {
    let key = at.saturating_add(1);
    let bucket = place(&SLEEPS, key);
    let began = Instant::now();
    let gap = loop_gap(LAST_SLEEP.get(), key, began);
    sleep();
    let returned = Instant::now();
    bucket.add(ms, returned.duration_since(began), gap);
    LAST_SLEEP.set(Some((key, returned)));
}

/// The report's line for the title's `Sleep` calls.
pub(super) fn report(frames: f64) {
    let mut places: Vec<_> = SLEEPS.iter().filter_map(Place::take).collect();
    if places.is_empty() {
        return;
    }
    places.sort_by_key(|p| std::cmp::Reverse(p.1[1] + p.1[2]));
    let ms = |ns: u64| ns as f64 / 1e6 / frames;
    let all: u64 = places.iter().map(|p| p.1[1] + p.1[2]).sum();
    let named: Vec<String> = places
        .iter()
        .take(12)
        .map(|&(at, [calls, asleep, between, most])| {
            let place = match at {
                0 => "further places".to_owned(),
                1 => "outside the title's image".to_owned(),
                at => format!("+{:#x}", at - 1),
            };
            format!(
                "{place} Sleep({most}) {:.1} calls, {:.3} ms asleep, {:.3} ms between the calls of a loop",
                calls as f64 / frames,
                ms(asleep),
                ms(between)
            )
        })
        .collect();
    tracing::info!(
        "the title's own Sleep calls (LARP_CARD_TIMES), per frame over {frames:.0} frames, by the place in the title's image that called (the return address; the heaviest of {} places, {:.2} ms in all of them, threads added up): {}",
        places.len(),
        ms(all),
        named.join("; "),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_drains_complete_samples_and_preserves_the_place() {
        let records = [const { Place::new() }; PLACES + 1];
        let site = place(&records, 19);
        site.add(3, Duration::from_nanos(27), Duration::ZERO);
        place(&records, 19).add(0, Duration::from_nanos(9), Duration::from_nanos(5));
        assert_eq!(site.take(), Some((19, [2, 36, 5, 3])));
        assert_eq!(site.take(), None);
        assert!(std::ptr::eq(site, place(&records, 19)));
        for key in 1..=PLACES {
            place(&records, key);
        }
        place(&records, 500).add(1, Duration::ZERO, Duration::ZERO);
        place(&records, 600).add(2, Duration::ZERO, Duration::ZERO);
        assert_eq!(records[PLACES].take(), Some((0, [2, 0, 0, 2])));
    }

    #[test]
    fn loop_time_only_counts_nearby_calls_from_the_same_site() {
        let now = Instant::now();
        let gap = Duration::from_micros(99);
        assert_eq!(loop_gap(Some((5, now)), 5, now + gap), gap);
        assert_eq!(loop_gap(Some((5, now)), 6, now + gap), Duration::ZERO);
        assert_eq!(loop_gap(Some((5, now)), 5, now + LOOP_GAP), Duration::ZERO);
        assert_eq!(loop_gap(None, 5, now), Duration::ZERO);
        let mut calls = 0;
        record(0, 0, || calls += 1);
        assert_eq!(calls, 1);
    }

    #[test]
    fn overlapping_reports_never_separate_a_call_from_its_duration() {
        let records = [const { Place::new() }; PLACES + 1];
        let slot = place(&records, 7);
        let mut count = 0;
        let mut drain = || {
            if let Some((key, [calls, total, gap, max])) = slot.take() {
                assert_eq!((key, total, gap, max), (7, calls * 3, calls, 2));
                count += calls;
            }
        };
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..256 {
                        place(&records, 7).add(2, Duration::from_nanos(3), Duration::from_nanos(1));
                    }
                });
            }
            for _ in 0..256 {
                drain();
            }
        });
        drain();
        assert_eq!(count, 1024);
    }
}
