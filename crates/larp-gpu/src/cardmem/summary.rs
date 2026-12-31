// VODKA Continued, 2026-12-29. Share skuzadev's Normal VRAM observations (15449c1f) with Native.
use super::{Settings, VramObserved};
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{OnceLock, mpsc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Window {
    pub(super) revision: u64,
    samples: u64,
    over_target: u64,
    peak: u32,
    pressure: u32,
    used: u32,
    budget: u32,
}

impl Window {
    pub(crate) const EMPTY: Self = Self {
        revision: 0,
        samples: 0,
        over_target: 0,
        peak: 0,
        pressure: 0,
        used: 0,
        budget: 0,
    };

    pub(super) fn observe(&mut self, used: u64, system: u64, budget: u64, target: impl FnOnce() -> u64, level: u32) {
        if used >> 20 < 3500 || system == 0 || budget == 0 {
            return;
        }
        self.samples += 1;
        self.over_target += u64::from(used > target());
        self.pressure = self.pressure.max(level);
        self.used = (used >> 20) as u32;
        self.peak = self.peak.max(self.used);
        // Preserve DXGI's uncapped allowance. A later launch can remove a cap.
        self.budget = (system >> 20) as u32;
    }

    pub(super) fn publish_with(self, consume: impl Fn(&mut Session, Window) + Send + 'static) {
        if self.samples == 0 {
            return;
        }
        static WRITER: OnceLock<Option<mpsc::SyncSender<Window>>> = OnceLock::new();
        let writer = WRITER.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel(1);
            std::thread::Builder::new()
                .name("vram-observed".into())
                .spawn(move || {
                    let mut session = Session::default();
                    for window in rx {
                        consume(&mut session, window);
                    }
                })
                .ok()?;
            Some(tx)
        });
        if let Some(writer) = writer {
            let _ = writer.try_send(self);
        }
    }
}

#[derive(Default)]
pub(super) struct Session {
    revision: u64,
    settings: Settings,
    used: Vec<u32>,
    budgets: Vec<u32>,
    peak: u32,
    pressure: u32,
    samples: u64,
    over_target: u64,
}

fn median(values: &mut [u32]) -> u32 {
    values.sort_unstable();
    let mid = values.len() / 2;
    (values[mid] + values[(values.len() - 1) / 2]).div_ceil(2)
}

impl Session {
    pub(super) fn record(
        &mut self,
        window: Window,
        settings: Settings,
        gpu: &str,
        driver: &str,
        native: bool,
    ) -> Option<VramObserved> {
        if self.revision != window.revision || self.settings != settings {
            *self = Self {
                settings,
                revision: window.revision,
                ..Self::default()
            };
        }
        self.used.push(window.used);
        self.budgets.push(window.budget);
        self.peak = self.peak.max(window.peak);
        self.pressure = self.pressure.max(window.pressure);
        self.samples += window.samples;
        self.over_target += window.over_target;
        if self.used.len() < 3 {
            return None;
        }
        Some(VramObserved {
            schema: 1,
            native,
            gpu: gpu.into(),
            driver_version: driver.into(),
            settings: self.settings.clone(),
            windows: self.used.len() as u64,
            median_used_mb: median(&mut self.used),
            median_budget_mb: median(&mut self.budgets),
            peak_used_mb: self.peak,
            max_pressure_level: self.pressure,
            over_target_samples: self.over_target,
            total_samples: self.samples,
        })
    }
}

pub(super) fn save(path: &Path, record: &VramObserved) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => return Ok(()),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let (tmp, file) = loop {
        let seq = SEQUENCE.fetch_add(1, Relaxed);
        let tmp = path.with_extension(format!("{}-{seq}.tmp", std::process::id()));
        match fs::File::create_new(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = (|| {
        let mut file = file;
        file.write_all(&serde_json::to_vec(record)?)?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
