//! The F1 menu of the path tracing: whether it runs, what it costs, its
//! profiles, and the pictures the game can be started again with. Flat cards in
//! its own cool colours, so nobody takes it for VODKA's own settings (F10).

use crate::canvas::{Canvas, Picture};
use crate::geometry::{Point, Rect};
use crate::settings::SIZE;
use crate::text::{self, Face, TextStyle};
use crate::theme::{Rgb, Theme};
use crate::{Vram, widgets};

const COLOURS: Theme = Theme {
    bg: Rgb::hex(0x14171b),
    panel: Rgb::hex(0x1d2126),
    surface: Rgb::hex(0x272c33),
    hover: Rgb::hex(0x313842),
    line: Rgb::hex(0x2b3138),
    line_strong: Rgb::hex(0x47505b),
    fg: Rgb::hex(0xeef1f4),
    muted: Rgb::hex(0xa3adb8),
    subtle: Rgb::hex(0x78828d),
    accent: Rgb::hex(0x2f81f7),
    on_accent: Rgb::hex(0xffffff),
    ok: Rgb::hex(0x3fb950),
    warn: Rgb::hex(0xe3b341),
    on_warn: Rgb::hex(0x1a1200),
    danger: Rgb::hex(0xf85149),
    glow: Rgb::hex(0x6cb2ff),
    sky_top: Rgb::hex(0x1d2126),
    sky_mid: Rgb::hex(0x1d2126),
    sky_low: Rgb::hex(0x1d2126),
    night: Rgb::hex(0x14171b),
    day: Rgb::hex(0xeef1f4),
};

/// Something to pick: its name and a line about it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Choice {
    pub name: String,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PathTracingView {
    pub version: String,
    /// Asked for; and really making the picture's light now.
    pub on: bool,
    pub running: bool,
    /// Why it is not, although it is on.
    pub hindered: Option<String>,
    pub split: bool,
    pub fps: Option<f32>,
    pub vram: Option<Vram>,
    /// Plain lines under the figures: what, and how it stands.
    pub stats: Vec<(String, String)>,
    pub profiles: Vec<Choice>,
    pub profile: Option<usize>,
    pub pictures: Vec<Choice>,
    /// The one that runs, and the one picked for the next start.
    pub picture: Option<usize>,
    pub picked: usize,
    /// The settings it can start with, none if there is no choice, and the one picked.
    pub looks: Vec<String>,
    pub look: usize,
    /// What sets them apart.
    pub about: String,
    /// Whether there is a launcher to start the game again.
    pub launcher: bool,
    /// The first press asks, the second one does it.
    pub sure: bool,
    /// What it does to VODKA's settings: how, and which.
    pub takes: Vec<(String, String)>,
    pub keys: Vec<(String, String)>,
    /// What happened last, and whether it went wrong.
    pub status: Option<(String, bool)>,
    /// Where the keyboard is, and the pointer.
    pub focus: Option<Target>,
    pub hover: Option<Target>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Close,
    Power,
    Split,
    Profile(usize),
    Picture(usize),
    Look(usize),
    Relaunch,
}

const LEFT: f32 = 24.0;
const LEFT_WIDTH: f32 = 316.0;
const RIGHT: f32 = 360.0;
const RIGHT_WIDTH: f32 = 676.0;
const RADIUS: f32 = 6.0;
const GAP: f32 = 10.0;

const fn text(size: f32) -> TextStyle {
    TextStyle::new(Face::Regular, size)
}
const fn strong(size: f32) -> TextStyle {
    TextStyle::new(Face::SemiBold, size)
}

fn card(i: usize, count: usize, y: f32) -> Rect {
    let width = (RIGHT_WIDTH - GAP * (count.max(1) - 1) as f32) / count.max(1) as f32;
    Rect::new(RIGHT + i as f32 * (width + GAP), y, width, 86.0)
}

const POWER: Rect = Rect::new(LEFT, 72.0, LEFT_WIDTH, 96.0);
const SPLIT: Rect = Rect::new(LEFT, 178.0, LEFT_WIDTH, 46.0);
const FIGURES: Rect = Rect::new(LEFT, 234.0, LEFT_WIDTH, 338.0);
const CLOSE: Rect = Rect::new(1004.0, 12.0, 32.0, 32.0);
const PROFILES_Y: f32 = 98.0;
const PICTURES_Y: f32 = 226.0;
const LOST: &str = "What you did not save is lost. Press again to go.";
const RELAUNCH: Rect = Rect::new(RIGHT + RIGHT_WIDTH - 168.0, 320.0, 168.0, 32.0);

fn look(i: usize) -> Rect {
    Rect::new(RIGHT + 116.0 + i as f32 * 114.0, RELAUNCH.y, 108.0, RELAUNCH.height)
}

impl PathTracingView {
    fn places(&self) -> impl Iterator<Item = (Target, Rect)> + '_ {
        let profiles = self.profiles.len();
        let pictures = self.pictures.len();
        [(Target::Close, CLOSE), (Target::Power, POWER), (Target::Split, SPLIT)]
            .into_iter()
            .chain((0..profiles).map(move |i| (Target::Profile(i), card(i, profiles, PROFILES_Y))))
            .chain((0..pictures).map(move |i| (Target::Picture(i), card(i, pictures, PICTURES_Y))))
            .chain((0..self.looks.len()).map(|i| (Target::Look(i), look(i))))
            .chain(self.launcher.then_some((Target::Relaunch, RELAUNCH)))
    }

    /// What is at `at`, in design units from the panel's top left corner.
    pub fn target(&self, at: Point) -> Option<Target> {
        self.places().find(|(_, rect)| rect.contains(at)).map(|(target, _)| target)
    }

    /// Where the arrows lead from the focus: `x` and `y` are -1, 0 or 1.
    pub fn step(&self, x: i32, y: i32) -> Target {
        let mut rows: Vec<Vec<Target>> = vec![
            vec![Target::Power],
            vec![Target::Split],
            (0..self.profiles.len()).map(Target::Profile).collect(),
            (0..self.pictures.len()).map(Target::Picture).collect(),
        ];
        if self.launcher {
            rows.push((0..self.looks.len()).map(Target::Look).chain([Target::Relaunch]).collect());
        }
        rows.retain(|row| !row.is_empty());
        let at = self.focus.unwrap_or(Target::Power);
        let (row, column) = rows
            .iter()
            .enumerate()
            .find_map(|(r, row)| row.iter().position(|&t| t == at).map(|c| (r, c)))
            .unwrap_or((0, 0));
        if x != 0 {
            let row = &rows[row];
            return row[(column as i32 + x).clamp(0, row.len() as i32 - 1) as usize];
        }
        let next = (row as i32 + y).rem_euclid(rows.len() as i32) as usize;
        // Into a row of cards: onto the one that is on.
        let onto = match rows[next][0] {
            Target::Profile(_) => self.profile.unwrap_or(0),
            Target::Picture(_) => self.picked,
            Target::Look(_) => rows[next].len() - 1,
            _ => 0,
        };
        rows[next][onto.min(rows[next].len() - 1)]
    }

    pub fn draw(&self, scale: f32, opacity: u32) -> Picture {
        // It is read, not looked through.
        let mut canvas = Canvas::panel(SIZE, scale, COLOURS.bg, opacity.max(88));
        let c = &mut canvas;
        self.header(c);
        self.power(c);
        self.figures(c);
        self.choices(c);
        self.keys(c);
        self.takes(c);
        self.footer(c);
        for (target, rect) in self.places() {
            if self.focus == Some(target) && target != Target::Close {
                c.outline(Rect::new(rect.x - 2.0, rect.y - 2.0, rect.width + 4.0, rect.height + 4.0), RADIUS + 2.0, 2.0, COLOURS.fg);
            }
        }
        canvas.finish(10.0)
    }

    fn plate(&self, c: &mut Canvas, target: Target, rect: Rect, on: bool) {
        let colour = match (on, self.hover == Some(target)) {
            (true, _) => COLOURS.accent,
            (false, true) => COLOURS.hover,
            (false, false) => COLOURS.surface,
        };
        c.rounded(rect, RADIUS, colour);
    }

    fn header(&self, c: &mut Canvas) {
        c.fill(Rect::new(0.0, 0.0, SIZE.width, 56.0), COLOURS.panel);
        let style = TextStyle::new(Face::Bold, 20.0);
        let width = c.text(Point::new(LEFT, text::baseline(28.0, style)), "Path tracing", style, COLOURS.fg);
        c.text(Point::new(LEFT + width + 14.0, text::baseline(29.0, text(13.0))), &self.version, text(13.0), COLOURS.subtle);
        if self.hover == Some(Target::Close) {
            c.rounded(CLOSE, RADIUS, COLOURS.hover);
        }
        let (m, r) = (CLOSE.center(), 6.0);
        for side in [-1.0, 1.0] {
            c.line(&[Point::new(m.x - r, m.y - r * side), Point::new(m.x + r, m.y + r * side)], 2.0, COLOURS.muted);
        }
    }

    fn power(&self, c: &mut Canvas) {
        let plate = |target| if self.hover == Some(target) { COLOURS.hover } else { COLOURS.panel };
        c.rounded(POWER, RADIUS, plate(Target::Power));
        let (state, colour) = match (self.on, self.running) {
            (true, _) if self.hindered.is_some() => ("Paused", COLOURS.warn),
            (true, true) => ("On", COLOURS.ok),
            (true, false) => ("Starting", COLOURS.warn),
            _ => ("Off", COLOURS.muted),
        };
        let big = TextStyle::new(Face::Bold, 32.0);
        let x = POWER.x + 18.0;
        c.text(Point::new(x, POWER.y + 45.0), state, big, colour);
        widgets::switch(c, &COLOURS, Rect::new(POWER.right() - 72.0, POWER.y + 21.0, 54.0, 28.0), self.on);
        let line = match (self.on, self.running) {
            (true, _) if self.hindered.is_some() => self.hindered.as_deref().unwrap_or_default(),
            (true, true) => "Sun, sky, lamps, bounces and mirrors are traced",
            (true, false) => "Waiting for the world to load",
            _ => "The game's own light and mirrors",
        };
        c.text(Point::new(x, POWER.y + 76.0), &text::fit(line, text(13.0), POWER.width - 36.0), text(13.0), COLOURS.muted);

        c.rounded(SPLIT, RADIUS, plate(Target::Split));
        let y = text::baseline(SPLIT.center().y, strong(14.0));
        c.text(Point::new(x, y), "Side by side", strong(14.0), COLOURS.fg);
        c.text(Point::new(x + 96.0, y), "left: without", text(12.0), COLOURS.subtle);
        widgets::switch(c, &COLOURS, Rect::new(SPLIT.right() - 60.0, SPLIT.center().y - 11.0, 42.0, 22.0), self.split);
    }

    fn figures(&self, c: &mut Canvas) {
        c.rounded(FIGURES, RADIUS, COLOURS.panel);
        let (x, right) = (FIGURES.x + 18.0, FIGURES.right() - 18.0);
        let big = TextStyle::new(Face::Bold, 40.0);
        let fps = self.fps.filter(|v| v.is_finite() && *v > 0.0);
        let shown = fps.map_or("--".to_owned(), |v| format!("{v:.0}"));
        let width = c.text(Point::new(x, FIGURES.y + 50.0), &shown, big, COLOURS.fg);
        c.text(Point::new(x + width + 8.0, FIGURES.y + 50.0), "FPS", strong(15.0), COLOURS.muted);
        if let Some(v) = fps {
            let ms = format!("{:.1} ms a frame", 1000.0 / v);
            c.text(Point::new(right - text::measure(&ms, text(13.0)), FIGURES.y + 50.0), &ms, text(13.0), COLOURS.muted);
        }
        let mut y = FIGURES.y + 82.0;
        if let Some(vram) = self.vram.as_ref().filter(|v| v.budget > 0) {
            let gb = |bytes: u64| bytes as f64 / f64::from(1 << 30);
            let used = vram.used as f32 / vram.budget as f32;
            c.text(Point::new(x, y), "Video memory", text(13.0), COLOURS.muted);
            let value = format!("{:.1} of {:.1} GB", gb(vram.used), gb(vram.budget));
            c.text(Point::new(right - text::measure(&value, strong(13.0)), y), &value, strong(13.0), COLOURS.fg);
            let bar = Rect::new(x, y + 9.0, right - x, 6.0);
            c.rounded(bar, 3.0, COLOURS.line_strong);
            let colour = if used > 0.98 { COLOURS.warn } else { COLOURS.accent };
            c.rounded(Rect { width: (bar.width * used.clamp(0.0, 1.0)).max(6.0), ..bar }, 3.0, colour);
            y += 40.0;
        }
        for (what, value) in &self.stats {
            let width = c.text(Point::new(x, y), what, text(13.0), COLOURS.muted);
            let value = text::fit(value, strong(13.0), right - x - width - 12.0);
            c.text(Point::new(right - text::measure(&value, strong(13.0)), y), &value, strong(13.0), COLOURS.fg);
            y += 25.0;
        }
    }

    fn choice(&self, c: &mut Canvas, target: Target, rect: Rect, what: &Choice, on: bool, note: Option<&str>) {
        self.plate(c, target, rect, on);
        let (fg, muted) = if on { (COLOURS.on_accent, COLOURS.on_accent.mix(COLOURS.accent, 0.2)) } else { (COLOURS.fg, COLOURS.muted) };
        let x = rect.x + 14.0;
        c.text(Point::new(x, rect.y + 27.0), &what.name, strong(16.0), fg);
        if let Some(note) = note {
            c.text(Point::new(rect.right() - 12.0 - text::measure(note, text(11.0)), rect.y + 26.0), note, text(11.0), muted);
        }
        for (i, line) in text::wrap(&what.line, text(12.0), rect.width - 26.0, 2).iter().enumerate() {
            c.text(Point::new(x, rect.y + 48.0 + 16.0 * i as f32), line, text(12.0), muted);
        }
    }

    fn title(&self, c: &mut Canvas, y: f32, title: &str, note: &str) {
        let width = c.text(Point::new(RIGHT, y), title, strong(15.0), COLOURS.fg);
        c.text(Point::new(RIGHT + width + 12.0, y), note, text(13.0), COLOURS.subtle);
    }

    fn choices(&self, c: &mut Canvas) {
        self.title(c, 88.0, "Profile", "changes at once, no restart");
        for (i, what) in self.profiles.iter().enumerate() {
            self.choice(c, Target::Profile(i), card(i, self.profiles.len(), PROFILES_Y), what, self.profile == Some(i), None);
        }
        let choice = !self.looks.is_empty();
        if choice && self.sure {
            let width = c.text(Point::new(RIGHT, 216.0), "Picture", strong(15.0), COLOURS.fg);
            c.text(Point::new(RIGHT + width + 12.0, 216.0), LOST, text(13.0), COLOURS.warn);
        } else {
            self.title(c, 216.0, "Picture", if choice { "the game has to start again: save first" } else { "the game has to start again" });
        }
        for (i, what) in self.pictures.iter().enumerate() {
            let note = (self.picture == Some(i)).then_some("now");
            self.choice(c, Target::Picture(i), card(i, self.pictures.len(), PICTURES_Y), what, self.picked == i, note);
        }
        let middle = RELAUNCH.center().y;
        let name = self.pictures.get(self.picked).map_or("", |p| p.name.as_str());
        let (line, colour) = if !self.launcher {
            ("To change it, use Upscaling mode in F10. Quality is recommended.".to_owned(), COLOURS.subtle)
        } else if self.sure {
            (LOST.to_owned(), COLOURS.warn)
        } else {
            (format!("Save your game first, then start again in {name}."), COLOURS.muted)
        };
        let most = if self.launcher { RIGHT_WIDTH - RELAUNCH.width - 16.0 } else { RIGHT_WIDTH };
        if choice {
            c.text(Point::new(RIGHT, text::baseline(middle, strong(13.0))), "Settings", strong(13.0), COLOURS.fg);
            c.text(Point::new(RIGHT, 369.0), &text::fit(&self.about, text(13.0), RIGHT_WIDTH), text(13.0), COLOURS.muted);
            for (i, name) in self.looks.iter().enumerate() {
                let (rect, on) = (look(i), self.look == i);
                self.plate(c, Target::Look(i), rect, on);
                let x = rect.center().x - text::measure(name, strong(13.0)) / 2.0;
                c.text(Point::new(x, text::baseline(middle, strong(13.0))), name, strong(13.0), if on { COLOURS.on_accent } else { COLOURS.fg });
            }
        } else {
            c.text(Point::new(RIGHT, text::baseline(middle, text(13.0))), &text::fit(&line, text(13.0), most), text(13.0), colour);
        }
        if self.launcher {
            let (fill, ink) = match (self.sure, self.hover == Some(Target::Relaunch)) {
                (true, _) => (COLOURS.warn, COLOURS.on_warn),
                (_, true) => (COLOURS.hover, COLOURS.fg),
                _ => (COLOURS.surface, COLOURS.fg),
            };
            c.rounded(RELAUNCH, RADIUS, fill);
            let label = if self.sure { "Close and restart" } else { "Restart the game" };
            let x = RELAUNCH.center().x - text::measure(label, strong(14.0)) / 2.0;
            c.text(Point::new(x, text::baseline(middle, strong(14.0))), label, strong(14.0), ink);
        }
    }

    fn keys(&self, c: &mut Canvas) {
        let area = Rect::new(RIGHT, 379.0, RIGHT_WIDTH, 84.0);
        c.rounded(area, RADIUS, COLOURS.panel);
        let column = (area.width - 12.0) / 3.0;
        for (i, (key, what)) in self.keys.iter().take(9).enumerate() {
            let at = Point::new(area.x + 14.0 + column * (i / 3) as f32, area.y + 17.0 + 25.0 * (i % 3) as f32);
            let cap = Rect::new(at.x, at.y - 11.0, 38.0, 22.0);
            c.rounded(cap, 4.0, COLOURS.surface);
            c.text(Point::new(cap.center().x - text::measure(key, strong(12.0)) / 2.0, text::baseline(at.y, strong(12.0))), key, strong(12.0), COLOURS.fg);
            let what = text::fit(what, text(13.0), column - 58.0);
            c.text(Point::new(cap.right() + 12.0, text::baseline(at.y, text(13.0))), &what, text(13.0), COLOURS.muted);
        }
    }

    fn takes(&self, c: &mut Canvas) {
        let note = if self.on { "each one, with its reason: F10, Path tracing" } else { "none while it is off: yours count" };
        self.title(c, 484.0, "Settings it takes over", note);
        let area = Rect::new(RIGHT, 494.0, RIGHT_WIDTH, 78.0);
        c.rounded(area, RADIUS, COLOURS.panel);
        for (i, (how, which)) in self.takes.iter().take(4).enumerate() {
            let y = text::baseline(area.y + 12.0 + 18.0 * i as f32, text(12.5));
            c.text(Point::new(area.x + 14.0, y), how, strong(12.5), if self.on { COLOURS.fg } else { COLOURS.subtle });
            let which = text::fit(which, text(12.5), area.width - 132.0);
            c.text(Point::new(area.x + 112.0, y), &which, text(12.5), if self.on { COLOURS.muted } else { COLOURS.subtle });
        }
    }

    fn footer(&self, c: &mut Canvas) {
        let y = text::baseline(602.0, text(13.0));
        if let Some((status, wrong)) = &self.status {
            c.text(Point::new(LEFT, y), &text::fit(status, text(13.0), 560.0), text(13.0), if *wrong { COLOURS.danger } else { COLOURS.ok });
        }
        let hint = "Arrows or mouse to move, Enter to choose, Esc to close";
        c.text(Point::new(SIZE.width - LEFT - text::measure(hint, text(13.0)), y), hint, text(13.0), COLOURS.subtle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> PathTracingView {
        let choices = |names: &[&str]| names.iter().map(|n| Choice { name: (*n).into(), line: "a line".into() }).collect();
        PathTracingView {
            on: true,
            running: true,
            hindered: None,
            profiles: choices(&["Light", "Normal", "High", "Max"]),
            profile: Some(1),
            pictures: choices(&["Performance", "Balanced", "Quality", "DLAA"]),
            picked: 2,
            launcher: true,
            looks: vec!["Optimised".into(), "Your own".into()],
            ..Default::default()
        }
    }

    #[test]
    fn every_place_is_found_and_none_lies_on_another() {
        let v = view();
        let places: Vec<_> = v.places().collect();
        for (i, (target, rect)) in places.iter().enumerate() {
            assert_eq!(v.target(rect.center()), Some(*target));
            assert!(rect.right() <= SIZE.width && rect.bottom() <= SIZE.height, "{target:?}");
            for (_, other) in &places[i + 1..] {
                let both = rect.intersect(*other);
                assert!(both.width <= 0.0 || both.height <= 0.0, "{target:?}");
            }
        }
        assert_eq!(v.target(Point::new(2.0, 2.0)), None);
    }

    #[test]
    fn arrows_reach_everything_and_come_back() {
        let mut v = view();
        v.focus = Some(Target::Power);
        let mut met = vec![];
        for _ in 0..5 {
            met.push(v.focus.unwrap());
            v.focus = Some(v.step(0, 1));
        }
        assert_eq!(met, [Target::Power, Target::Split, Target::Profile(1), Target::Picture(2), Target::Relaunch]);
        assert_eq!(v.focus, Some(Target::Power));
        v.focus = Some(Target::Profile(3));
        assert_eq!(v.step(1, 0), Target::Profile(3));
        assert_eq!(v.step(-1, 0), Target::Profile(2));
        v.focus = Some(Target::Relaunch);
        assert_eq!((v.step(-1, 0), v.step(1, 0)), (Target::Look(1), Target::Relaunch));
        v.focus = Some(Target::Look(1));
        assert_eq!((v.step(-1, 0), v.step(0, -1)), (Target::Look(0), Target::Picture(2)));
        v.looks.clear();
        v.launcher = false;
        v.focus = Some(Target::Picture(0));
        assert_eq!(v.step(0, 1), Target::Power);
    }

    #[test]
    fn it_draws_without_a_figure_and_at_any_size() {
        for scale in [0.5, 1.0, 1.6, 2.4] {
            let picture = PathTracingView::default().draw(scale, 80);
            assert_eq!(picture.width, (SIZE.width * scale).round() as u32);
        }
    }
}
