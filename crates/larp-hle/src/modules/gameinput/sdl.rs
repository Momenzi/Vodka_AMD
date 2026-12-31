//! Host pads through SDL3's gamepad API: XInput's pads, and those XInput
//! does not see, the DualShock 4 and the DualSense over USB and Bluetooth.
//! `SDL3.dll` is loaded at run time from the folder `LARP_SDL_PATH` names,
//! else from beside the executable; without it, or when SDL's gamepads do
//! not start, the pads come from XInput. Keyboard input is independent.
//!
//! One thread owns SDL. It starts it, then every [`TICK`] ([`IDLE_TICK`] while
//! no pad is open) updates the pads,
//! opens those that came and closes those that went, writes each slot's
//! state into a snapshot, and applies the motor speeds the title asked for.
//! The reader gets the snapshot without calling SDL. Pads take the lowest
//! free slot in the order SDL lists them (the order they connected); a slot
//! is free again when its pad goes. A pad beyond the slots gets one when
//! one is free.
//!
//! SDL has no packet number: the thread counts the changes of each pad's
//! state it sees, and that count stands in for XInput's in the counters and
//! the edge lines. It rises by more than one between
//! two polls when the pad changed more than once between them.
//!
//! SDL's video subsystem is not started, so SDL makes no window to show;
//! its joystick code makes message-only windows, which no enumeration of
//! windows lists.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
};

use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, Motors, PADS, PadState,
    RIGHT, RIGHT_SHOULDER, RIGHT_STICK, UP, VIEW, X, Y, host, lock,
};

/// Whether `LARP_SDL` lets pads come from `SDL3.dll`.
/// `0`, `off`, `false` or `no` (any case) keep SDL unloaded, so a pad fault
/// can be ruled in or out of SDL without deleting files. Unset, empty or any
/// other value keeps SDL.
pub(super) fn allowed(value: Option<&str>) -> bool {
    !value.is_some_and(|value| {
        matches!(value.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no")
    })
}

/// The thread's period. XInput is read at each poll (`super::POLL`, 8 ms);
/// a snapshot is at most this much older than SDL's state when a poll
/// reads it.
const TICK: Duration = Duration::from_millis(1);
/// The period while no pad is open: only a pad coming is looked for then.
const IDLE_TICK: Duration = Duration::from_millis(16);
/// How long the hub's start waits for SDL to start before it gives up on it.
const START_WAIT: Duration = Duration::from_secs(10);
/// How long DirectInput may take to list the devices ([`directinput`]). It takes
/// well under a second, unless a device does not answer: then it never ends.
const DIRECTINPUT_WAIT: Duration = Duration::from_secs(4);
/// SDL runs a rumble for a duration; the title, as XInput, sets a speed
/// that holds until the next. A speed is sent for this long and sent again
/// after [`RUMBLE_RESEND`] (SDL then only moves its end), so it holds until
/// the title changes it, and ends by itself should this thread stop.
const RUMBLE_HOLD_MS: u32 = 2000;
const RUMBLE_RESEND: Duration = Duration::from_secs(1);
/// A trigger at least this far down (of 32767) counts as down in the edge
/// lines: half way, as XInput's 128 of 255.
const TRIGGER_DOWN: i16 = 16384;

const SDL_INIT_GAMEPAD: u32 = 0x2000;

/// `SDL_GamepadButton` by position (south: Xbox A, PlayStation cross), and
/// our bit for it. Touchpad click (20) maps to `VIEW` alongside Back (4),
/// matching native PlayStation HID (`super::playstation`). Not given to the
/// title: guide, paddles, misc.
const BUTTONS: [(c_int, u32); 15] = [
    (0, A), // south
    (1, B), // east
    (2, X), // west
    (3, Y), // north
    (4, VIEW),
    (6, MENU), // start
    (7, LEFT_STICK),
    (8, RIGHT_STICK),
    (9, LEFT_SHOULDER),
    (10, RIGHT_SHOULDER),
    (11, UP),
    (12, DOWN),
    (13, LEFT),
    (14, RIGHT),
    (20, VIEW), // touchpad click
];
/// `SDL_GamepadAxis`: left x and y, right x and y, left and right trigger.
const AXES: usize = 6;

/// SDL's hints for a process that is not SDL's app, set before it starts
/// (`SDL_hints.h`).
const HINTS: [(&CStr, &CStr); 3] = [
    // SDL would set the system timer to 1 ms for the process: the title's
    // timing would then differ with SDL3.dll there or not.
    (c"SDL_TIMER_RESOLUTION", c"0"),
    // SDL would turn SIGINT and SIGTERM into a quit event nobody here reads
    // (documented for POSIX; set wherever).
    (c"SDL_NO_SIGNAL_HANDLERS", c"1"),
    // The pads are read whatever window has focus, as XInput reads them;
    // focus is the layer's to judge (the keyboard's).
    (c"SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS", c"1"),
];

/// Keeps SDL from DirectInput, set when a device does not answer it. SDL holds
/// its joystick lock while it starts, so a mod that asks SDL for the pads on the
/// title's thread (NativeQuit does) would wait for ever as well, until the
/// title's watchdog ends the game.
const NO_DIRECTINPUT: (&CStr, &CStr) = (c"SDL_JOYSTICK_DIRECTINPUT", c"0");

/// Hints that keep SDL away from Sony's pads (its HIDAPI drivers and its
/// gamepad list), so the layer's own HID reader (`playstation.rs`) owns them:
/// only that reader sends the title's adaptive-trigger effects, light bar and
/// PS5 rumble. If SDL still lists a PlayStation pad, Auto and Both defer to
/// SDL while Native prefers a reporting HID pad.
const PS_TO_HID_HINTS: [(&CStr, &CStr); 3] = [
    (c"SDL_JOYSTICK_HIDAPI_PS4", c"0"),
    (c"SDL_JOYSTICK_HIDAPI_PS5", c"0"),
    (
        c"SDL_GAMECONTROLLER_IGNORE_DEVICES",
        c"0x054C/0x05C4,0x054C/0x09CC,0x054C/0x0BA0,0x054C/0x0CE6,0x054C/0x0DF2",
    ),
];

/// An explicit Native preference takes precedence over an inherited
/// LARP_DS_SDL=1. Otherwise keep SDL and disabled-reader overrides.
fn prefer_hid(mode: super::playstation::Mode, sdl_requested: bool) -> bool {
    use super::playstation::Mode;
    match mode {
        Mode::Native => true,
        Mode::Off => false,
        Mode::Auto | Mode::Both => !sdl_requested,
    }
}

fn ps_pads_to_hid() -> bool {
    prefer_hid(
        super::playstation::mode(),
        std::env::var("LARP_DS_SDL").is_ok_and(|v| v.trim() == "1"),
    )
}

type Gamepad = *mut c_void;
type Export = unsafe extern "system" fn() -> isize;

/// The SDL functions used, with their signatures from SDL 3.4's headers.
macro_rules! api {
    ($($field:ident: $name:literal => $ty:ty,)*) => {
        struct Api {
            $($field: $ty,)*
        }

        impl Api {
            fn bind(find: impl Fn(&CStr) -> Result<Export, String>) -> Result<Api, String> {
                Ok(Api {
                    $($field: {
                        let f = find($name)?;
                        // SAFETY: SDL's export of that name, of that signature.
                        unsafe { std::mem::transmute::<Export, $ty>(f) }
                    },)*
                })
            }
        }
    };
}

api! {
    get_version: c"SDL_GetVersion" => unsafe extern "C" fn() -> c_int,
    set_main_ready: c"SDL_SetMainReady" => unsafe extern "C" fn(),
    set_hint: c"SDL_SetHint" => unsafe extern "C" fn(*const c_char, *const c_char) -> bool,
    init: c"SDL_Init" => unsafe extern "C" fn(u32) -> bool,
    quit: c"SDL_Quit" => unsafe extern "C" fn(),
    get_error: c"SDL_GetError" => unsafe extern "C" fn() -> *const c_char,
    free: c"SDL_free" => unsafe extern "C" fn(*mut c_void),
    set_joystick_events_enabled: c"SDL_SetJoystickEventsEnabled" => unsafe extern "C" fn(bool),
    set_gamepad_events_enabled: c"SDL_SetGamepadEventsEnabled" => unsafe extern "C" fn(bool),
    update_gamepads: c"SDL_UpdateGamepads" => unsafe extern "C" fn(),
    get_gamepads: c"SDL_GetGamepads" => unsafe extern "C" fn(*mut c_int) -> *mut u32,
    open_gamepad: c"SDL_OpenGamepad" => unsafe extern "C" fn(u32) -> Gamepad,
    close_gamepad: c"SDL_CloseGamepad" => unsafe extern "C" fn(Gamepad),
    gamepad_connected: c"SDL_GamepadConnected" => unsafe extern "C" fn(Gamepad) -> bool,
    get_gamepad_name: c"SDL_GetGamepadName" => unsafe extern "C" fn(Gamepad) -> *const c_char,
    get_gamepad_button: c"SDL_GetGamepadButton" => unsafe extern "C" fn(Gamepad, c_int) -> bool,
    get_gamepad_axis: c"SDL_GetGamepadAxis" => unsafe extern "C" fn(Gamepad, c_int) -> i16,
    gamepad_properties: c"SDL_GetGamepadProperties" => unsafe extern "C" fn(Gamepad) -> u32,
    boolean_property: c"SDL_GetBooleanProperty" => unsafe extern "C" fn(u32, *const c_char, bool) -> bool,
    rumble_triggers: c"SDL_RumbleGamepadTriggers" => unsafe extern "C" fn(Gamepad, u16, u16, u32) -> bool,
    rumble_gamepad: c"SDL_RumbleGamepad" => unsafe extern "C" fn(Gamepad, u16, u16, u32) -> bool,
}

impl Api {
    /// `SDL3.dll` from `LARP_SDL_PATH`'s folder or the executable's, and its
    /// path.
    fn load() -> Result<(Api, PathBuf), String> {
        let folder = match std::env::var_os("LARP_SDL_PATH").filter(|p| !p.is_empty()) {
            Some(folder) => PathBuf::from(folder),
            None => std::env::current_exe()
                .map_err(|e| format!("no SDL3.dll: the executable's folder is not known ({e})"))?
                .parent()
                .map(PathBuf::from)
                .unwrap_or_default(),
        };
        let path = folder.join("SDL3.dll");
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: a terminated path.
        let module = unsafe { LoadLibraryW(wide.as_ptr()) };
        if module.is_null() {
            return Err(format!(
                "SDL3.dll not loaded from {} ({}; LARP_SDL_PATH names its folder)",
                path.display(),
                std::io::Error::last_os_error()
            ));
        }
        let api = Api::bind(|name| {
            // SAFETY: a loaded module and a terminated name.
            unsafe { GetProcAddress(module, name.as_ptr().cast()) }
                .ok_or_else(|| format!("{} has no {}", path.display(), name.to_string_lossy()))
        })?;
        Ok((api, path))
    }

    /// SDL's message for the last error on this thread.
    fn error(&self) -> String {
        // SAFETY: SDL's own string, valid until its next call on this thread.
        unsafe { text((self.get_error)()) }
    }

    /// The pads SDL lists now, in the order they connected; `None` when SDL
    /// fails to say.
    fn gamepads(&self) -> Option<Vec<u32>> {
        let mut count = 0;
        // SAFETY: room for the count.
        let list = unsafe { (self.get_gamepads)(&mut count) };
        if list.is_null() {
            return None;
        }
        // SAFETY: SDL's array of `count` ids, freed with SDL_free.
        let ids = unsafe { std::slice::from_raw_parts(list, count.max(0) as usize) }.to_vec();
        // SAFETY: as above.
        unsafe { (self.free)(list.cast()) };
        Some(ids)
    }
}

/// A C string of SDL's, or "" for none.
///
/// # Safety
/// `s` is null or a terminated string.
unsafe fn text(s: *const c_char) -> String {
    if s.is_null() {
        String::new()
    } else {
        // SAFETY: the caller's.
        unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned()
    }
}

fn is_playstation_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("dualsense")
        || lower.contains("dualshock")
        || lower.contains("playstation")
        || lower.contains("ps5")
        || lower.contains("ps4")
        || lower.contains("sony")
}

/// A slot's pad as the poll reads it.
#[derive(Clone, Copy)]
pub(super) struct Snapshot {
    pub(super) id: u32,
    pub(super) state: PadState,
    /// What is down, in Normal's packet layout.
    pub(super) down: u32,
    /// The changes of the slot's state the thread has seen.
    pub(super) changes: u32,
    /// Whether this pad is a PlayStation controller (DualSense / DualShock 4).
    pub(super) is_playstation: bool,
}

/// Between the thread and the source.
#[derive(Default)]
pub(super) struct Shared {
    pads: Mutex<[Option<Snapshot>; PADS]>,
    rumble: Mutex<Requests>,
    stopped: Condvar,
}

#[derive(Default)]
struct Requests {
    // Bind each request to the SDL instance, not just the reusable slot.
    pending: [Option<(u32, Motors)>; PADS],
    // Native can move Sony output between HID and SDL. Serialize that
    // transition on SDL's own thread, alongside the pending motor requests.
    transfer: Option<(bool, fn(bool))>,
    closing: bool,
    closed: bool,
}

pub(super) fn request_for(id: u32, pending: Option<(u32, Motors)>) -> Option<Motors> {
    pending.and_then(|(target, request)| (target == id).then_some(request))
}

impl Shared {
    pub(super) fn slots(&self) -> std::sync::MutexGuard<'_, [Option<Snapshot>; PADS]> {
        lock(&self.pads)
    }

    pub(super) fn request(&self, slot: usize, id: u32, motors: Motors) {
        let mut requests = lock(&self.rumble);
        if !requests.closing {
            requests.pending[slot] = Some((id, motors));
        }
    }

    #[allow(dead_code)]
    pub(super) fn select_output(&self, hid: bool, transfer: fn(bool)) {
        lock(&self.rumble).transfer = Some((hid, transfer));
    }

    /// Native's exit path may terminate the process before the next tick.
    #[allow(dead_code)]
    pub(super) fn shutdown(&self, bound: Duration) -> bool {
        let mut requests = lock(&self.rumble);
        requests.closing = true;
        requests.pending.fill(None);
        let (requests, _) = self.stopped.wait_timeout_while(requests, bound, |r| !r.closed)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        requests.closed
    }

    fn finish(&self, stop: impl FnOnce()) -> bool {
        if !lock(&self.rumble).closing {
            return false;
        }
        stop();
        lock(&self.rumble).closed = true;
        self.stopped.notify_all();
        true
    }

    pub(super) fn prompt_pad(&self) -> Option<super::LastInput> {
        use super::LastInput;
        let pads = lock(&self.pads);
        let mut kind = None;
        for pad in pads.iter().flatten() {
            if pad.is_playstation {
                return Some(LastInput::PlayStationPad);
            }
            kind = Some(LastInput::Pad);
        }
        kind
    }
}

type TriggerLevels = fn(Motors) -> (u16, u16);

/// Return the shared snapshots after SDL's first enumeration on its own thread.
/// Only Normal receives independent GameInput trigger motor levels.
pub(super) fn start(
    name_thread: impl FnOnce() + Send + 'static,
    triggers: Option<TriggerLevels>,
) -> Result<Arc<Shared>, String> {
    let shared = Arc::new(Shared::default());
    // Unbuffered: a thread that starts after the wait gave up finds no one
    // to tell, and stops SDL.
    let (ready, started) = std::sync::mpsc::sync_channel(0);
    let theirs = shared.clone();
    std::thread::Builder::new().name("gameinput: sdl".into()).spawn(move || {
        name_thread();
        run(ready, &theirs, triggers);
    }).map_err(|e| format!("SDL thread unavailable ({e})"))?;
    match started.recv_timeout(START_WAIT) {
        Ok(Ok(what)) => {
            tracing::info!("host pads: from {what}");
            Ok(shared)
        }
        Ok(Err(why)) => Err(why),
        Err(RecvTimeoutError::Timeout) => Err(format!(
            "SDL's gamepads did not start within {} s",
            START_WAIT.as_secs()
        )),
        Err(RecvTimeoutError::Disconnected) => Err("SDL's thread ended before SDL started".into()),
    }
}

/// Something asked on a thread of its own, which stays behind if it never ends.
struct Question {
    at: Instant,
    answer: Receiver<()>,
}

impl Question {
    fn ask(ask: impl FnOnce() + Send + 'static) -> Self {
        let (done, answer) = std::sync::mpsc::channel();
        // Without the thread, `done` is dropped, which counts as an answer.
        let _ = std::thread::Builder::new().name("gameinput: directinput".into()).spawn(move || {
            ask();
            let _ = done.send(());
        });
        Self { at: Instant::now(), answer }
    }

    /// Whether it ended within `wait` of being asked.
    fn answered(self, wait: Duration) -> bool {
        let left = wait.saturating_sub(self.at.elapsed());
        !matches!(self.answer.recv_timeout(left), Err(RecvTimeoutError::Timeout))
    }
}

static ASKED: Mutex<Option<Question>> = Mutex::new(None);

/// Asks DirectInput ahead of SDL's start, which then need not wait for it: the
/// answer takes about as long as SDL's own start.
pub(super) fn ask_early() {
    *lock(&ASKED) = Some(ask_directinput());
}

fn ask_directinput() -> Question {
    Question::ask(|| {
        directinput();
    })
}

/// Has DirectInput list the game controllers, as SDL does when it starts, and
/// returns how that went (an `HRESULT`). It talks to every HID device, and
/// Windows waits without a limit for one that does not answer.
fn directinput() -> i32 {
    use windows_sys::core::GUID;
    // Declared here: another windows-sys feature would give this crate a new
    // identity, and the release's recorded speed profile would not match it.
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *const c_void, flags: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            class: *const GUID,
            outer: *mut c_void,
            context: u32,
            interface: *const GUID,
            object: *mut *mut c_void,
        ) -> i32;
    }
    const APARTMENT_WITHOUT_OLE1: u32 = 2 | 4; // COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE
    const IN_PROCESS: u32 = 1; // CLSCTX_INPROC_SERVER
    const CLSID_DIRECT_INPUT8: GUID = GUID::from_u128(0x25e609e4_b259_11cf_bfc7_444553540000);
    const IID_IDIRECT_INPUT8W: GUID = GUID::from_u128(0xbf798031_483a_4da2_aa99_5d64ed369700);
    const VERSION: u32 = 0x0800;
    const GAME_CONTROLLERS: u32 = 4; // DI8DEVCLASS_GAMECTRL
    const ATTACHED_ONLY: u32 = 1; // DIEDFL_ATTACHEDONLY
    /// `IDirectInput8W` as far as it is called here (`dinput.h`).
    #[repr(C)]
    struct Methods {
        query_interface: usize,
        add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        create_device: usize,
        enum_devices: unsafe extern "system" fn(*mut c_void, u32, Listed, *mut c_void, u32) -> i32,
        get_device_status: usize,
        run_control_panel: usize,
        initialize: unsafe extern "system" fn(*mut c_void, *mut c_void, u32) -> i32,
    }
    type Listed = unsafe extern "system" fn(*const c_void, *mut c_void) -> i32;
    unsafe extern "system" fn next(_: *const c_void, _: *mut c_void) -> i32 {
        1 // DIENUM_CONTINUE
    }
    // SAFETY: COM started and ended on this thread, around the one object made
    // here, which is called through its interface's own table and released once.
    unsafe {
        let com = CoInitializeEx(std::ptr::null(), APARTMENT_WITHOUT_OLE1);
        let mut object: *mut c_void = std::ptr::null_mut();
        let mut result = CoCreateInstance(
            &CLSID_DIRECT_INPUT8,
            std::ptr::null_mut(),
            IN_PROCESS,
            &IID_IDIRECT_INPUT8W,
            &mut object,
        );
        if result >= 0 && !object.is_null() {
            let methods = &**object.cast::<*const Methods>();
            result = (methods.initialize)(object, GetModuleHandleW(std::ptr::null()), VERSION);
            if result >= 0 {
                result = (methods.enum_devices)(object, GAME_CONTROLLERS, next, std::ptr::null_mut(), ATTACHED_ONLY);
            }
            (methods.release)(object);
        }
        if com >= 0 {
            CoUninitialize();
        }
        result
    }
}

/// SDL loaded, its hints set and its gamepads started.
fn sdl() -> Result<(Api, String), String> {
    let (api, path) = Api::load()?;
    // Before SDL starts, which cannot be stopped once it waits.
    let asked = lock(&ASKED).take();
    let directinput = asked.unwrap_or_else(ask_directinput).answered(DIRECTINPUT_WAIT);
    if !directinput {
        tracing::warn!(
            "host pads: a USB or Bluetooth device does not answer DirectInput: SDL starts without it after {} s. \
             A controller that only DirectInput knows is missing this time. Restart the PC, or unplug the device",
            DIRECTINPUT_WAIT.as_secs()
        );
    }
    // SAFETY: SDL's functions, called on the one thread that calls SDL, with
    // terminated strings.
    unsafe {
        // SDL_Init refuses a process whose entry point is not SDL's without it.
        (api.set_main_ready)();
        for (name, value) in HINTS {
            (api.set_hint)(name.as_ptr(), value.as_ptr());
        }
        if !directinput {
            (api.set_hint)(NO_DIRECTINPUT.0.as_ptr(), NO_DIRECTINPUT.1.as_ptr());
        }
        if ps_pads_to_hid() {
            for (name, value) in PS_TO_HID_HINTS {
                (api.set_hint)(name.as_ptr(), value.as_ptr());
            }
            tracing::info!(
                "host pads: asked SDL to leave PlayStation pads to the HID reader (adaptive triggers, light bar, rumble). LARP_DS_SDL=1 selects SDL in Auto or Both mode only"
            );
        }
        if !(api.init)(SDL_INIT_GAMEPAD) {
            let why = api.error();
            (api.quit)();
            return Err(format!("SDL's gamepads did not start: {why}"));
        }
        // Nothing reads SDL's events here: the state is read from the pads.
        (api.set_joystick_events_enabled)(false);
        (api.set_gamepad_events_enabled)(false);
    }
    // SAFETY: as above.
    let version = unsafe { (api.get_version)() };
    let what = format!(
        "SDL {}.{}.{} ({})",
        version / 1_000_000,
        version / 1000 % 1000,
        version % 1000,
        path.display()
    );
    Ok((api, what))
}

/// A pad SDL opened, in a slot.
struct Pad {
    id: u32,
    gamepad: Gamepad,
    name: String,
    is_playstation: bool,
    raw: Raw,
    triggers: TriggerRumble,
    /// The speeds being held, and when they were last sent.
    rumble: Option<(Motors, Instant)>,
}

impl Pad {
    fn silence(&mut self, api: &Api) {
        if self.rumble.take().is_some() {
            // SAFETY: both calls use an open pad on the SDL owner thread.
            send_rumble((0, 0), |low, high, ms| unsafe {
                (api.rumble_gamepad)(self.gamepad, low, high, ms)
            });
            self.triggers.update((0, 0), |left, right, ms| unsafe {
                (api.rumble_triggers)(self.gamepad, left, right, ms)
            });
        }
    }
}

/// A pad's state as SDL gives it: our button bits, the axes.
#[derive(Clone, Copy, Default, PartialEq)]
struct Raw {
    buttons: u32,
    axes: [i16; AXES],
}

fn buttons_from(mut pressed: impl FnMut(c_int) -> bool) -> u32 {
    BUTTONS
        .iter()
        .filter(|&&(button, _)| pressed(button))
        .fold(0, |all, (_, bit)| all | bit)
}

impl Raw {
    fn read(api: &Api, gamepad: Gamepad) -> Raw {
        // SAFETY: an open gamepad and SDL's button and axis numbers.
        unsafe {
            Raw {
                buttons: buttons_from(|button| (api.get_gamepad_button)(gamepad, button)),
                axes: std::array::from_fn(|axis| (api.get_gamepad_axis)(gamepad, axis as c_int)),
            }
        }
    }

    /// Raw values, no dead zone, as XInput's (`host::convert`): sticks -1
    /// to 1 with up positive (SDL's y is positive down), triggers 0 to 1.
    fn state(&self) -> PadState {
        let [
            left_x,
            left_y,
            right_x,
            right_y,
            left_trigger,
            right_trigger,
        ] = self.axes.map(f32::from);
        let stick = |v: f32| (v / 32767.0).clamp(-1.0, 1.0);
        let trigger = |v: f32| (v / 32767.0).clamp(0.0, 1.0);
        PadState {
            buttons: self.buttons,
            left_trigger: trigger(left_trigger),
            right_trigger: trigger(right_trigger),
            left_x: stick(left_x),
            left_y: stick(-left_y),
            right_x: stick(right_x),
            right_y: stick(-right_y),
        }
    }

    /// What is down in Normal's packet layout: XInput's button bits, the
    /// triggers past half way above them.
    fn down(&self) -> u32 {
        u32::from(host::xinput_buttons(self.buttons))
            | u32::from(self.axes[4] >= TRIGGER_DOWN) << 16
            | u32::from(self.axes[5] >= TRIGGER_DOWN) << 17
    }
}

/// A mute or handoff can be the last request. Retry a refused stop
/// once for either motor pair, without renewing the previous effect.
fn send_rumble((left, right): (u16, u16), mut send: impl FnMut(u16, u16, u32) -> bool) -> bool {
    if (left, right) == (0, 0) {
        send(0, 0, 0) || send(0, 0, 0)
    } else {
        send(left, right, RUMBLE_HOLD_MS)
    }
}

/// Trigger effects can outlast body rumble and stop independently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TriggerRumble {
    Unsupported,
    Idle,
    Active,
}

impl TriggerRumble {
    fn update(&mut self, levels: (u16, u16), send: impl FnMut(u16, u16, u32) -> bool) -> bool {
        if *self == Self::Unsupported || (*self == Self::Idle && levels == (0, 0)) {
            return true;
        }
        *self = if levels == (0, 0) { Self::Idle } else { Self::Active };
        send_rumble(levels, send)
    }
}

/// What the thread keeps across ticks.
struct Thread<'a> {
    api: Api,
    shared: &'a Shared,
    trigger_levels: Option<TriggerLevels>,
    pads: [Option<Pad>; PADS],
    sony_on_hid: bool,
    /// Per slot, the changes of its state seen, a pad coming counting as
    /// one: it only rises, whichever pad is in the slot.
    changes: [u32; PADS],
    /// Pads SDL did not open, not tried again while it lists them.
    refused: Vec<u32>,
    /// SDL refused a rumble (said once).
    rumble_refused: bool,
    triggers_refused: bool,
}

fn period<T>(pads: &[Option<T>]) -> Duration {
    if pads.iter().any(Option::is_some) { TICK } else { IDLE_TICK }
}

/// The thread that owns SDL: starts it, tells `ready` how it went, then
/// ticks for as long as the process runs.
fn run(ready: SyncSender<Result<String, String>>, shared: &Shared, trigger_levels: Option<TriggerLevels>) {
    let (api, what) = match sdl() {
        Ok(started) => started,
        Err(why) => {
            let _ = ready.send(Err(why));
            return;
        }
    };
    let mut thread = Thread {
        api,
        shared,
        trigger_levels,
        pads: [const { None }; PADS],
        sony_on_hid: false,
        changes: [0; PADS],
        refused: Vec::new(),
        rumble_refused: false,
        triggers_refused: false,
    };
    // The first poll sees the pads there are.
    thread.tick();
    if ready.send(Ok(what)).is_err() {
        thread.stop();
        return;
    }
    loop {
        std::thread::sleep(period(&thread.pads));
        if shared.finish(|| thread.stop()) {
            return;
        }
        thread.tick();
    }
}

impl Thread<'_> {
    fn tick(&mut self) {
        pump();
        // SAFETY: SDL's call, on its thread.
        unsafe { (self.api.update_gamepads)() };
        self.plug();
        self.read();
        self.rumble();
    }

    /// Closes the pads that went, opens those that came.
    fn plug(&mut self) {
        let Some(listed) = self.api.gamepads() else {
            return;
        };
        for slot in 0..PADS {
            let Some(pad) = &mut self.pads[slot] else {
                continue;
            };
            // SAFETY: an open gamepad.
            if listed.contains(&pad.id) && unsafe { (self.api.gamepad_connected)(pad.gamepad) } {
                continue;
            }
            tracing::info!(slot, "host pads: disconnected: {}", pad.name);
            pad.silence(&self.api);
            // SAFETY: an open gamepad, closed once.
            unsafe { (self.api.close_gamepad)(pad.gamepad) };
            self.pads[slot] = None;
            lock(&self.shared.pads)[slot] = None;
        }
        self.refused.retain(|id| listed.contains(id));
        for id in listed {
            if self.refused.contains(&id) || self.pads.iter().flatten().any(|p| p.id == id) {
                continue;
            }
            let Some(slot) = self.pads.iter().position(Option::is_none) else {
                return;
            };
            // SAFETY: an id SDL listed.
            let gamepad = unsafe { (self.api.open_gamepad)(id) };
            if gamepad.is_null() {
                tracing::warn!(
                    id,
                    "host pads: SDL did not open a pad, it is left out: {}",
                    self.api.error()
                );
                self.refused.push(id);
                continue;
            }
            // SAFETY: an open gamepad; its name or null.
            let name = unsafe { text((self.api.get_gamepad_name)(gamepad)) };
            let is_playstation = is_playstation_name(&name);
            // SDL_PROP_GAMEPAD_CAP_TRIGGER_RUMBLE_BOOLEAN. Probe each new pad,
            // including a replacement that reuses the same slot.
            // SAFETY: an open gamepad and a terminated property name.
            let trigger_rumble = self.trigger_levels.is_some() && unsafe {
                let props = (self.api.gamepad_properties)(gamepad);
                props != 0
                    && (self.api.boolean_property)(
                        props,
                        c"SDL.joystick.cap.trigger_rumble".as_ptr(),
                        false,
                    )
            };
            tracing::info!(slot, is_playstation, trigger_rumble, "host pads: connected: {name}");
            let raw = Raw::read(&self.api, gamepad);
            self.pads[slot] = Some(Pad {
                id,
                gamepad,
                name,
                is_playstation,
                raw,
                triggers: if trigger_rumble { TriggerRumble::Idle } else { TriggerRumble::Unsupported },
                rumble: None,
            });
            self.changes[slot] = self.changes[slot].wrapping_add(1);
            lock(&self.shared.pads)[slot] = Some(Snapshot {
                id,
                state: raw.state(),
                down: raw.down(),
                changes: self.changes[slot],
                is_playstation,
            });
        }
    }

    /// The open pads' states into the snapshot.
    fn read(&mut self) {
        let mut changed = [None; PADS];
        for (slot, pad) in self.pads.iter_mut().enumerate() {
            let Some(pad) = pad else {
                continue;
            };
            let raw = Raw::read(&self.api, pad.gamepad);
            if raw != pad.raw {
                pad.raw = raw;
                self.changes[slot] = self.changes[slot].wrapping_add(1);
                changed[slot] = Some(Snapshot {
                    id: pad.id,
                    state: raw.state(),
                    down: raw.down(),
                    changes: self.changes[slot],
                    is_playstation: pad.is_playstation,
                });
            }
        }
        if changed.iter().any(Option::is_some) {
            let mut snapshot = lock(&self.shared.pads);
            for (slot, pad) in changed.into_iter().enumerate() {
                if pad.is_some() {
                    snapshot[slot] = pad;
                }
            }
        }
    }

    /// Sends the speeds the title asked for, and again those held (a request
    /// for an empty slot is dropped, as XInput's fails); each pair stops independently.
    fn rumble(&mut self) {
        let (asked, transfer) = {
            let mut requests = lock(&self.shared.rumble);
            if requests.closing {
                return;
            }
            (std::mem::take(&mut requests.pending), requests.transfer.take())
        };
        if let Some((hid, change)) = transfer {
            // Finish the old owner's stop before the other can send. A delayed
            // SDL stop is discarded below, even if queued after the handback.
            if hid {
                for pad in self.pads.iter_mut().flatten().filter(|p| p.is_playstation) {
                    pad.silence(&self.api);
                }
            }
            change(hid);
            self.sony_on_hid = hid;
        }
        let triggers = |request: Motors| self.trigger_levels.map_or((0, 0), |levels| levels(request));
        for (slot, pad) in self.pads.iter_mut().enumerate() {
            let Some(pad) = pad else {
                continue;
            };
            if self.sony_on_hid && pad.is_playstation {
                continue;
            }
            let held = pad
                .rumble
                .filter(|(request, sent)| {
                    sent.elapsed() >= RUMBLE_RESEND
                        || (request.speeds() == (0, 0) && triggers(*request) == (0, 0))
                })
                .map(|(request, _)| request);
            let Some(request) = request_for(pad.id, asked[slot]).or(held) else {
                continue;
            };
            let speeds = request.speeds();
            let stop = speeds == (0, 0);
            let sent = send_rumble(speeds, |low, high, duration| {
                // SAFETY: an open gamepad on the SDL thread.
                unsafe { (self.api.rumble_gamepad)(pad.gamepad, low, high, duration) }
            });
            if !sent && !self.rumble_refused {
                self.rumble_refused = true;
                tracing::warn!(
                    slot,
                    "host pads: SDL refused body rumble: {}",
                    self.api.error()
                );
            }
            // Recheck mute after the potentially blocking body rumble call.
            let sent = pad.triggers.update(triggers(request), |left, right, duration| {
                // SAFETY: an open gamepad on the SDL thread.
                unsafe { (self.api.rumble_triggers)(pad.gamepad, left, right, duration) }
            });
            if !sent && !self.triggers_refused {
                self.triggers_refused = true;
                tracing::warn!(slot, "host pads: SDL refused trigger rumble: {}", self.api.error());
            }
            pad.rumble = (!stop || pad.triggers == TriggerRumble::Active)
                .then(|| (request, Instant::now()));
        }
    }

    /// Closes the pads and stops SDL.
    fn stop(&mut self) {
        for mut pad in self.pads.iter_mut().filter_map(Option::take) {
            pad.silence(&self.api);
            // SAFETY: an open gamepad, closed once.
            unsafe { (self.api.close_gamepad)(pad.gamepad) };
        }
        // SAFETY: SDL's call, on the thread that started it.
        unsafe { (self.api.quit)() };
    }
}

/// The messages of this thread's windows: any window SDL made on it gets
/// them here, as an app's event loop would give them.
fn pump() {
    // SAFETY: room for a message; a message taken is handed on as is.
    unsafe {
        let mut message: MSG = std::mem::zeroed();
        while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_that_never_answers_is_left_behind() {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let start = Instant::now();
        let stuck = Question::ask(move || {
            let _ = held.recv();
        });
        assert!(!stuck.answered(Duration::from_millis(50)));
        assert!(start.elapsed() < Duration::from_secs(5));
        drop(release);
        assert!(Question::ask(|| ()).answered(Duration::from_secs(30)));
        // Asked early and answered since: nothing is left to wait for, not even
        // when the time is over.
        let early = Question::ask(|| ());
        std::thread::sleep(Duration::from_millis(200));
        assert!(early.answered(Duration::from_millis(1)));
    }

    #[test]
    #[ignore = "asks the devices of this PC"]
    fn directinput_lists_the_devices_as_sdl_does() {
        let start = Instant::now();
        assert_eq!(directinput(), 0);
        println!("took {:?}", start.elapsed());
    }

    /// Run alone, with `LARP_SDL_PATH`: SDL starts, and only without the hint
    /// does it reach DirectInput.
    #[test]
    #[ignore = "needs SDL3.dll, and a process of its own"]
    fn without_directinput_sdl_starts_and_never_asks_it() {
        let loaded = || {
            let name: Vec<u16> = "dinput8.dll\0".encode_utf16().collect();
            // SAFETY: a terminated name; only asks whether it is loaded.
            unsafe { !GetModuleHandleW(name.as_ptr()).is_null() }
        };
        let (api, _) = Api::load().unwrap();
        assert!(!loaded());
        // SAFETY: SDL's functions on one thread, with terminated strings.
        unsafe {
            (api.set_main_ready)();
            (api.set_hint)(NO_DIRECTINPUT.0.as_ptr(), NO_DIRECTINPUT.1.as_ptr());
            assert!((api.init)(SDL_INIT_GAMEPAD), "{}", api.error());
            assert!(!loaded(), "SDL reached DirectInput");
            (api.quit)();
            (api.set_hint)(NO_DIRECTINPUT.0.as_ptr(), c"1".as_ptr());
            assert!((api.init)(SDL_INIT_GAMEPAD), "{}", api.error());
            assert!(loaded(), "the hint is what keeps it away");
            (api.quit)();
        }
    }

    /// Run alone, with `LARP_SDL_PATH`; `ASK_EARLY` is how many ms before SDL's
    /// start DirectInput was asked.
    #[test]
    #[ignore = "needs SDL3.dll, and a process of its own"]
    fn how_long_sdl_takes_to_start() {
        if let Some(ms) = std::env::var("ASK_EARLY").ok().and_then(|ms| ms.parse().ok()) {
            ask_early();
            std::thread::sleep(Duration::from_millis(ms));
        }
        let start = Instant::now();
        let (api, _) = sdl().unwrap();
        println!("took {:?}", start.elapsed());
        // SAFETY: SDL's function on the thread that started it.
        unsafe { (api.quit)() };
    }

    #[test]
    fn a_delayed_sdl_stop_cannot_cancel_the_first_hid_effect() {
        static ORDER: Mutex<Vec<&str>> = Mutex::new(Vec::new());
        unsafe extern "system" fn unused() -> isize { unreachable!() }
        unsafe extern "C" fn body(_: Gamepad, _: u16, _: u16, ms: u32) -> bool {
            lock(&ORDER).push(if ms == 0 { "stop SDL" } else { "play SDL" });
            true
        }
        fn transfer(hid: bool) {
            lock(&ORDER).push(if hid { "start HID" } else { "release HID" });
        }

        // No loader or device calls. Only the two typed rumble exports can
        // run during these ticks. Both always succeed.
        let mut api = Api::bind(|_| Ok(unused)).unwrap();
        api.rumble_gamepad = body;
        api.rumble_triggers = body;
        let shared = Shared::default();
        let mut thread = Thread {
            api, shared: &shared, trigger_levels: None,
            pads: [const { None }; PADS], sony_on_hid: false, changes: [0; PADS],
            refused: Vec::new(), rumble_refused: false, triggers_refused: false,
        };
        thread.pads[1] = Some(Pad {
            id: 9, gamepad: std::ptr::null_mut(), name: "DualSense".into(),
            is_playstation: true, raw: Raw::default(), triggers: TriggerRumble::Unsupported,
            rumble: Some((Motors::default(), Instant::now())),
        });
        shared.select_output(true, transfer);
        shared.request(1, 9, Motors::default());
        assert!(lock(&ORDER).is_empty());
        thread.rumble();
        shared.request(1, 9, Motors::default());
        thread.rumble();
        assert_eq!(*lock(&ORDER), ["stop SDL", "start HID"]);
        shared.select_output(false, transfer);
        shared.request(1, 9, Motors::default());
        thread.rumble();
        assert_eq!(*lock(&ORDER), ["stop SDL", "start HID", "release HID", "stop SDL"]);
    }

    #[test]
    fn shutdown_between_ticks_waits_for_the_owner_and_rejects_late_requests() {
        let shared = Shared::default();
        shared.request(0, 12, Motors::default());
        assert!(!shared.finish(|| panic!("still playing")));
        assert!(!shared.shutdown(Duration::ZERO));
        let mut sent = Vec::new();
        std::thread::scope(|scope| {
            let exit = scope.spawn(|| shared.shutdown(Duration::from_secs(2)));
            assert!(shared.finish(|| {
                shared.request(0, 12, Motors::default());
                assert_eq!(lock(&shared.rumble).pending[0], None);
                assert!(!lock(&shared.rumble).closed);
                send_rumble((0, 0), |left, right, ms| {
                    sent.push((left, right, ms));
                    true
                });
            }));
            assert!(exit.join().unwrap());
        });
        assert_eq!(sent, [(0, 0, 0)]);
        assert!(shared.shutdown(Duration::ZERO));
    }

    #[test]
    fn body_rumble_retries_only_a_refused_stop() {
        for (levels, failures, expected) in [
            ((42, 24), 1, 1),
            ((0, 0), 0, 1),
            ((0, 0), 1, 2),
            ((0, 0), 2, 2),
        ] {
            let mut attempts = 0;
            let sent = send_rumble(levels, |low, high, duration| {
                assert_eq!((low, high), levels);
                assert_eq!(duration, if levels == (0, 0) { 0 } else { RUMBLE_HOLD_MS });
                attempts += 1;
                attempts > failures
            });
            assert_eq!(attempts, expected);
            assert_eq!(sent, expected > failures);
        }
    }

    #[test]
    fn trigger_rumble_stops_even_if_the_first_stop_is_refused() {
        let levels = (u16::MAX, 32767);
        let mut unsupported = TriggerRumble::Unsupported;
        assert!(unsupported.update(levels, |_, _, _| unreachable!()));
        let mut pad = TriggerRumble::Idle;
        for failures in 0..=2 {
            assert!(pad.update(levels, |l, r, ms| (l, r, ms) == (levels.0, levels.1, RUMBLE_HOLD_MS)));
            let mut stops = 0;
            let sent = pad.update((0, 0), |l, r, ms| {
                assert_eq!((l, r, ms), (0, 0, 0));
                stops += 1;
                stops > failures
            });
            assert_eq!(sent, failures < 2);
            assert_eq!(stops, (failures + 1).min(2));
            assert!(pad.update((0, 0), |_, _, _| unreachable!()));
        }
    }

    #[test]
    fn explicit_native_wins_over_sdl_without_changing_other_modes() {
        use super::super::playstation::Mode;
        for sdl in [false, true] {
            assert!(prefer_hid(Mode::Native, sdl));
            assert!(!prefer_hid(Mode::Off, sdl));
            assert_eq!(prefer_hid(Mode::Auto, sdl), !sdl);
            assert_eq!(prefer_hid(Mode::Both, sdl), !sdl);
        }
    }

    #[test]
    fn only_an_open_pad_is_polled_every_tick() {
        let mut pads = [None; PADS];
        assert_eq!(period(&pads), IDLE_TICK);
        for slot in 0..PADS {
            pads[slot] = Some(());
            assert_eq!(period(&pads), TICK);
            pads[slot] = None;
        }
        assert_eq!(period(&pads), IDLE_TICK);
    }

    #[test]
    fn touchpad_click_and_back_both_map_to_view() {
        const SDL_GAMEPAD_BUTTON_BACK: c_int = 4;
        const SDL_GAMEPAD_BUTTON_TOUCHPAD: c_int = 20;

        assert_eq!(buttons_from(|b| b == SDL_GAMEPAD_BUTTON_TOUCHPAD), VIEW);
        assert_eq!(buttons_from(|b| b == SDL_GAMEPAD_BUTTON_BACK), VIEW);
        assert_eq!(
            buttons_from(|b| b == SDL_GAMEPAD_BUTTON_TOUCHPAD || b == SDL_GAMEPAD_BUTTON_BACK),
            VIEW
        );

        let raw = Raw {
            buttons: buttons_from(|b| b == SDL_GAMEPAD_BUTTON_TOUCHPAD),
            axes: [0; AXES],
        };
        assert_eq!(raw.state().buttons, VIEW);
        // XINPUT_GAMEPAD_BACK (0x0020) is reflected in edge-line `down()`.
        assert_eq!(raw.down(), 0x0020);
    }

    #[test]
    fn unmapped_sdl_buttons_do_not_leak_bits() {
        // Guide (5), Misc1 (15), Paddles (16..=19), Misc2+ (21..=25).
        assert_eq!(buttons_from(|b| matches!(b, 5 | 15..=19 | 21..=25)), 0);
        assert_eq!(buttons_from(|b| b == 0 || b == 6 || b == 20), A | MENU | VIEW);
    }
}
