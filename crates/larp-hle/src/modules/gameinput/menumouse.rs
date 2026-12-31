//! The mouse on the title's menus and map, ported from Darner's
//! `gameinput.rs` (v2026.12.04.01): the system cursor shows and points.
//!
//! On a menu the item under the cursor is selected (`mouselook`'s screen
//! hook), left click is A on it (once the menu has selected it), right
//! click B, the wheel the d-pad's up and
//! down, the side buttons the shoulders. On the map the cursor is the map's
//! own: dragging with the left (or middle) button pans it 1:1, the wheel
//! zooms about the cursor, a left click (no drag) is A (a waypoint), right
//! click B, a middle click X.
//!
//! The window's thread feeds it (`window_message`), the poll takes the pad
//! it makes (`pad`), the title's map and menu threads take the cursor, drag
//! and zoom (`mouselook`).

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

use super::{A, B, DOWN, LEFT_SHOULDER, PadState, RIGHT_SHOULDER, UP, X};

/// What the mouse is for now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiMode {
    /// The world (or F10, or no hooks): not the menus'.
    #[default]
    None,
    Menu,
    Map,
}

/// Drag past this (squared pixels) before the map pans.
const DRAG_THRESHOLD_SQ: i32 = 16;
// WM_MOUSEMOVE carries the button state at the time of the move.
const MK_LBUTTON: usize = 0x0001;
const MK_MBUTTON: usize = 0x0010;
/// Client-pixel motion squared required on the open map before mouse takes over the map cursor
/// (ignores stationary/synthetic `WM_MOUSEMOVE` messages when a gamepad user opens the map).
const MAP_CURSOR_ACTIVATE_SQ: i32 = 4;
/// How long a click's button is pressed.
const PULSE: Duration = Duration::from_millis(80);
/// A click on a menu waits for the menu to select the item under the cursor
/// (its screen hook takes the cursor) and then this long, a frame at 30 fps,
/// before A: an A in the same frame as the selection can go to the item
/// selected before, or to none.
const CLICK_SETTLE: Duration = Duration::from_millis(35);
/// Where no screen hook takes the cursor (a menu it does not know), A goes
/// after this.
const CLICK_WAIT: Duration = Duration::from_millis(150);
/// A wheel notch on a menu: pressed this long, then let go this long.
const WHEEL_PULSE: Duration = Duration::from_millis(70);
const WHEEL_GAP: Duration = Duration::from_millis(40);

/// One drag step since the map last took one: where the cursor was and is
/// (normalized to the client area), and by how many pixels it moved.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DragStep {
    pub prev_norm: [f32; 2],
    pub cur_norm: [f32; 2],
    pub dx_px: i32,
    pub dy_px: i32,
}

static CURSOR_X: AtomicU32 = AtomicU32::new(0x3f00_0000);
static CURSOR_Y: AtomicU32 = AtomicU32::new(0x3f00_0000);
static MAP_CURSOR_ACTIVE: AtomicBool = AtomicBool::new(false);
static ZOOM_WHEEL: AtomicI32 = AtomicI32::new(0);
static DRAG: Mutex<Option<DragStep>> = Mutex::new(None);

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The cursor, normalized to the client area (0..1 each way).
pub fn cursor_norm() -> [f32; 2] {
    [f32::from_bits(CURSOR_X.load(Ordering::Relaxed)), f32::from_bits(CURSOR_Y.load(Ordering::Relaxed))]
}

/// Whether a click on a menu waits for the screen hook: it then says in the
/// log what it found under the cursor.
pub fn click_pending() -> bool {
    lock(&UI).click.is_some()
}

/// The cursor, if it moved since a menu last took it.
pub fn take_hover_if_moved() -> Option<[f32; 2]> {
    lock(&UI).take_hover_if_moved()
}

/// The map's cursor follows the mouse (it moved, clicked or scrolled on the map).
pub fn map_cursor_active() -> bool {
    MAP_CURSOR_ACTIVE.load(Ordering::Relaxed)
}

pub fn set_map_cursor_active(on: bool) {
    MAP_CURSOR_ACTIVE.store(on, Ordering::Relaxed);
}

/// The wheel's delta on the map since it was last taken (positive: in).
pub fn take_zoom_wheel() -> i32 {
    ZOOM_WHEEL.swap(0, Ordering::AcqRel)
}

/// The drag since it was last taken.
pub fn take_drag() -> Option<DragStep> {
    lock(&DRAG).take()
}

/// What fingers on a PlayStation pad's touchpad ask of the map since it last
/// took it: the pan, as a drag about the middle of the screen, and the zoom,
/// in the wheel's units (positive: in).
static TOUCH: Mutex<([f32; 2], i32)> = Mutex::new(([0.0; 2], 0));

/// The touchpad on the open map: `pan` of its width and height, `zoom` in the
/// wheel's units. The map's cursor is the pad's then, in the middle.
pub(super) fn touch_map(pan: [f32; 2], zoom: i32) {
    if (pan == [0.0; 2] && zoom == 0) || !pan.iter().all(|v| v.is_finite()) {
        return;
    }
    on_pad_activity();
    // A drag pulls the map along; the view goes with the finger the other way.
    let pulls = super::options::chosen(larp_game::settings::ControllerOption::TouchInvert) == Some(1.0);
    let way = if pulls { 1.0 } else { -1.0 };
    let mut touch = lock(&TOUCH);
    touch.0[0] += pan[0] * way;
    touch.0[1] += pan[1] * way;
    touch.1 = touch.1.saturating_add(zoom);
}

/// The touchpad's drag and zoom since they were last taken.
pub fn take_touch() -> (Option<DragStep>, i32) {
    let (pan, zoom) = std::mem::replace(&mut *lock(&TOUCH), ([0.0; 2], 0));
    let step = (pan != [0.0; 2]).then(|| DragStep {
        prev_norm: [0.5; 2],
        cur_norm: [0.5 + pan[0], 0.5 + pan[1]],
        dx_px: (pan[0] * 1920.0).round() as i32,
        dy_px: (pan[1] * 1080.0).round() as i32,
    });
    (step, zoom)
}

fn clear_map_inputs() {
    *lock(&TOUCH) = ([0.0; 2], 0);
    ZOOM_WHEEL.store(0, Ordering::Relaxed);
    *lock(&DRAG) = None;
}

/// Discard any gesture interrupted by focus loss or the F10 overlay.
pub(super) fn cancel() {
    lock(&UI).sync(UiMode::None);
}

/// Real host gamepad input arrived: yield the map cursor back to the controller
/// immediately so a resting Windows cursor never blocks gamepad map navigation.
pub(crate) fn on_pad_activity() {
    let was_cursor = MAP_CURSOR_ACTIVE.swap(false, Ordering::Relaxed);
    let had_wheel = ZOOM_WHEEL.swap(0, Ordering::Relaxed) != 0;
    if !was_cursor && !had_wheel {
        return;
    }
    let mut ui = lock(&UI);
    let mode = ui.mode;
    ui.reset(mode);
    *lock(&DRAG) = None;
}

/// A new direction from the keys (`PadState::directions`) takes the map from
/// the mouse. A key that only presses a button acts where the mouse points.
pub(super) fn on_keys(directions: u32, before: u32) {
    if directions & !before != 0 {
        on_pad_activity();
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Held {
    down: bool,
    origin: (i32, i32),
    last: (i32, i32),
    origin_norm: [f32; 2],
    last_norm: [f32; 2],
    dragged: bool,
}

impl Held {
    fn release(&mut self) -> bool {
        let was = std::mem::take(self);
        was.down && !was.dragged
    }

    fn press(&mut self, at: (i32, i32), norm: [f32; 2]) {
        *self = Held { down: true, origin: at, last: at, origin_norm: norm, last_norm: norm, dragged: false };
    }

    /// The pixels moved and the step's start, `None` short of a drag.
    fn moved(&mut self, at: (i32, i32), norm: [f32; 2]) -> Option<((i32, i32), [f32; 2])> {
        if !self.down {
            return None;
        }
        let from = if self.dragged {
            (self.last, self.last_norm)
        } else {
            let (dx, dy) = (at.0 - self.origin.0, at.1 - self.origin.1);
            if dx * dx + dy * dy < DRAG_THRESHOLD_SQ {
                return None;
            }
            self.dragged = true;
            (self.origin, self.origin_norm)
        };
        self.last = at;
        self.last_norm = norm;
        Some(((at.0 - from.0.0, at.1 - from.0.1), from.1))
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Hover {
    seq: u64,
    norm: [f32; 2],
}

#[derive(Debug)]
struct MenuClick {
    target: Hover,
    pressed: Instant,
    observed: Option<Instant>,
}

#[derive(Debug, Default)]
struct Ui {
    mode: UiMode,
    last_xy: Option<(i32, i32)>,
    lmb: Held,
    mmb: Held,
    rmb: bool,
    xb1: bool,
    xb2: bool,
    pulses: Vec<(u32, Instant)>,
    wheel_steps: i32,
    wheel_rest: i32,
    /// The wheel's press: up or down, and since when; then a gap until.
    wheel_now: Option<(bool, Instant)>,
    wheel_free_at: Option<Instant>,
    /// Motion replaces only the latest hover. A pending click keeps its own target.
    hover: Hover,
    hover_taken: u64,
    click: Option<MenuClick>,
}

static UI: Mutex<Ui> = Mutex::new(Ui {
    mode: UiMode::None,
    last_xy: None,
    lmb: Held { down: false, origin: (0, 0), last: (0, 0), origin_norm: [0.5; 2], last_norm: [0.5; 2], dragged: false },
    mmb: Held { down: false, origin: (0, 0), last: (0, 0), origin_norm: [0.5; 2], last_norm: [0.5; 2], dragged: false },
    rmb: false,
    xb1: false,
    xb2: false,
    pulses: Vec::new(),
    wheel_steps: 0,
    wheel_rest: 0,
    wheel_now: None,
    wheel_free_at: None,
    hover: Hover { seq: 0, norm: [0.0; 2] },
    hover_taken: 0,
    click: None,
});

impl Ui {
    fn queue_hover(&mut self, norm: [f32; 2]) {
        self.hover = Hover {
            seq: self.hover.seq.wrapping_add(1),
            norm,
        };
    }

    fn take_hover_if_moved(&mut self) -> Option<[f32; 2]> {
        // Even after the hook takes the press, keep later motion behind it
        // until the poll emits A. Then only the latest move is left to take.
        let target = self.click.as_ref().map_or(self.hover, |click| click.target);
        if self.hover_taken == target.seq {
            return None;
        }
        self.hover_taken = target.seq;
        Some(target.norm)
    }

    fn left_down(&mut self, at: (i32, i32), norm: [f32; 2], now: Instant) {
        self.lmb.press(at, norm);
        if self.mode == UiMode::Map {
            self.last_xy = Some(at);
        } else {
            // A press needs a fresh selection even at a stationary cursor.
            self.queue_hover(norm);
            self.click = Some(MenuClick {
                target: self.hover,
                pressed: now,
                observed: None,
            });
        }
    }

    fn left_up(&mut self, now: Instant) {
        if self.lmb.release() && self.mode == UiMode::Map {
            self.pulse(A, now);
        }
    }

    fn poll_click(&mut self, now: Instant) {
        let Some(click) = &mut self.click else {
            return;
        };
        if self.hover_taken == click.target.seq {
            let observed = *click.observed.get_or_insert(now);
            if now.duration_since(observed) < CLICK_SETTLE {
                return;
            }
        } else if now.duration_since(click.pressed) < CLICK_WAIT {
            return;
        }
        // Retire the press even on timeout, leaving any later motion pending.
        self.hover_taken = click.target.seq;
        log_click(click.observed.is_some(), now.duration_since(click.pressed));
        self.click = None;
        self.pulse(A, now);
    }

    fn poll_buttons(&mut self, buttons_held: u32) {
        let held = |vk: u32| buttons_held & (1 << vk) != 0;
        // A map click is emitted on button-up. The physical poll can see
        // a release before the window receives that message (#218,
        // @hodenbaer in #1201). Use the message order for map gestures.
        if self.mode != UiMode::Map && !held(1) {
            self.lmb = Held::default();
        }
        if !held(2) {
            self.rmb = false;
        }
        if !held(5) {
            self.xb1 = false;
        }
        if !held(6) {
            self.xb2 = false;
        }
    }

    fn map_move_buttons(&mut self, wparam: usize) {
        // If a release was lost outside the client area, the next move
        // must not drag the map or finish the old click.
        if wparam & MK_LBUTTON == 0 {
            self.lmb = Held::default();
        }
        if wparam & MK_MBUTTON == 0 {
            self.mmb = Held::default();
        }
    }

    fn note_move_xy(&mut self, x: i32, y: i32) -> bool {
        match self.last_xy {
            None => {
                self.last_xy = Some((x, y));
                false
            }
            Some((lx, ly)) => {
                let (dx, dy) = (x - lx, y - ly);
                if dx * dx + dy * dy >= MAP_CURSOR_ACTIVATE_SQ {
                    self.last_xy = Some((x, y));
                    true
                } else {
                    false
                }
            }
        }
    }

    fn pulse(&mut self, button: u32, now: Instant) {
        self.pulses.retain(|(b, _)| *b != button);
        self.pulses.push((button, now));
    }

    /// Follows the mode: a new mode starts clean (a button held across
    /// the change is never a click in it).
    fn sync(&mut self, mode: UiMode) {
        if self.mode != mode {
            if self.click.is_some() {
                tracing::info!(from = ?self.mode, to = ?mode, "menu mouse: a click was dropped, the menu closed or changed first");
            }
            self.reset(mode);
            clear_map_inputs();
            if mode != UiMode::Map {
                set_map_cursor_active(false);
            }
        }
    }

    fn reset(&mut self, mode: UiMode) {
        *self = Ui { mode, ..Default::default() };
    }
}

fn client(hwnd: *mut std::ffi::c_void) -> Option<(i32, i32)> {
    let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: a plain query on a window of this process.
    (unsafe { wm::GetClientRect(hwnd, &mut rect) } != 0 && rect.right > 0 && rect.bottom > 0)
        .then_some((rect.right, rect.bottom))
}

fn norm_at(x: i32, y: i32, size: (i32, i32)) -> [f32; 2] {
    [(x as f32 / size.0 as f32).clamp(0.0, 1.0), (y as f32 / size.1 as f32).clamp(0.0, 1.0)]
}

/// The messages the menus do not take while the title is held for its
/// pipelines (`larp_gpu::pipeline::holding_input`): a press or a wheel turn
/// then would queue a pulse, or leave a button held, that presses the title's
/// buttons once the hold ends. A button pressed then is not held after it;
/// its release is still taken.
fn ignored_while_held(message: u32) -> bool {
    matches!(
        message,
        wm::WM_LBUTTONDOWN
            | wm::WM_RBUTTONDOWN
            | wm::WM_MBUTTONDOWN
            | wm::WM_XBUTTONDOWN
            | wm::WM_LBUTTONDBLCLK
            | wm::WM_RBUTTONDBLCLK
            | wm::WM_MBUTTONDBLCLK
            | wm::WM_XBUTTONDBLCLK
            | wm::WM_MOUSEWHEEL
    )
}

/// A window message while the mouse is the menus' (`mode` not `None`):
/// the cursor's position, clicks, drags and the wheel. Returns whether it
/// was taken (the bindings do not see it).
pub(super) fn window_message(mode: UiMode, hwnd: *mut std::ffi::c_void, message: u32, wparam: usize, lparam: isize) -> bool {
    let mut ui = lock(&UI);
    ui.sync(mode);
    if mode == UiMode::None {
        return false;
    }
    if larp_gpu::pipeline::holding_input() && ignored_while_held(message) {
        return true;
    }
    let at = ((lparam & 0xffff) as u16 as i16 as i32, ((lparam >> 16) & 0xffff) as u16 as i16 as i32);
    let size = client(hwnd);
    let norm = size.map_or_else(cursor_norm, |s| norm_at(at.0, at.1, s));
    let place = |norm: [f32; 2]| {
        let moved = cursor_norm() != norm;
        CURSOR_X.store(norm[0].to_bits(), Ordering::Relaxed);
        CURSOR_Y.store(norm[1].to_bits(), Ordering::Relaxed);
        moved
    };
    let map = mode == UiMode::Map;
    // A quick second click comes as a double click where the window class
    // asks for them: it is a click all the same.
    let message = match message {
        wm::WM_LBUTTONDBLCLK => wm::WM_LBUTTONDOWN,
        wm::WM_RBUTTONDBLCLK => wm::WM_RBUTTONDOWN,
        wm::WM_MBUTTONDBLCLK => wm::WM_MBUTTONDOWN,
        wm::WM_XBUTTONDBLCLK => wm::WM_XBUTTONDOWN,
        other => other,
    };
    match message {
        wm::WM_MOUSEMOVE => {
            if map {
                ui.map_move_buttons(wparam);
                let already_active = map_cursor_active();
                let moved_enough = ui.note_move_xy(at.0, at.1);
                if !already_active && !moved_enough && !ui.lmb.down && !ui.mmb.down {
                    return false;
                }
                if size.is_some() {
                    place(norm);
                }
                set_map_cursor_active(true);
                let step = ui.lmb.moved(at, norm).or_else(|| ui.mmb.moved(at, norm));
                if let Some(((dx, dy), prev)) = step {
                    let mut drag = lock(&DRAG);
                    match drag.as_mut() {
                        Some(s) => {
                            s.cur_norm = norm;
                            s.dx_px = s.dx_px.saturating_add(dx);
                            s.dy_px = s.dy_px.saturating_add(dy);
                        }
                        None => *drag = Some(DragStep { prev_norm: prev, cur_norm: norm, dx_px: dx, dy_px: dy }),
                    }
                }
            } else if size.is_some() && place(norm) {
                ui.queue_hover(norm);
            }
        }
        wm::WM_LBUTTONDOWN => {
            place(norm);
            ui.left_down(at, norm, Instant::now());
            if map {
                set_map_cursor_active(true);
            }
        }
        wm::WM_LBUTTONUP => ui.left_up(Instant::now()),
        wm::WM_MBUTTONDOWN if map => {
            place(norm);
            ui.last_xy = Some(at);
            set_map_cursor_active(true);
            ui.mmb.press(at, norm);
        }
        wm::WM_MBUTTONUP if map => {
            if ui.mmb.release() {
                ui.pulse(X, Instant::now());
            }
        }
        wm::WM_MBUTTONDOWN | wm::WM_MBUTTONUP => {}
        wm::WM_RBUTTONDOWN => {
            if map {
                set_map_cursor_active(true);
            }
            ui.rmb = true;
            ui.pulse(B, Instant::now());
        }
        wm::WM_RBUTTONUP => ui.rmb = false,
        wm::WM_XBUTTONDOWN | wm::WM_XBUTTONUP => {
            let down = message == wm::WM_XBUTTONDOWN;
            let (held, button) =
                if (wparam >> 16) & 0xffff == 2 { (&mut ui.xb2, RIGHT_SHOULDER) } else { (&mut ui.xb1, LEFT_SHOULDER) };
            *held = down;
            if down {
                ui.pulse(button, Instant::now());
            }
        }
        wm::WM_MOUSEWHEEL => {
            let delta = i32::from((wparam >> 16) as u16 as i16);
            if map && crate::mouselook::map_zoom_hooked() {
                set_map_cursor_active(true);
                ZOOM_WHEEL.fetch_add(delta, Ordering::Relaxed);
            } else {
                ui.wheel_rest += delta;
                let notches = ui.wheel_rest / 120;
                ui.wheel_rest %= 120;
                ui.wheel_steps = (ui.wheel_steps + notches).clamp(-16, 16);
            }
        }
        _ => return false,
    }
    true
}

/// The pad the mouse makes on the menus now; `buttons` the mouse buttons
/// held now (bits by virtual key, as `GetAsyncKeyState` has them), so a
/// release the window missed lets go.
pub(super) fn pad(mode: UiMode, buttons_held: u32) -> PadState {
    let mut ui = lock(&UI);
    ui.sync(mode);
    poll_pad(&mut ui, buttons_held, Instant::now())
}

fn poll_pad(ui: &mut Ui, buttons_held: u32, now: Instant) -> PadState {
    let mode = ui.mode;
    if mode == UiMode::None {
        return PadState::default();
    }
    ui.poll_buttons(buttons_held);
    ui.poll_click(now);
    ui.pulses.retain(|(_, at)| now.duration_since(*at) < PULSE);
    let mut buttons = ui.pulses.iter().fold(0, |v, (b, _)| v | b);
    if mode == UiMode::Menu && ui.lmb.down && ui.click.is_none() {
        buttons |= A;
    }
    if ui.rmb {
        buttons |= B;
    }
    if ui.xb1 {
        buttons |= LEFT_SHOULDER;
    }
    if ui.xb2 {
        buttons |= RIGHT_SHOULDER;
    }
    // The wheel: one press per notch, a gap between.
    if let Some((_, since)) = ui.wheel_now
        && now.duration_since(since) >= WHEEL_PULSE
    {
        ui.wheel_now = None;
        ui.wheel_free_at = Some(now + WHEEL_GAP);
    }
    if ui.wheel_now.is_none() && ui.wheel_steps != 0 && ui.wheel_free_at.is_none_or(|t| now >= t) {
        let up = ui.wheel_steps > 0;
        ui.wheel_steps -= if up { 1 } else { -1 };
        ui.wheel_now = Some((up, now));
    }
    let mut pad = PadState { buttons, ..Default::default() };
    if let Some((up, _)) = ui.wheel_now {
        match mode {
            UiMode::Menu => pad.buttons |= if up { UP } else { DOWN },
            // The map without the zoom hook: the triggers zoom.
            _ => {
                if up {
                    pad.right_trigger = 1.0;
                } else {
                    pad.left_trigger = 1.0;
                }
            }
        }
    }
    pad
}

/// The first clicks on menus in the log, with whether the screen hook took
/// the cursor first.
fn log_click(selected_first: bool, waited: Duration) {
    static LINES: AtomicU32 = AtomicU32::new(0);
    if LINES.fetch_add(1, Ordering::Relaxed) < 40 {
        tracing::info!(selected_first, waited_ms = waited.as_millis() as u64, "menu mouse: a left click is A");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touches_add_up_to_one_drag_and_zoom_until_the_map_takes_them() {
        use larp_game::settings::ControllerOption::TouchInvert;
        // A touch also takes the map's cursor from the mouse.
        let _guard = lock(&CURSOR_TEST);
        touch_map([0.0; 2], 0);
        assert_eq!(take_touch(), (None, 0));
        touch_map([0.1, -0.05], 60);
        let (step, zoom) = take_touch();
        assert_eq!(step.map(|s| (s.dx_px, s.dy_px, zoom)), Some((-192, 54, 60)));
        super::super::options::set(TouchInvert, Some(1.0));
        touch_map([0.1, -0.05], 0);
        touch_map([0.1, 0.0], 60);
        touch_map([f32::NAN, 0.0], 5);
        let (step, zoom) = take_touch();
        let step = step.unwrap();
        assert_eq!(zoom, 60);
        assert_eq!(step.prev_norm, [0.5; 2]);
        assert!((step.cur_norm[0] - 0.7).abs() < 1e-6 && (step.cur_norm[1] - 0.45).abs() < 1e-6);
        assert_eq!((step.dx_px, step.dy_px), (384, -54));
        super::super::options::set(TouchInvert, None);
        assert_eq!(take_touch(), (None, 0));
    }

    #[test]
    fn a_poll_before_the_map_receives_button_up_must_not_lose_the_click() {
        let now = Instant::now();
        let mut ui = Ui { mode: UiMode::Map, ..Default::default() };
        ui.left_down((100, 100), [0.5; 2], now);
        ui.mmb.press((100, 100), [0.5; 2]);
        // The poll sees the physical release before Windows dispatches either up message.
        assert_eq!(poll_pad(&mut ui, 0, now).buttons, 0);
        assert_eq!(ui.take_hover_if_moved(), None);
        ui.left_up(now);
        assert_eq!(poll_pad(&mut ui, 0, now).buttons, A);
        assert!(ui.mmb.release());
        ui.left_up(now + PULSE);
        assert_eq!(poll_pad(&mut ui, 0, now + PULSE).buttons, 0);
        assert!(!ui.mmb.release());
    }

    #[test]
    fn queued_drag_and_missed_release_do_not_set_waypoints() {
        let mut ui = Ui { mode: UiMode::Map, ..Default::default() };
        ui.lmb.press((100, 100), [0.5; 2]);
        ui.poll_buttons(0);
        ui.map_move_buttons(MK_LBUTTON);
        assert!(ui.lmb.moved((120, 120), [0.6; 2]).is_some());
        assert!(!ui.lmb.release());

        ui.lmb.press((100, 100), [0.5; 2]);
        ui.mmb.press((100, 100), [0.5; 2]);
        ui.map_move_buttons(0);
        assert!(ui.lmb.moved((120, 120), [0.6; 2]).is_none());
        assert!(ui.mmb.moved((120, 120), [0.6; 2]).is_none());
        assert!(!ui.lmb.release());
        assert!(!ui.mmb.release());
    }

    fn menu_click(now: Instant) -> Ui {
        let mut ui = Ui { mode: UiMode::Menu, ..Default::default() };
        ui.left_down((20, 30), [0.2, 0.3], now);
        ui.left_up(now);
        ui
    }

    #[test]
    fn menu_press_keeps_its_target_until_confirm_then_releases_the_latest_move_once() {
        let pressed = Instant::now();
        let mut ui = menu_click(pressed);
        ui.queue_hover([0.4, 0.5]);
        ui.queue_hover([0.8, 0.7]);
        assert_eq!(poll_pad(&mut ui, 0, pressed).buttons, 0);
        assert_eq!(ui.take_hover_if_moved(), Some([0.2, 0.3]));
        assert_eq!(ui.take_hover_if_moved(), None);

        // Even near the fallback deadline, settle from the poll that saw the hook.
        let observed = pressed + Duration::from_millis(140);
        assert_eq!(poll_pad(&mut ui, 0, observed).buttons, 0);
        assert_eq!(poll_pad(&mut ui, 0, observed + Duration::from_millis(34)).buttons, 0);
        assert_eq!(ui.take_hover_if_moved(), None);
        let confirm = observed + Duration::from_millis(35);
        assert_eq!(poll_pad(&mut ui, 0, confirm).buttons, A);
        assert_eq!(ui.take_hover_if_moved(), Some([0.8, 0.7]));
        assert_eq!(ui.take_hover_if_moved(), None);
        assert_eq!(poll_pad(&mut ui, 0, confirm + PULSE).buttons, 0);
    }

    #[test]
    fn menu_without_a_hook_confirms_at_150_ms_and_retires_only_the_press() {
        let pressed = Instant::now();
        for motion in [None, Some([0.8, 0.7])] {
            let mut ui = menu_click(pressed);
            if let Some(norm) = motion {
                ui.queue_hover(norm);
            }
            assert_eq!(poll_pad(&mut ui, 0, pressed + Duration::from_millis(149)).buttons, 0);
            let confirm = pressed + Duration::from_millis(150);
            assert_eq!(poll_pad(&mut ui, 0, confirm).buttons, A);
            assert_eq!(ui.take_hover_if_moved(), motion);
            assert_eq!(ui.take_hover_if_moved(), None);
            assert_eq!(poll_pad(&mut ui, 0, confirm + PULSE).buttons, 0);
        }
    }

    #[test]
    fn focus_loss_and_mode_changes_discard_the_press_and_deferred_motion() {
        let now = Instant::now();
        for mode in [UiMode::None, UiMode::Map] {
            for taken in [false, true] {
                let mut ui = menu_click(now);
                ui.queue_hover([0.8, 0.7]);
                if taken {
                    assert_eq!(ui.take_hover_if_moved(), Some([0.2, 0.3]));
                }
                assert_eq!(poll_pad(&mut ui, 0, now).buttons, 0);
                ui.reset(mode);
                assert!(ui.click.is_none());
                assert_eq!(ui.take_hover_if_moved(), None);
                assert_eq!(poll_pad(&mut ui, 0, now + CLICK_WAIT).buttons, 0);
                ui.reset(UiMode::Menu);
                assert_eq!(poll_pad(&mut ui, 0, now + CLICK_WAIT).buttons, 0);
                assert_eq!(ui.take_hover_if_moved(), None);
            }
        }
    }

    #[test]
    fn a_second_press_needs_its_own_selection_and_holds_a_until_release() {
        let now = Instant::now();
        let mut ui = menu_click(now);
        assert_eq!(ui.take_hover_if_moved(), Some([0.2, 0.3]));
        assert_eq!(poll_pad(&mut ui, 0, now).buttons, 0);
        let next = now + CLICK_SETTLE;
        ui.left_down((20, 30), [0.2, 0.3], next);
        let held = 1 << 1;
        assert_eq!(poll_pad(&mut ui, held, next).buttons, 0);
        assert_eq!(ui.take_hover_if_moved(), Some([0.2, 0.3]));
        assert_eq!(poll_pad(&mut ui, held, next).buttons, 0);
        ui.queue_hover([0.6, 0.9]);
        assert_eq!(ui.take_hover_if_moved(), None);
        let confirm = next + CLICK_SETTLE;
        assert_eq!(poll_pad(&mut ui, held, confirm).buttons, A);
        assert_eq!(ui.take_hover_if_moved(), Some([0.6, 0.9]));
        assert_eq!(poll_pad(&mut ui, held, confirm + PULSE).buttons, A);
        ui.left_up(confirm + PULSE);
        assert_eq!(poll_pad(&mut ui, 0, confirm + PULSE).buttons, 0);
    }

    #[test]
    fn window_clicks_are_cancelled_on_focus_loss_or_switch_to_map() {
        let _guard = lock(&CURSOR_TEST);
        let window = std::ptr::null_mut();
        cancel();
        assert!(window_message(UiMode::Menu, window, wm::WM_LBUTTONDOWN, MK_LBUTTON, 0));
        assert!(click_pending());
        assert!(take_hover_if_moved().is_some());
        cancel();
        assert!(!click_pending());
        assert_eq!(take_hover_if_moved(), None);
        assert!(window_message(UiMode::Menu, window, wm::WM_LBUTTONDBLCLK, MK_LBUTTON, 0));
        assert!(click_pending());
        assert_eq!(pad(UiMode::Map, 0).buttons, 0);
        assert!(!click_pending());
        assert_eq!(take_hover_if_moved(), None);
        assert!(window_message(UiMode::Map, window, wm::WM_LBUTTONDOWN, MK_LBUTTON, 0));
        assert_eq!(pad(UiMode::Map, 0).buttons, 0);
        assert!(window_message(UiMode::Map, window, wm::WM_LBUTTONUP, 0, 0));
        assert!(pad(UiMode::Map, 0).buttons & A != 0);
        cancel();
    }

    #[test]
    fn menu_hold_still_ends_even_when_button_up_is_lost() {
        let mut ui = Ui { mode: UiMode::Menu, ..Default::default() };
        ui.lmb.press((100, 100), [0.5; 2]);
        ui.poll_buttons(0);
        assert!(!ui.lmb.down);
    }

    #[test]
    fn presses_and_the_wheel_wait_out_the_pipeline_hold_but_releases_do_not() {
        for down in [wm::WM_LBUTTONDOWN, wm::WM_RBUTTONDOWN, wm::WM_MBUTTONDOWN, wm::WM_XBUTTONDOWN, wm::WM_LBUTTONDBLCLK, wm::WM_MOUSEWHEEL] {
            assert!(ignored_while_held(down));
        }
        for other in [wm::WM_LBUTTONUP, wm::WM_RBUTTONUP, wm::WM_MBUTTONUP, wm::WM_XBUTTONUP, wm::WM_MOUSEMOVE] {
            assert!(!ignored_while_held(other));
        }
    }

    // These tests exercise the shared window and poll state.
    static CURSOR_TEST: Mutex<()> = Mutex::new(());

    #[test]
    fn keyboard_recovers_map_cursor_only_on_a_new_direction() {
        let _guard = lock(&CURSOR_TEST);
        let move_mouse = || {
            for x in [100, 110] {
                window_message(UiMode::Map, std::ptr::null_mut(), wm::WM_MOUSEMOVE, 0, x);
            }
            assert!(map_cursor_active());
        };
        move_mouse();
        ZOOM_WHEEL.store(120, Ordering::Relaxed);
        on_keys(DOWN, 0);
        assert!(!map_cursor_active());
        assert_eq!(take_zoom_wheel(), 0);

        move_mouse();
        on_keys(DOWN, DOWN);
        assert!(map_cursor_active());
        on_keys(DOWN | UP, DOWN);
        assert!(!map_cursor_active());
        cancel();
    }

    #[test]
    fn stationary_mouse_does_not_steal_map_cursor_and_pad_yields_it_back() {
        let _guard = lock(&CURSOR_TEST);
        let mut ui = Ui::default();
        assert!(!ui.note_move_xy(500, 300));
        assert!(!ui.note_move_xy(500, 300));
        assert!(!ui.note_move_xy(501, 300));
        assert!(ui.note_move_xy(503, 300));

        set_map_cursor_active(true);
        ZOOM_WHEEL.store(120, Ordering::Relaxed);
        on_pad_activity();
        assert!(!map_cursor_active());
        assert_eq!(ZOOM_WHEEL.load(Ordering::Relaxed), 0);
    }
}
