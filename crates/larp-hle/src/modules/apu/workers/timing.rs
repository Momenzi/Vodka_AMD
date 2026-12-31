//! Queue and producer timing shared by the Normal and Native audio workers.
use std::sync::OnceLock;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::{Duration, Instant};

#[path = "producer.rs"]
mod producer;
pub(crate) use producer::submitted;
pub use producer::timed_sleep;

pub(crate) fn timing_flag(value: Option<&str>) -> bool {
    value.is_some_and(|s| s.trim() == "1")
}

pub fn timing_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| timing_flag(std::env::var("LARP_AUDIO_TIMING").ok().as_deref()))
}

pub(crate) fn reporter_available() -> bool {
    reporter().is_some()
}

const INTERVAL: Duration = Duration::from_secs(5);
const REPORTS_PER_WORKER: usize = 60;
// A comparison threshold, not an inferred mixer deadline or underrun.
const SLOW: Duration = Duration::from_millis(5);

#[derive(Default)]
struct Stats {
    jobs: u64,
    elapsed: Duration,
    max_queue: Duration,
    max_work: Duration,
    max_total: Duration,
    slow_queue: u64,
    slow_work: u64,
}

#[derive(Default)]
pub(crate) struct Window {
    since: Option<Instant>,
    reports: usize,
    stats: Stats,
}

impl Window {
    pub(crate) fn finish(&mut self, pool: &'static str, worker: usize, sent: Instant, start: Instant) {
        if let Some(stats) = self.record(sent, start, Instant::now())
            && let Some(tx) = reporter()
        {
            let _ = tx.try_send(Report::Worker(pool, worker, stats));
        }
    }

    fn record(&mut self, sent: Instant, start: Instant, done: Instant) -> Option<Stats> {
        if self.reports >= REPORTS_PER_WORKER {
            return None;
        }
        let queue = start.duration_since(sent);
        let work = done.duration_since(start);
        let s = &mut self.stats;
        s.jobs += 1;
        s.max_queue = s.max_queue.max(queue);
        s.max_work = s.max_work.max(work);
        s.max_total = s.max_total.max(done.duration_since(sent));
        s.slow_queue += u64::from(queue >= SLOW);
        s.slow_work += u64::from(work >= SLOW);
        let elapsed = done.duration_since(*self.since.get_or_insert(sent));
        if elapsed < INTERVAL {
            return None;
        }
        s.elapsed = elapsed;
        self.since = Some(done);
        self.reports += 1;
        Some(std::mem::take(s))
    }
}

// Keep stderr I/O off the audio workers, even when the launcher is slow.
enum Report {
    Worker(&'static str, usize, Stats),
    Producer(std::thread::ThreadId, producer::Sleeps),
}

fn reporter() -> Option<&'static SyncSender<Report>> {
    static REPORTER: OnceLock<Option<SyncSender<Report>>> = OnceLock::new();
    REPORTER
        .get_or_init(|| {
            let (tx, rx) = sync_channel::<Report>(6 * REPORTS_PER_WORKER);
            let started = std::thread::Builder::new()
                .name("larp-audio-timing".into())
                .spawn(move || {
                    while let Ok(report) = rx.recv() {
                        let (pool, worker, s) = match report {
                            Report::Producer(id, sleeps) => {
                                sleeps.log(id);
                                continue;
                            }
                            Report::Worker(pool, worker, s) => (pool, worker, s),
                        };
                        tracing::info!(
                            pool,
                            worker,
                            window_ms = s.elapsed.as_millis() as u64,
                            jobs = s.jobs,
                            max_queue_us = s.max_queue.as_micros() as u64,
                            max_work_us = s.max_work.as_micros() as u64,
                            max_total_us = s.max_total.as_micros() as u64,
                            queue_ge_5ms = s.slow_queue,
                            work_ge_5ms = s.slow_work,
                            "audio: worker timing since last report"
                        );
                    }
                });
            if let Err(error) = started {
                tracing::warn!(%error, "audio: timing reporter unavailable");
                return None;
            }
            Some(tx)
        })
        .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_separates_queue_from_work_and_keeps_paired_total() {
        let mut window = Window::default();
        let base = Instant::now();
        let at = |ms| base + Duration::from_millis(ms);
        assert!(window.record(base, at(9), at(10)).is_none());
        let stats = window.record(at(4993), at(4995), at(5000)).unwrap();
        assert_eq!(stats.jobs, 2);
        assert_eq!(stats.elapsed, INTERVAL);
        assert_eq!(stats.max_queue, Duration::from_millis(9));
        assert_eq!(stats.max_work, Duration::from_millis(5));
        assert_eq!(stats.max_total, Duration::from_millis(10));
        assert_eq!((stats.slow_queue, stats.slow_work), (1, 1));
        let next = window.record(at(9999), at(9999), at(10000)).unwrap();
        assert_eq!(next.jobs, 1);
        assert_eq!(next.max_queue, Duration::ZERO);
        assert_eq!((next.slow_queue, next.slow_work), (0, 0));
    }

    #[test]
    fn reporting_is_bounded_even_across_long_stalls() {
        let mut window = Window::default();
        let mut now = Instant::now();
        for i in 0..REPORTS_PER_WORKER + 2 {
            let end = now + INTERVAL * 2;
            assert_eq!(
                window.record(now, end, end).is_some(),
                i < REPORTS_PER_WORKER
            );
            now = end;
        }
    }
}
