//! F1: the menu of the path tracing. It takes the input as F10 does, one of the
//! two at a time, and is closed by the same rules.

use super::*;
use larp_gpu::path_tracing::{self as tracing_, PROFILES};
use larp_overlay::pathtracing::{Choice, PathTracingView, Target as At};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

const F1: u8 = 0x70;
/// Of the path tracing, as its pack is named.
pub(super) const VERSION: &str = "0.3.4";
/// The pictures the launcher can start the game with: its word for each, a name,
/// a line, and from which part of the shown size on it is that one.
pub(super) const PICTURES: [(&str, &str, &str, f32); 4] = [
    ("performance", "Performance", "Half size, most FPS", 0.0),
    ("balanced", "Balanced", "58 % size, more FPS", 0.54),
    ("quality", "Quality", "67 % size, recommended", 0.62),
    ("dlaa", "DLAA", "Full size, for 12 GB cards", 0.95),
];
/// The VODKA settings the launcher can start the game with: its word for each, and a name.
pub(super) const LOOKS: [(&str, &str); 2] = [("pathtracing", "Optimised"), ("mine", "Your own")];
/// What sets them apart.
pub(super) const ABOUT: &str = "Optimised: lights on Low, more FPS. Your own: only to compare. Path tracing goes over both.";
/// DLAA goes up to this many pixels.
pub(super) const DLAA_MOST: u32 = 4_980_736;
const KEYS: [(&str, &str); 9] = [
    ("F1", "This menu"),
    ("F2", "Side by side"),
    ("F3", "Path tracing on or off"),
    ("F5", "On-foot controls"),
    ("F6", "Lock or free the cursor"),
    ("F7", "First person view"),
    ("F8", "Camera behind vehicles"),
    ("F9", "Performance panel"),
    ("F10", "All settings"),
];

/// What it does to VODKA's settings, in short; the tab in F10 has each of them
/// ([`larp_gpu::path_tracing::TAKEN`]).
const TAKES: [(&str, &str); 4] = [
    ("Forced on", "Ray Reconstruction. Upscaling must be DLSS"),
    ("Switched off", "The game's global illumination and reflections, and Neural Rendering"),
    ("Replaced", "Sun shadows, local light shadows, water lighting near you"),
    ("Keep off", "Frame generation, Raw reflections. Soft shadows: Low"),
];

struct Menu {
    open: bool,
    key: bool,
    held: u32,
    picked: Option<usize>,
    look: Option<usize>,
    sure: bool,
    focus: Option<At>,
    hover: Option<At>,
    status: Option<(String, bool)>,
    shown: Option<PathTracingView>,
    sampled: Option<Instant>,
    stats: (Option<f32>, Option<Vram>),
}

fn menu() -> MutexGuard<'static, Menu> {
    static MENU: Mutex<Menu> = Mutex::new(Menu {
        open: false, key: false, held: 0, picked: None, look: None, sure: false, focus: None, hover: None,
        status: None, shown: None, sampled: None, stats: (None, None),
    });
    MENU.lock().unwrap_or_else(|e| e.into_inner())
}

/// VIPT's own package can start the game again from here, through a PowerShell
/// script named in the environment. Vodka Continued has no such script and starts
/// no programs from a menu, so there is never one.
pub(super) fn launcher() -> Option<PathBuf> {
    None
}

/// Which of [`LOOKS`] this game was started with; `None` if there is no choice.
pub(super) fn look() -> Option<usize> {
    let word = std::env::var("VODKA_PT_SETTINGS").ok().filter(|_| launcher().is_some())?;
    LOOKS.iter().position(|l| l.0 == word)
}

/// Another window is in front: it stays, and takes nothing. False if it is closed.
pub(super) fn suspend() -> bool {
    let mut m = menu();
    // What is still down on return is not a new press.
    (m.held, m.key) = (!0, true);
    pointer::cancel();
    m.open
}

/// F10 checks the run override both when editing and when saving a choice.
/// Neural Rendering has no environment variable of its own. Pin only the
/// effective value for the duration of the VODKA_PT_FULL override.
fn pin_neural_rendering(s: &mut State, active: bool) -> bool {
    const ITEM: Item = Item::Option("neural_rendering");
    const WHY: &str = "Neural Rendering is off while path tracing runs. Press F3 to turn path tracing off.";
    let Some(opt) = s.opts.iter_mut().find(|o| o.def.key == "neural_rendering" && o.def.env.is_none()) else { return false };
    let mut dirty = opt.env.is_some() != active;
    if dirty {
        opt.env = active.then(|| ("off".into(), 0.0));
        if active && s.menu.shown_index(ITEM).is_some() {
            s.menu.pending = None;
        }
    }
    if active && s.menu.open && s.menu.selected() == Some(ITEM) {
        if s.menu.status.is_none() {
            s.menu.report(Ok(()), WHY);
            dirty = true;
        }
    } else if s.menu.status.as_ref().is_some_and(|status| status.text == WHY) {
        s.menu.status = None;
        dirty = true;
    }
    dirty
}

/// The menu's share of a poll: `None` leaves it to F10, else whether the title
/// is to get nothing of it.
pub(super) fn poll(s: &mut State, held: u32, raw_vks: &[u8], now: Instant) -> Option<bool> {
    if tracing_::there() && pin_neural_rendering(s, tracing_::sync_neural_rendering()) && s.menu.open {
        view::refresh(s, now, true);
    }
    let mut m = menu();
    let key = raw_vks.contains(&F1);
    // (the exchange first: letting go of the key has to be noted too)
    let pressed = !std::mem::replace(&mut m.key, key) && key;
    if !m.open {
        // Someone who gave F10's part to F1 keeps it there.
        if !pressed || crate::modules::gameinput::menu_key() == F1 || tracing_::status().is_none() {
            return None;
        }
        if s.menu.open {
            act(s, Action::Close(0), now);
        }
        *m = Menu {
            open: true, key: true, held, picked: None, look: None, sure: false, focus: None, hover: None,
            status: None, shown: None, sampled: None, stats: (None, None),
        };
        s.menu.held = held;
        s.menu.swallow = None;
        s.menu.repeat = None;
        pointer::set_open(true);
        refresh(&mut m, now, true);
        return Some(true);
    }
    let mut fresh = held & !m.held & !BACK_SOURCES;
    let back = held & BACK_SOURCES != 0 && m.held & BACK_SOURCES == 0;
    m.held = held;
    let toggle = fresh & TOGGLE != 0;
    if pressed || back || toggle {
        m.open = false;
        m.shown = None;
        // What closed it must not reach the title, nor be new to F10; F10's own
        // key opens that one instead.
        s.menu.held = if toggle { held & !TOGGLE } else { held };
        input::close(s, BACK_SOURCES, now);
        return (!toggle).then_some(true);
    }
    s.menu.held = held;
    fresh = input::repeat(&mut s.menu, held, fresh, now);
    let mut dirty = false;
    let along = |more: u32, less: u32| i32::from(fresh & more != 0) - i32::from(fresh & less != 0);
    let (x, y) = (along(RIGHT, LEFT), along(DOWN, UP));
    if x != 0 || y != 0 {
        if let Some(view) = &m.shown {
            m.focus = Some(if m.focus.is_none() { At::Power } else { view.step(x, y) });
        }
        m.hover = None;
        dirty = true;
    } else if fresh & CONFIRM != 0 {
        if let Some(at) = m.focus {
            choose(&mut m, at, true);
            dirty = true;
        }
    } else if let Some(p) = pointer::take() {
        let at = overlay::settings_transform().map(|t| t.point(p.at));
        let on = at.and_then(|at| m.shown.as_ref()?.target(at));
        if p.moved || p.pressed {
            dirty |= std::mem::replace(&mut m.hover, on) != on;
        }
        if p.pressed {
            m.focus = None;
            dirty = true;
            match on {
                Some(At::Close) => {
                    m.open = false;
                    m.shown = None;
                    input::close(s, BACK_SOURCES, now);
                    return Some(true);
                }
                Some(at) => choose(&mut m, at, false),
                None => m.sure = false,
            }
        }
    }
    refresh(&mut m, now, dirty);
    Some(true)
}

fn choose(m: &mut Menu, at: At, by_key: bool) {
    let Some(status) = tracing_::status() else { return };
    if at != At::Relaunch {
        m.sure = false;
    }
    m.status = None;
    match at {
        At::Close => (),
        At::Power => {
            tracing_::turn(!status.on);
            m.status = Some((format!("Path tracing {}", if status.on { "off" } else { "on" }), false));
        }
        At::Split => tracing_::side_by_side(!status.split),
        At::Profile(i) => {
            tracing_::take(i);
            m.status = PROFILES.get(i).map(|p| (format!("Profile: {}", p.0), false));
        }
        At::Picture(i) => {
            if PICTURES[i].0 == "dlaa" && status.sizes.is_some_and(|[_, _, w, h]| w * h > DLAA_MOST) {
                m.status = Some(("DLAA goes up to 2560 x 1440 (3440 x 1440 on wide screens).".into(), true));
                return;
            }
            m.picked = Some(i);
            if by_key && launcher().is_some() {
                m.focus = Some(At::Relaunch);
            }
        }
        At::Look(i) => m.look = Some(i),
        At::Relaunch if !m.sure => m.sure = true,
        At::Relaunch => {
            m.sure = false;
            let picture = m.picked.or_else(|| picture(status.sizes)).unwrap_or(2);
            let profile = status.profile.map_or("normal".into(), |i| PROFILES[i].0.to_lowercase());
            m.status = Some(match relaunch(&profile, PICTURES[picture].0, m.look) {
                Ok(()) => ("The game closes and starts again...".into(), false),
                Err(why) => (format!("Not restarted: {why}"), true),
            });
        }
    }
}

/// Whether the launcher starts this picture with its large program, which takes
/// more memory: DLAA, and at 4K all but Performance.
pub(super) fn large(which: usize, sizes: Option<[u32; 4]>) -> bool {
    const PART: [f32; 4] = [0.25, 0.34, 0.4475, 1.0];
    PICTURES[which].0 == "dlaa" || sizes.is_some_and(|[_, _, w, h]| (w * h) as f32 * PART[which] > 2_097_152.0)
}

/// What is said of a picture, for this screen.
pub(super) fn line_of(which: usize, sizes: Option<[u32; 4]>) -> String {
    let (key, _, line, _) = PICTURES[which];
    match line.split_once(',') {
        Some((size, _)) if key != "dlaa" && large(which, sizes) => format!("{size}, for 12 GB cards"),
        _ => line.to_owned(),
    }
}

/// Which of [`PICTURES`] this size is.
pub(super) fn picture(sizes: Option<[u32; 4]>) -> Option<usize> {
    let [w, _, shown, _] = sizes.filter(|s| s.iter().all(|v| *v != 0))?;
    let part = w as f32 / shown as f32;
    PICTURES.iter().rposition(|p| part >= p.3)
}

/// Left out with the package's launcher, see [`launcher`].
pub(super) fn relaunch(_profile: &str, _picture: &str, _look: Option<usize>) -> Result<(), String> {
    Err("choose the picture under Upscaling mode in F10".into())
}

fn refresh(m: &mut Menu, now: Instant, dirty: bool) {
    let due = m.sampled.is_none_or(|t| now.duration_since(t) >= Duration::from_millis(500));
    if !dirty && !due {
        return;
    }
    if due {
        let stats = overlay::settings_stats();
        // The first sample has no rate yet.
        m.stats = (stats.0.or(m.stats.0), stats.1);
        m.sampled = Some(now);
    }
    let Some(status) = tracing_::status() else { return };
    let current = picture(status.sizes);
    let picked = *m.picked.get_or_insert(current.unwrap_or(2));
    let size = |w: u32, h: u32| format!("{w} x {h}");
    let mut stats = vec![];
    if let Some([w, h, to_w, to_h]) = status.sizes {
        stats.push(("Rendered at".to_owned(), size(w, h)));
        stats.push(("Shown at".to_owned(), size(to_w, to_h)));
    }
    if let Some(i) = current {
        let name = PICTURES[i].1;
        stats.push(("Upscaling".to_owned(), if i == 3 { name.to_owned() } else { format!("DLSS {name}") }));
    }
    stats.push(("Denoiser".to_owned(), if status.denoised { "Ray Reconstruction" } else { "Not running" }.to_owned()));
    let paths = if !status.on {
        "None".to_owned()
    } else {
        format!("{}, up to {} bounces", status.paths, status.bounces)
    };
    stats.push(("Paths a pixel".to_owned(), paths));
    if let Some(busy) = status.busy {
        stats.push(("Graphics card".to_owned(), format!("{busy:.0} % busy")));
    }
    let view = PathTracingView {
        version: format!("VIPT {VERSION} by noasden, in Vodka Continued {}", overlay::version()),
        on: status.on,
        running: status.running,
        hindered: status.hindered.map(str::to_owned),
        split: status.split,
        fps: m.stats.0,
        vram: m.stats.1.clone(),
        stats,
        profiles: PROFILES.iter().map(|p| Choice { name: p.0.into(), line: p.1.into() }).collect(),
        profile: status.profile,
        pictures: PICTURES.iter().enumerate().map(|(i, p)| Choice { name: p.1.into(), line: line_of(i, status.sizes) }).collect(),
        picture: current,
        looks: if look().is_some() { LOOKS.iter().map(|l| l.1.into()).collect() } else { vec![] },
        look: m.look.or_else(look).unwrap_or(0),
        about: ABOUT.into(),
        picked,
        launcher: launcher().is_some(),
        sure: m.sure,
        takes: TAKES.iter().map(|t| (t.0.into(), t.1.into())).collect(),
        keys: KEYS.iter().map(|k| (k.0.into(), k.1.into())).collect(),
        status: m.status.clone(),
        focus: m.focus,
        hover: m.hover,
    };
    if m.shown.as_ref() != Some(&view) {
        overlay::show_path_tracing(view.clone());
        m.shown = Some(view);
    }
}

#[test]
fn neural_rendering_pin_blocks_f10_without_changing_the_saved_choice() {
    use crate::settings::{file, options};
    use larp_overlay::settings::{Control, Row};

    if !super::tests::isolated(&[("VODKA_PT_FULL", "1")]) { return }
    let mut s = super::tests::closed_menu();
    let ini = "[picture]\nneural_rendering = on\n";
    s.path = std::env::temp_dir().join(format!("larp-pt-nr-{}.ini", std::process::id()));
    std::fs::write(&s.path, ini).unwrap();
    s.file = file::File::parse(ini);
    s.opts = options(&s.path, &s.file);
    s.menu.open = true;
    let item = Item::Option("neural_rendering");
    let now = Instant::now();
    let row = |s: &mut State| {
        let view = view::build(s);
        let Row::Setting(row) = &view.rows[view.selected] else { panic!() };
        row.control.clone()
    };
    assert!(act(&mut s, Action::Select(item), now));
    assert_eq!(row(&mut s), Control::Switch(true));
    assert!(act(&mut s, Action::Press, now));
    assert!(s.menu.pending.is_some());
    assert!(pin_neural_rendering(&mut s, true));
    assert!(s.menu.pending.is_none());
    assert!(s.menu.status.as_ref().unwrap().text.contains("path tracing"));
    assert_eq!(row(&mut s), Control::Fixed("Off".into()));
    for action in [Action::Press, Action::Step(1), Action::Reset] {
        assert!(!act(&mut s, action, now));
    }
    let i = tracing_::TAKEN.iter().position(|row| row.0 == "neural_rendering").unwrap();
    let line = tracing_tab::Line::Taken(i as u8);
    assert_eq!(tracing_tab::info(&s, line).facts[0].1, "On");
    assert_eq!(std::fs::read_to_string(&s.path).unwrap(), ini);
    // No shaders in this process. The next poll restores the switch while PT waits.
    assert!(tracing_::status().unwrap().hindered.is_some());
    assert_eq!(poll(&mut s, 0, &[], now), None);
    assert!(s.menu.status.is_none());
    assert_eq!(row(&mut s), Control::Switch(true));
    assert_eq!(tracing_tab::setting(&s, line).control, Control::Fixed("As you set it".into()));
    assert!(act(&mut s, Action::Press, now));
    assert!(act(&mut s, Action::Release, now));
    assert_eq!(row(&mut s), Control::Switch(false));
    assert!(std::fs::read_to_string(&s.path).unwrap().contains("neural_rendering = off"));
    std::fs::remove_file(s.path).unwrap();
}

#[test]
fn a_size_tells_its_picture() {
    let of = |w, h| picture(Some([w, h, 2560, 1440])).map(|i| PICTURES[i].0);
    assert_eq!(of(1280, 720), Some("performance"));
    assert_eq!(of(1488, 840), Some("balanced"));
    assert_eq!(of(1712, 960), Some("quality"));
    assert_eq!(of(2560, 1440), Some("dlaa"));
    assert_eq!(picture(Some([0, 0, 0, 0])), None);
    let heavy = |w, h| [0, 1, 2, 3].map(|i| large(i, Some([1, 1, w, h])));
    assert_eq!(heavy(2560, 1440), [false, false, false, true]);
    assert_eq!(heavy(3440, 1440), [false, false, true, true]);
    assert_eq!(heavy(3840, 2160), [false, true, true, true]);
    assert_eq!(line_of(2, Some([1, 1, 2560, 1440])), PICTURES[2].2);
    assert_eq!(line_of(2, Some([1, 1, 3840, 2160])), "67 % size, for 12 GB cards");
}

/// The key goes through what every poll of the input does, focus included.
#[test]
fn f1_opens_and_closes_it_every_time() {
    if !super::tests::isolated(&[("VODKA_PT_FULL", "1")]) {
        return;
    }
    let mut s = super::tests::closed_menu();
    let now = Instant::now();
    let press = |s: &mut State| {
        let down = poll(s, 0, &[F1], now);
        let held = poll(s, 0, &[F1], now);
        let open = menu().open;
        poll(s, 0, &[], now);
        (down, held, open)
    };
    // The launcher's window is in front while the game starts.
    assert!(!suspend());
    assert_eq!(poll(&mut s, 0, &[], now), None);
    for _ in 0..3 {
        assert_eq!(press(&mut s), (Some(true), Some(true), true));
        assert_eq!(press(&mut s).2, false);
    }
    // The title gets none of the three keys.
    use crate::modules::gameinput::{path_tracing_key, shortcut};
    assert!([0x70, 0x71, 0x72].into_iter().all(|vk| path_tracing_key(vk) && shortcut(vk)));
    assert!(!path_tracing_key(0x73) && !shortcut(0x73));
    // F1 held while the player comes back is not a press.
    assert!(!suspend());
    assert_eq!(poll(&mut s, 0, &[F1], now), None);
    assert!(!menu().open);
}
