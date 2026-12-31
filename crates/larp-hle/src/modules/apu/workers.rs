//! Dedicated Opus and convolution workers. LARP_AUDIO_LOGICAL_CAP limits
//! only pool sizing. LARP_AUDIO_TIMING=1 instruments the two queues without
//! changing the normal job layout or reading clocks on the normal path.

use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::modules::placement;

mod timing;
use timing::Window;
pub(crate) use timing::{timed_sleep, timing_enabled};

#[derive(Clone, Copy)]
pub(crate) enum Pool {
    Apu,
    Dsp,
}

impl Pool {
    fn count(self, config: &Config) -> usize {
        match self {
            // Keep four Opus workers on 8C/16T. Convolution needs a second
            // queue only when there are at least sixteen physical cores.
            Self::Apu => (config.logical / 4).clamp(1, 4),
            Self::Dsp => (config.physical / 8).clamp(1, 2),
        }
    }
}

struct Config {
    logical: usize,
    physical: usize,
    timing: bool,
}

impl Config {
    fn parse(available: usize, physical: usize, cap: Option<&str>, timing: bool) -> Self {
        let cap = cap
            .and_then(|s| s.trim().parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(usize::MAX);
        Self {
            logical: available.min(cap),
            physical: physical.min(cap),
            timing,
        }
    }

    fn get() -> &'static Self {
        static CONFIG: OnceLock<Config> = OnceLock::new();
        CONFIG.get_or_init(|| {
            let available = placement::effective_frame_threads();
            let physical = placement::physical_fast_cores();
            let cap = std::env::var("LARP_AUDIO_LOGICAL_CAP").ok();
            let config = Self::parse(available, physical, cap.as_deref(), timing_enabled());
            if config.timing || cap.is_some() {
                tracing::info!(
                    available,
                    physical,
                    logical = config.logical,
                    apu = Pool::Apu.count(&config),
                    dsp = Pool::Dsp.count(&config),
                    timing = config.timing,
                    "audio: worker pool sizing"
                );
            }
            config
        })
    }
}

// Sender is already multi-producer. APU holds its connection lock through
// dispatch, and DSP has one submitter per stream. Only timed queues need
// an outer lock to exclude producer contention from the measured interval.
type Queues<J> = Vec<Sender<J>>;

pub(crate) enum Workers<J> {
    Plain(Queues<J>),
    Timed(Vec<Mutex<Sender<(Instant, J)>>>),
}

impl<J: Send + 'static> Workers<J> {
    pub(crate) fn new(pool: Pool, run: impl Fn(J) + Copy + Send + 'static) -> Self {
        let config = Config::get();
        let count = pool.count(config);
        let name = match pool {
            Pool::Apu => "apu",
            Pool::Dsp => "dsp",
        };
        if config.timing && timing::reporter_available() {
            let queues = spawn(name, count, std::thread::Builder::new, |worker| {
                let mut window = Window::default();
                move |(sent, job)| {
                    let start = Instant::now();
                    run(job);
                    window.finish(name, worker, sent, start);
                }
            });
            return Self::Timed(queues.into_iter().map(Mutex::new).collect());
        }
        Self::Plain(spawn(name, count, std::thread::Builder::new, |_| run))
    }

    /// A stream always maps to one FIFO. Timestamp after taking the sender
    /// lock so producer-side contention is not charged to the worker queue.
    pub(crate) fn send(&self, stream: usize, job: J) -> Result<(), J> {
        match self {
            Self::Plain(q) => q[stream % q.len()].send(job).map_err(|e| e.0),
            Self::Timed(q) => {
                let queue = q[stream % q.len()].lock().unwrap_or_else(|e| e.into_inner());
                let sent = Instant::now();
                queue.send((sent, job)).map_err(|e| e.0.1)?;
                drop(queue);
                timing::submitted(sent);
                Ok(())
            }
        }
    }
}

/// One queue per worker. Where Windows refuses a thread (the system is out of
/// commit memory), the queue has no receiver: [`Workers::send`] gives its jobs
/// back, and the caller runs them itself.
fn spawn<J, F>(
    name: &'static str,
    count: usize,
    thread: impl Fn() -> std::thread::Builder,
    init: impl Fn(usize) -> F,
) -> Queues<J>
where
    J: Send + 'static,
    F: FnMut(J) + Send + 'static,
{
    use windows_sys::Win32::System::Threading::THREAD_PRIORITY_HIGHEST;
    (0..count)
        .map(|i| {
            let (tx, rx) = channel();
            let mut run = init(i);
            let started = thread()
                .name(format!("larp-{name}-{i}"))
                .spawn(move || {
                    let _audio = placement::audio_thread(Some(THREAD_PRIORITY_HIGHEST), name, placement::audio_mmcss());
                    while let Ok(job) = rx.recv() {
                        run(job);
                    }
                });
            if let Err(error) = started {
                tracing::warn!(name, worker = i, %error, "audio: no worker thread, its work runs on the title's threads");
            }
            tx
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use timing::timing_flag;

    #[test]
    fn jobs_come_back_from_a_worker_windows_refused() {
        // No address space holds this stack, so the thread is refused as it
        // is when the system is out of commit memory.
        let refused = || std::thread::Builder::new().stack_size(1 << 47);
        let queues = spawn("test", 2, refused, |_| |_: u32| unreachable!("no thread runs this"));
        let workers = Workers::Plain(queues);
        assert_eq!(workers.send(0, 7), Err(7));
        assert_eq!(workers.send(1, 8), Err(8));

        let (tx, rx) = channel();
        let workers = Workers::Plain(spawn("test", 1, std::thread::Builder::new, |_| {
            let tx = tx.clone();
            move |job: u32| tx.send(job).unwrap()
        }));
        assert_eq!(workers.send(5, 9), Ok(()));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(9));
    }

    #[test]
    fn pool_sizes_follow_host_unless_capped() {
        let sizes = |available, cap| {
            let config = Config::parse(available, available, cap, false);
            (Pool::Apu.count(&config), Pool::Dsp.count(&config))
        };
        for (logical, expected) in [
            (1, (1, 1)),
            (7, (1, 1)),
            (8, (2, 1)),
            (11, (2, 1)),
            (12, (3, 1)),
            (15, (3, 1)),
            (16, (4, 2)),
            (18, (4, 2)),
            (24, (4, 2)),
            (64, (4, 2)),
        ] {
            assert_eq!(sizes(logical, None), expected);
        }
        assert_eq!(sizes(16, Some(" 8 ")), (2, 1));
        assert_eq!(sizes(24, Some("12")), (3, 1));
        assert_eq!(sizes(8, Some("16")), (2, 1));
        for invalid in ["", "0", "-1", "bad"] {
            assert_eq!(sizes(16, Some(invalid)), (4, 2));
        }
    }

    #[test]
    fn pool_sizing_respects_fast_logical_and_physical_cores() {
        for (cores, smt, efficiency, cap, expected) in [
            (6, false, 0, None, (1, 1)),
            (8, false, 0, None, (2, 1)),
            (6, true, 0, None, (3, 1)),
            (6, false, 8, None, (1, 1)),
            (8, true, 0, None, (4, 1)),
            (6, true, 8, None, (3, 1)),
            (16, true, 0, None, (4, 2)),
            (8, true, 0, Some("4"), (1, 1)),
            (16, true, 0, Some("8"), (2, 1)),
            (16, true, 0, Some("16"), (4, 2)),
        ] {
            let (frame, physical) = placement::tests::frame_counts(cores, smt, efficiency);
            let config = Config::parse(frame, physical, cap, false);
            assert_eq!((Pool::Apu.count(&config), Pool::Dsp.count(&config)), expected);
        }
    }

    #[test]
    fn timing_requires_explicit_opt_in_independent_of_cap() {
        for value in [None, Some("0"), Some(""), Some("bad")] {
            assert!(!Config::parse(16, 8, Some("8"), timing_flag(value)).timing);
        }
        let config = Config::parse(16, 8, None, timing_flag(Some(" 1 ")));
        assert!(config.timing);
        assert_eq!(config.logical, 16);
    }

    #[test]
    fn both_modes_route_by_stream_and_return_unsent_job_for_inline_execution() {
        let (a, first) = channel();
        let (b, second) = channel();
        let plain = Workers::Plain(vec![a, b]);
        let (a, timed_first) = channel();
        let (b, timed_second) = channel();
        let timed = Workers::Timed(vec![Mutex::new(a), Mutex::new(b)]);
        for pool in [&plain, &timed] {
            pool.send(3, 1).unwrap();
            pool.send(2, 2).unwrap();
            pool.send(3, 3).unwrap();
        }
        assert_eq!(first.try_recv().unwrap(), 2);
        assert_eq!(timed_first.try_recv().unwrap().1, 2);
        for expected in [1, 3] {
            assert_eq!(second.try_recv().unwrap(), expected);
            assert_eq!(timed_second.try_recv().unwrap().1, expected);
        }
        drop((first, timed_first));
        assert_eq!(plain.send(2, 4), Err(4));
        assert_eq!(timed.send(2, 4), Err(4));
    }
}
