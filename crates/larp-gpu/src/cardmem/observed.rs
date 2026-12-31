//! Best-effort session record. The frame thread only publishes a completed
//! window. Settings lookup, medians, serialization and replacement run here.
use super::{ASKED, Figures};
use crate::overlay::advisor::vram::{Settings, VramObserved};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::Ordering::Relaxed;

#[path = "summary.rs"]
mod summary;
pub(super) use summary::Window;

type Choices = fn() -> Option<BTreeMap<&'static str, String>>;
static SOURCE: OnceLock<(PathBuf, Choices)> = OnceLock::new();
static DEVICE: OnceLock<(String, String, u32)> = OnceLock::new();

pub fn observe_settings(path: &Path, choices: Choices) {
    let _ = SOURCE.set((path.with_file_name("vram-observed.json"), choices));
}

pub(crate) fn observe_adapter(name: &str, version: String, vendor: u32) {
    let _ = DEVICE.set((name.into(), version, vendor));
}

pub(crate) fn observed_vendor() -> Option<u32> {
    DEVICE.get().map(|d| d.2)
}

pub(crate) fn vram_settings((w, h): (u32, u32)) -> Option<Settings> {
    let (_, choices) = SOURCE.get()?;
    let values = choices()?;
    let console = match crate::console::current() {
        crate::console::Console::SeriesX => "series-x",
        crate::console::Console::SeriesS => "series-s",
    };
    let mut s = Settings::from_choices(console, &format!("{w}x{h}"), |key| {
        values.get(key).cloned().unwrap_or_else(|| "default".into())
    });
    s.dlss_preset = std::env::var("LARP_DLSS_PRESET").unwrap_or_else(|_| "default".into());
    s.rr_preset = std::env::var("LARP_RR_PRESET").unwrap_or(s.rr_preset);
    s.dlss_int8 = std::env::var("LARP_DLSS_INT8").unwrap_or_else(|_| "off".into());
    s.card_budget = ASKED.load(Relaxed) >> 20;
    s.stream_budget = crate::pager::requested_budget_mb();
    // Keep the existing zero sentinel for both auto and explicitly disabled.
    s.kept_mips_mb = crate::mips::kept_cap().unwrap_or_default() >> 20;
    Some(s)
}

impl Window {
    pub(super) fn sample(&mut self, f: Figures, level: u32) {
        self.observe(f.used, f.system, f.budget, || f.target(), level);
    }

    pub(super) fn publish(self) {
        let (Some((path, _)), Some((gpu, driver, _))) = (SOURCE.get(), DEVICE.get()) else {
            return;
        };
        self.publish_with(|session, window| {
            let Some(settings) = crate::dlss::output_size().and_then(vram_settings) else {
                return;
            };
            if let Some(record) = session.record(window, settings, gpu, driver, false) {
                let _ = summary::save(path, &record);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observed_mib_matches_the_runtime_cap() {
        // The cap and settings source are process-wide OnceLocks.
        const CHILD: &str = "VODKA_TEST_OBSERVED_MIB";
        if let Ok(expected) = std::env::var(CHILD) {
            observe_settings(Path::new("settings.ini"), || Some(BTreeMap::new()));
            let settings = vram_settings((1920, 1080)).unwrap();
            assert_eq!(settings.kept_mips_mb, expected.parse::<u64>().unwrap());
            return;
        }
        for (value, expected) in [(" 512 ", "512"), ("17592186044416", "0")] {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "cardmem::observed::tests::observed_mib_matches_the_runtime_cap"])
                .env("LARP_KEPT_MIPS_MB", value)
                .env(CHILD, expected)
                .output()
                .unwrap();
            let report = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && report.contains("1 passed"), "{report}");
        }
    }

    #[test]
    fn world_windows_keep_peaks_and_reset_on_a_live_change() {
        let mut s = summary::Session::default();
        let mut w = Window::default();
        let f = Figures {
            system: 7200 << 20,
            budget: 6800 << 20,
            used: 3400 << 20,
        };
        w.sample(f, 3);
        assert_eq!(w, Window::EMPTY);
        w.sample(
            Figures {
                used: 6900 << 20,
                ..f
            },
            2,
        );
        w.sample(
            Figures {
                used: 5100 << 20,
                ..f
            },
            0,
        );
        let settings = Settings::default();
        for _ in 0..2 {
            assert!(s.record(w, settings.clone(), "card", "driver", false).is_none());
        }
        let r = s.record(w, settings.clone(), "card", "driver", false).unwrap();
        let r = serde_json::to_value(r).unwrap();
        assert!(r.get("native").is_none());
        assert_eq!(r["medianUsedMb"], 5100);
        assert_eq!(r["medianBudgetMb"], 7200);
        assert_eq!(r["peakUsedMb"], 6900);
        assert_eq!(r["maxPressureLevel"], 2);
        assert_eq!(r["overTargetSamples"], 3);
        assert_eq!(r["totalSamples"], 6);
        assert!(
            s.record(
                w,
                Settings {
                    texture_detail: "full".into(),
                    ..settings
                },
                "card",
                "driver",
                false
            )
            .is_none()
        );
    }
}
