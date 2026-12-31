// VODKA Continued, 2026-12-28. Identify Native inside the existing F9 header.
//! The F9 performance panel: compact, or with everything.

use crate::canvas::Picture;
use crate::geometry::Size;
use crate::theme::Theme;
use crate::{Limiter, Vram};

mod draw;
mod graph;
mod layout;

use layout::Layout;

// VODKA Continued, 2026-12-28. Share skuzadev's Normal VRAM breakdown
// (47fa12ac). The host supplies local allocations, largest first.
/// Up to six shares. Include heap slack, unnamed allocations, and the
/// difference between current DXGI use and the allocator's own accounting.
pub fn group_pools(total: u64, largest: impl IntoIterator<Item = (&'static str, u64)>) -> Vec<crate::Pool> {
    const LIMIT: usize = 6;
    const MIN_BYTES: u64 = (1u64 << 30).div_ceil(10);
    let mut other = total;
    let mut entries = Vec::with_capacity(LIMIT);
    for (name, bytes) in largest {
        if bytes < MIN_BYTES || entries.len() == LIMIT {
            break;
        }
        entries.push(crate::Pool { name: name.into(), bytes });
        other = other.saturating_sub(bytes);
    }
    if other > 0 {
        if entries.len() == LIMIT {
            other += entries.pop().unwrap().bytes;
        }
        let at = entries.partition_point(|p| p.bytes >= other);
        entries.insert(at, crate::Pool { name: "Other".into(), bytes: other });
    }
    entries
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PerfView {
    /// The version of the `vodka-continued.exe` that runs.
    pub version: String,
    /// The title's own frames a second, over the last second.
    pub fps: Option<f32>,
    pub frame_ms: Option<f32>,
    /// The last frames' times in milliseconds, oldest first.
    pub frames_ms: Vec<f32>,
    /// What reaches the screen while frame generation runs.
    pub frame_generation: Option<FrameGeneration>,
    /// The size rendered at and the size put out.
    pub render: Option<([u32; 2], [u32; 2])>,
    pub lows: Option<Lows>,
    /// In the compact panel only memory problems are handed over.
    pub limiter: Option<Limiter>,
    /// Everything else; `None` draws the compact panel.
    pub full: Option<Box<Full>>,
}

/// The last minute's slowest frames, as frame times.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lows {
    pub one_percent_ms: f32,
    pub tenth_percent_ms: f32,
    pub longest_ms: f32,
}

/// Counted from the presents and the frames the generator reports as shown.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameGeneration {
    pub backend: String,
    pub ratio: f32,
    pub fps: f32,
}

// VODKA Continued, 2026-12-28. Share skuzadev's calculation (b9378de9, 47fa12ac),
// adapted from recompdev/tequila v0.3.0 (49973e7, GPL-3.0).
impl FrameGeneration {
    /// A generator can stand aside frame by frame while still enabled. A
    /// window paused for only part of the time still shows its share.
    pub fn from_rates(backend: &str, presented: f64, title: f64) -> Option<Self> {
        const FG_PAUSED_BELOW: f64 = 1.1;
        if !(title.is_finite() && presented.is_finite() && title > 0.0 && presented > 0.0) {
            return None;
        }
        let ratio = presented / title;
        (ratio >= FG_PAUSED_BELOW).then(|| Self {
            backend: backend.into(),
            ratio: ratio.min(9.9) as f32,
            fps: presented.min(9999.0) as f32,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Full {
    pub gpu_percent: Option<f32>,
    pub copied_mb: Option<f32>,
    pub cpu: Option<Cpu>,
    pub ram: u64,
    /// Physical memory of the PC, for the RAM bar; 0 if not known.
    pub ram_total: u64,
    /// Optional extra readings from hosts that track them independently.
    pub ram_free: Option<u64>,
    pub generated_fps: Option<f32>,
    pub vram: Option<Vram>,
    /// The PC's memory shared with the card: used and budget.
    pub shared: Option<(u64, u64)>,
    pub frame_warp: Option<FrameWarp>,
    pub pipelines: Pipelines,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cpu {
    /// Of all processors, in percent: this process and the whole PC.
    pub own: f32,
    pub pc: f32,
    /// Of one processor.
    pub busiest_thread: Option<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FrameWarp {
    Active { input_age_ms: f32, gpu_ms: f32, degrees: f32 },
    /// "Ready", or why it does not run.
    Note { text: String, problem: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pipelines {
    pub ready: u64,
    pub making: u64,
    pub queued: u64,
}

impl PerfView {
    pub fn size(&self) -> Size {
        Layout::new(self).size
    }

    pub fn draw(&self, theme: &Theme, scale: f32) -> Picture {
        self.draw_with_opacity(theme, scale, 100)
    }

    pub fn draw_with_opacity(&self, theme: &Theme, scale: f32, opacity: u32) -> Picture {
        Layout::new(self).draw(theme, scale, opacity, false)
    }

    /// The same F9 layout, with the renderer identified in the header.
    pub fn draw_native(&self, theme: &Theme, scale: f32, opacity: u32) -> Picture {
        Layout::new(self).draw(theme, scale, opacity, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::layout::Block;
    use crate::Pool;

    #[test]
    fn extra_readings_fill_only_empty_pixels_of_the_existing_rows() {
        let plain = PerfView {
            fps: Some(60.0),
            frame_generation: FrameGeneration::from_rates("DLSS", 180.0, 60.0),
            full: Some(Box::new(Full { ram: 8 << 30, ram_total: 16 << 30, ..Default::default() })),
            ..Default::default()
        };
        let mut native = plain.clone();
        let full = native.full.as_mut().unwrap();
        full.ram_free = Some(1 << 29);
        full.generated_fps = Some(120.0);
        assert_eq!(plain.size(), native.size());
        let theme = Theme::EMBER;
        for scale in [0.5, 11.0 / 13.5, 1.0, 1.5, 2.0, 2.5] {
            let before = plain.draw(&theme, scale);
            let after = native.draw(&theme, scale);
            assert_eq!(before.alpha, after.alpha);
            let mut touched = [false; 2];
            for (i, (a, b)) in before.pixels.iter().zip(after.pixels).enumerate() {
                if *a == b { continue; }
                assert_eq!(*a, theme.bg.0, "overwrote an existing pixel at scale {scale}");
                let y = i as u32 / before.width;
                touched[usize::from(y as f32 > 100.0 * scale)] = true;
            }
            assert_eq!(touched, [true; 2]);
        }
    }

    #[test]
    fn extra_readings_do_not_overprint_the_translucent_panel_at_six_times() {
        let plain = PerfView {
            fps: Some(240.0),
            frame_generation: FrameGeneration::from_rates("DLSS", 1440.0, 240.0),
            full: Some(Box::new(Full { ram: 8 << 30, ram_total: 256 << 30, ..Default::default() })),
            ..Default::default()
        };
        let mut extra = plain.clone();
        let full = extra.full.as_mut().unwrap();
        full.ram_free = Some(175 << 30);
        full.generated_fps = Some(1200.0);
        for scale in [0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 2.5] {
            let base = plain.draw_native(&Theme::EMBER, scale, 80);
            let marked = extra.draw_native(&Theme::EMBER, scale, 80);
            assert_eq!((base.width, base.height), (marked.width, marked.height));
            let mut changes = 0;
            for i in 0..base.pixels.len() {
                if base.pixels[i] != marked.pixels[i] || base.alpha[i] != marked.alpha[i] {
                    assert_eq!(base.alpha[i], 204, "overlap at {scale}, pixel {i}");
                    changes += 1;
                }
            }
            assert!(changes > 40);
        }
    }

    #[test]
    fn whole_pc_load_changes_color_without_moving_ram() {
        let geometry = |pc| {
            let cpu = Some(Cpu { own: 69.0, pc, busiest_thread: None });
            let full = Some(Box::new(Full { cpu, ..Full::default() }));
            let view = PerfView { full, ..PerfView::default() };
            let layout = Layout::new(&view);
            assert!(layout.blocks.iter().any(|(_, block)| matches!(
                block, Block::Meter { label: "Whole PC", warn, .. } if *warn == (pc >= 90.0)
            )));
            let ram = layout.blocks.iter().find(|(_, b)| matches!(b, Block::Meter { label: "RAM", .. })).unwrap();
            (layout.size.height, ram.0.y)
        };
        assert_eq!(geometry(88.0), geometry(89.0));
        assert_eq!(geometry(89.0), geometry(90.0));
    }

    fn check_size(view: &PerfView, scale: f32) {
        let size = view.size();
        let picture = view.draw(&Theme::EMBER, scale);
        assert_eq!(picture.width, (size.width * scale).round() as u32);
        assert_eq!(picture.height, (size.height * scale).round() as u32);
        assert_eq!(picture.pixels.len(), (picture.width * picture.height) as usize);
    }

    #[test]
    fn native_name_changes_only_the_compact_or_full_header() {
        use super::layout::HEADER;
        for (scale, preset) in [
            (0.5, "ink"), (0.75, "obsidian"), (0.8, "paper"), (0.9, "chalk"), (1.0, "ember"),
            (1.03, "ember"), (1.1, "vice"), (1.2, "leonida"), (1.5, "ocean"), (2.0, "zinc"), (2.5, "zinc"),
        ] {
            let theme = Theme::parse(preset);
            for version in ["1.1.3", "1.1.4-beta.1", "1.1.4-beta.1+development"] {
                for full in [None, Some(Box::default())] {
                    let view = PerfView { version: version.into(), fps: Some(60.0), full, ..Default::default() };
                    let plain = view.draw_with_opacity(&theme, scale, 80);
                    let marked = view.draw_native(&theme, scale, 80);
                    assert_eq!((plain.width, plain.height), (marked.width, marked.height));
                    let end = (HEADER * scale).ceil() as usize * plain.width as usize;
                    let mut changed = 0;
                    for i in 0..plain.pixels.len() {
                        if plain.pixels[i] != marked.pixels[i] || plain.alpha[i] != marked.alpha[i] {
                            assert!(i < end, "mark outside header at {scale} for {version}");
                            // The 80% panel has alpha 204. Ink raises that value.
                            assert_eq!(plain.alpha[i], 204, "overlap at {scale} for {version}");
                            changed += 1;
                        }
                    }
                    assert!(changed > 10);
                }
            }
        }
    }

    #[test]
    fn optional_blocks_take_space_only_when_present() {
        let mut v = PerfView {
            version: "0.7.8-beta.4".into(),
            fps: Some(61.0),
            frame_ms: Some(16.5),
            render: Some(([1280, 720], [1920, 1080])),
            lows: Some(Lows { one_percent_ms: 19.6, tenth_percent_ms: 26.3, longest_ms: 41.7 }),
            ..PerfView::default()
        };
        assert_eq!(v.size(), Size::new(280.0, 125.0));
        check_size(&v, 1.23);
        v.frame_generation = Some(FrameGeneration { backend: "DLSS".into(), ratio: 2.0, fps: 124.0 });
        assert_eq!(v.size(), Size::new(280.0, 125.0));
        v.limiter = Some(Limiter {
            headline: "VRAM nearly full".into(), figure: None, tip: Some("Lower texture quality".into()), urgent: true,
        });
        assert!(v.size().height > 125.0);
        check_size(&v, 0.82);
        v.full = Some(Box::default());
        let sparse = Layout::new(&v);
        assert_eq!(sparse.size.width, 316.0);
        assert!(!sparse.blocks.iter().any(|(_, b)| matches!(b, Block::Graph(_) | Block::Memory(_))));
        assert!(sparse.blocks.iter().any(|(_, b)| matches!(b, Block::Lows(_))));
        let before = sparse.size.height;
        let full = v.full.as_mut().unwrap();
        full.cpu = Some(Cpu { own: 46.0, pc: 92.0, busiest_thread: Some(90.0) });
        full.vram = Some(Vram { target: Some(7 << 30), budget: 8 << 30, ..Vram::default() });
        let layout = Layout::new(&v);
        assert!(layout.size.height > before);
        assert_eq!(layout.blocks.iter().filter(|(_, b)| matches!(b, Block::Meter { warn: true, .. })).count(), 2);
        assert!(layout.blocks.iter().any(|(_, b)| matches!(b, Block::Line { label: "Windows budget", .. })));
        for n in [0, 1, 5, 120] {
            v.frames_ms = vec![5.0; n];
            check_size(&v, 1.17);
        }
    }

    #[test]
    fn compact_graph_is_a_card_below_the_warning() {
        let mut v = PerfView {
            fps: Some(62.0), frame_ms: Some(16.1), render: Some(([1280, 720], [1920, 1080])),
            ..Default::default()
        };
        for n in [1, 120] {
            v.frames_ms = vec![16.1; n];
            for ratio in [1.0, 2.0, 3.0, 4.0] {
                v.frame_generation = (ratio > 1.0).then(|| FrameGeneration {
                    backend: "DLSS".into(), ratio, fps: 62.0 * ratio,
                });
                let layout = Layout::new(&v);
                assert_eq!(layout.size, Size::new(280.0, 192.0));
                let (r, Block::Graph(_)) = layout.blocks.last().unwrap() else { panic!() };
                assert_eq!((r.x, r.y, r.width, r.height), (0.0, 123.0, 280.0, 63.0));
                let picture = v.draw(&Theme::EMBER, 1.0);
                assert!(!picture.span(picture.height - 1).contains(&0));
            }
        }
        v.limiter = Some(Limiter {
            headline: "VRAM nearly full".into(), figure: None, tip: None, urgent: true,
        });
        let layout = Layout::new(&v);
        let [.., (strip, Block::Limiter { .. }), (graph, Block::Graph(_))] = layout.blocks.as_slice() else { panic!() };
        assert_eq!(strip.bottom() + 6.0, graph.y);
        assert_eq!(graph.bottom() + 6.0, layout.size.height);
        let without_graph = strip.bottom() + 12.0;
        v.frames_ms.clear();
        assert_eq!(v.size().height, without_graph);
    }

    #[test]
    fn generation_without_render_size_keeps_the_badge_and_real_rate() {
        let mut v = PerfView {
            fps: Some(312.0), frame_ms: Some(3.2), frames_ms: vec![3.2; 120],
            frame_generation: Some(FrameGeneration { backend: String::new(), ratio: 4.0, fps: 1248.0 }),
            ..Default::default()
        };
        let layout = Layout::new(&v);
        assert!(matches!(layout.blocks.as_slice(), [
            (_, Block::Header(_)), (_, Block::Rate { displayed: 1248.0, real: Some(312.0), generated: None }),
            (_, Block::Resolution(None, Some(_))), (_, Block::Graph(_)),
        ]));
        check_size(&v, 11.0 / 13.5);
        v.frame_generation = None;
        assert!(matches!(Layout::new(&v).blocks.as_slice(), [
            (_, Block::Header(_)), (_, Block::Rate { displayed: 312.0, real: None, generated: None }), (_, Block::Graph(_)),
        ]));
        v.full = Some(Box::default());
        let full = Layout::new(&v);
        assert!(matches!(&full.blocks[2], (r, Block::Graph(_)) if r.height == 105.0 && r.y == 95.0));
    }

    #[test]
    fn extremes_and_long_text_render() {
        let long = "A very long name × ".repeat(20);
        let v = PerfView {
            version: long.clone(),
            fps: Some(f32::MAX),
            frame_ms: Some(f32::INFINITY),
            frame_generation: Some(FrameGeneration { backend: long.clone(), ratio: 4.0, fps: 9999.0 }),
            render: Some(([u32::MAX; 2], [u32::MAX; 2])),
            lows: Some(Lows { one_percent_ms: 0.0, tenth_percent_ms: f32::NAN, longest_ms: f32::MAX }),
            limiter: Some(Limiter { headline: long.clone(), figure: None, tip: Some(long.clone()), urgent: true }),
            frames_ms: vec![5.0, 5.0, f32::MAX, 500.0, f32::NAN, -1.0, f32::INFINITY],
            full: Some(Box::new(Full {
                gpu_percent: Some(f32::NAN),
                ram: u64::MAX,
                vram: Some(Vram {
                    used: u64::MAX, target: Some(1), budget: 0,
                    pools: vec![Pool { name: long.clone(), bytes: u64::MAX }; 3],
                }),
                shared: Some((u64::MAX, 0)),
                frame_warp: Some(FrameWarp::Note { text: long, problem: true }),
                pipelines: Pipelines { ready: u64::MAX, making: u64::MAX, queued: u64::MAX },
                ..Full::default()
            })),
        };
        check_size(&v, 1.0);
    }
}
