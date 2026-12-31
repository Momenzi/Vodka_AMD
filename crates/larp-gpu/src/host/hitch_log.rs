//! Which slow frames get a line of their own in the log.
//!
//! At 8 FPS every frame is over the threshold: 4,892 lines of 440 bytes made
//! 2.2 of the 2.5 MB of a ten minute log, so the slowest PCs had the longest
//! logs. Now a few of each window are written whole and the rest summed up.

use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(5);
const MOST: u32 = 3;
/// A freeze always gets its line.
const FREEZE_US: u32 = 300_000;

#[derive(Default)]
pub(super) struct HitchLog {
    since: Option<Instant>,
    written: u32,
    rest: Rest,
}

/// The slow frames of a window without a line of their own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Rest {
    pub(super) frames: u32,
    pub(super) longest_us: u32,
    pub(super) total_us: u64,
}

impl HitchLog {
    /// Called every frame: what to say of the window that is over, if anything was left out.
    pub(super) fn over(&mut self, now: Instant) -> Option<Rest> {
        self.since.filter(|&since| now.saturating_duration_since(since) >= WINDOW)?;
        self.finish()
    }

    fn finish(&mut self) -> Option<Rest> {
        let rest = std::mem::take(self).rest;
        (rest.frames != 0).then_some(rest)
    }

    /// Whether this slow frame gets a line. The window starts with the first one.
    pub(super) fn admits(&mut self, now: Instant, dt_us: u32) -> bool {
        self.since.get_or_insert(now);
        if dt_us >= FREEZE_US {
            return true;
        }
        if self.written < MOST {
            self.written += 1;
            return true;
        }
        self.rest.frames += 1;
        self.rest.longest_us = self.rest.longest_us.max(dt_us);
        self.rest.total_us += u64::from(dt_us);
        false
    }
}

impl crate::device::Device {
    /// Report the last partial window before logging stops. Never start a
    /// device or wait for a present that may be stuck during shutdown.
    pub fn flush_hitch_log() {
        let Some(Ok(host)) = super::HOST.get() else { return };
        let Ok(mut slot) = host.presenter.try_lock() else { return };
        let Some(rest) = slot.as_mut().and_then(|p| p.meter.hitches.finish()) else { return };
        drop(slot);
        tracing::warn!(
            frames = rest.frames,
            longest_ms = format_args!("{:.1}", f64::from(rest.longest_us) / 1e3),
            average_ms = format_args!("{:.1}", rest.total_us as f64 / f64::from(rest.frames) / 1e3),
            "hitches: more slow frames in the final window without a line each"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_card_gets_a_few_lines_and_a_sum_instead_of_one_for_every_frame() {
        let (start, mut log) = (Instant::now(), HitchLog::default());
        let (mut lines, mut sums) = (0, Vec::new());
        // Ten minutes at 8 FPS.
        for i in 0..4800u64 {
            let now = start + Duration::from_millis(i * 125);
            sums.extend(log.over(now));
            lines += u32::from(log.admits(now, 125_000));
        }
        assert_eq!(lines, 120 * MOST);
        assert_eq!(sums.len(), 119);
        assert_eq!(sums[0], Rest { frames: 37, longest_us: 125_000, total_us: 37 * 125_000 });
        assert_eq!(log.finish(), Some(sums[0]));
        assert_eq!(log.finish(), None);
    }

    #[test]
    fn shutdown_sums_only_unreported_frames() {
        let (now, mut log) = (Instant::now(), HitchLog::default());
        assert_eq!(log.finish(), None);
        assert!((0..MOST).all(|_| log.admits(now, 80_000)));
        assert!(log.admits(now, FREEZE_US));
        assert!(!log.admits(now, 90_000));
        assert!(!log.admits(now, 110_000));
        assert_eq!(log.finish(), Some(Rest { frames: 2, longest_us: 110_000, total_us: 200_000 }));
        assert_eq!(log.over(now + WINDOW), None);
        assert!(log.admits(now + WINDOW, 80_000));
        assert_eq!(log.finish(), None);
    }

    #[test]
    fn rare_hitches_and_every_freeze_keep_their_lines() {
        let (start, mut log) = (Instant::now(), HitchLog::default());
        for i in 0..20u64 {
            let now = start + Duration::from_secs(i * 6);
            assert_eq!(log.over(now), None);
            assert!(log.admits(now, 80_000));
        }
        let now = start + Duration::from_secs(200);
        assert_eq!(log.over(now), None);
        assert!((0..50).all(|_| log.admits(now, 400_000)));
        assert!((0..MOST).all(|_| log.admits(now, 80_000)) && !log.admits(now, 90_000));
        // The sum comes with the first frame after the window, slow or not, and once.
        assert_eq!(log.over(now + Duration::from_secs(4)), None);
        assert_eq!(log.over(now + WINDOW), Some(Rest { frames: 1, longest_us: 90_000, total_us: 90_000 }));
        assert_eq!(log.over(now + WINDOW * 2), None);
    }
}
