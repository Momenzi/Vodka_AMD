//! Path traced light in place of the title's probes, reflections, lamps and
//! shadow masks (`VODKA_PT_FULL=1`). The rays walk the title's own top level and
//! read its own material records, textures, lights, sun and sky; DLSS Ray
//! Reconstruction makes the picture of what they find.
//!
//! The title's passes are found by the hash of their programs and used on their
//! own bindings: the probe trace names the material records of the frame, the
//! irradiance cache's shading holds the lights, the sun and the sky, and the
//! final gather holds the view. `pt/check.py` tells whether a new version
//! of the title or of VODKA still has them all.
use crate::{host::HostList, hostmem::Pool, pipeline::host::HostPipeline};
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::atomic::{
    AtomicBool, AtomicPtr, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex, OnceLock};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

pub mod menu;

/// The build for cards with memory to spare (`VODKA_PT_BIG=1` when building,
/// `-DBIG` for the shaders): DLAA up to 3440 x 1440, or 4K with DLSS Quality.
/// Each pixel takes some 193 bytes of video memory, used or not.
const BIG: bool = option_env!("VODKA_PT_BIG").is_some();
pub(crate) const PIXELS: u64 = if BIG { 19 << 18 } else { 1 << 21 };
/// The cells of the light cache, and how many of them get new light at most.
const CELLS: u64 = 1 << 19;
const CELLS_LIT: u64 = 1 << 17;
/// The areas of `shared.hlsli`, one after another.
const SMALL: u64 = 4096 + 256 * 256 * 8 + 256 * 256 * 8 + 256 * 256 + (64 + 64 * 36 * 24 * 16) + (48 * 48 * 12 * 32 + 1088);
/// The rays of a frame, 8 bytes each, and as much for what they find.
const RAYS: u64 = PIXELS * 2;
/// Places that are known by where their light comes from.
const HINTS: u64 = 1 << 14;
/// What is kept of water in front of the picture (`OFF_WATER`), at the very end.
const WATERS_SIZE: u64 = 256 + PIXELS * 16;
/// What each small square of the picture remembers: its lamps, and the light that
/// bounces on it; then the lamps, close together, and where water lies.
const KNOWN: u64 = 256 + PIXELS / 4 * 16 + 16384 * 16 + PIXELS / 4 * 3 + 49152 + 17664 + 133120;
/// Where the light of each tile comes from (`OFF_RISE`).
const RISES_SIZE: u64 = 16 + PIXELS / 4 + 16384;
const WORLD: u64 = 65536 + PIXELS * 40 + PIXELS / 16 + SMALL + PIXELS * 56 + 256 + CELLS * 56 + CELLS_LIT * 4 + 64 + RAYS * 16 + PIXELS * 4 + HINTS * (16 + 512 + 512 + 32) + KNOWN + PIXELS * 4 + 256 + PIXELS * 36 + PIXELS / 8 + 8192 + 4096 + RISES_SIZE + WATERS_SIZE;
const DUMP: usize = 8192;
/// Groups of 8 x 8 that cover the picture, whichever of its sizes fits in [`PIXELS`].
const FULL: (u32, u32) = if BIG { (480, 208) } else { (320, 180) };
const PROBE_TRACE: &str = "f22a76fcb967ee59";
const LIGHTS: &str = "a53a7977fe762268";
const SUN_RECORDS: &str = "a1b20bc47e3c9597";
/// `standard:CS_RaytracingResolve`: binds what the materials are made of.
const MATERIALS: &str = "32738648a576fea0";
/// standard_inst:CS_RaytracingResolve: what is said of each thing of a series.
const SERIES: &str = "008f3e09ac72b1e0";
/// `CS_ShadowRenderTiledCascades*`, in the title's order; the first has the
/// bindings the sun pass reads.
const SUN_FIRST: &str = "191ecaed66eea3b1";
const SUN_LAST: &str = "f133e35efed2a48a";
const GATHER_A: &str = "2dc364df5d3278b8";
const GATHER_B: &str = "940c2635dc1312f4";
/// The title's filter of the gathered light: reads the motion vectors.
const MOTION: &str = "34fb51b8a0312e82";

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VODKA_PT_FULL").as_deref() == Ok("1"))
}
/// Whether the stage of this program takes the private buffer (`u247`).
pub(crate) fn takes_world(hash: &str) -> bool {
    enabled() && matches!(hash, PROBE_TRACE | LIGHTS | GATHER_A | GATHER_B | SUN_RECORDS | SUN_FIRST | MATERIALS | SERIES | LAMP_SHADOWS | MOTION | LAMP_TILES | GLEAM_FILTER | GLEAM_BLUR | CONES | PROBES | TILES | HAZE | MATTER | PANE_TILES | PANES | WATERS)
}
/// The last of its passes over the lamps that shine in the haze.
const HAZE: &str = "9c15f00bc28065f6";
/// The first pass that reads what each surface is of: it knows which way threads
/// run.
const MATTER: &str = "f0c91b4d2578f5bf";
/// Whether this frame has light of ours for the haze.
static FOG: AtomicBool = AtomicBool::new(false);
/// Where the title puts its light probes, and its lists of tiles that mirror.
const PROBES: &str = "b538852f58c99307";
const TILES: &str = "2cc4c197ee29e291";
/// What of the title's own light is left out while ours stands in its place:
/// 1 its probes, 2 its mirrors, 4 its filter of the light, 8 its cones, 16 its
/// gather of the probes.
static CUT: AtomicU32 = AtomicU32::new(0);
fn cut(c: &Control, whole: u32) -> u32 {
    if whole == 0 || c.strength != 1.0 || c.split > 0.0 {
        return 0;
    }
    if whole & 4 == 0 { c.cut & !(2 | 8) } else { c.cut }
}
/// Whether this dispatch of the title's is left out.
pub(crate) fn skips(p: &HostPipeline) -> bool {
    if !p.compute || !enabled() {
        return false;
    }
    let cut = CUT.load(Relaxed);
    let Some(s) = p.stages.first().filter(|_| cut != 0) else { return false };
    let bit = match s.shader.hash.as_str() {
        PROBE_TRACE | "39f0e9aeb156a61c" | "cb6adcc6da2613ff" | "66d8f8f6a74feddb" | "ffdb43445541c981" | "b48d48f8304e5bd3"
        | "6bb493a39685ddcc" | "8cb27ccf2d50c606" | "51b2cf55e244b3f5" | "17e736204a05a105" => 1,
        "7168dd781ca7efb9" => 2,
        MOTION => 4,
        CONES | "3811b0734e389cd6" => 8,
        GATHER_A | GATHER_B => 16,
        _ => 0,
    };
    cut & bit != 0
}
/// The title's lists of the lamps of each tile of the picture, the last pass
/// over its reflections and the blur that may follow it.
const LAMP_TILES: &str = "307e048e4cdd99d4";
const GLEAM_FILTER: &str = "71883e40620a567a";
const GLEAM_BLUR: &str = "dce085c07b9414b6";
/// How open each pixel is, that the title darkens its mirrors by.
const CONES: &str = "117143a278e9a631";
/// Of the glass in front of the picture: its tiles, and the last pass over what
/// it mirrors.
const PANE_TILES: &str = "a14c1da4be7b9837";
const PANES: &str = "34992f2b65a789a5";
/// The last pass over what its water mirrors (`CS_TemporalResolve2_Water`).
const WATERS: &str = "9a33a94e28209a2f";
/// The areas of `shared.hlsli` that Ray Reconstruction's guides are taken from:
/// what is mirrored, with how far away it is.
pub(crate) const GLOW: u64 = 65536 + PIXELS * 24;
/// What each pixel's surface is, 16 bytes; the last 8 hold its varnish (`OFF_FG`).
pub(crate) const FACE: u64 = 65536;
/// Our light on each pixel, the sun there, and where the light of each tile
/// comes from (`raise.hlsli`).
pub(crate) const LIT: u64 = FACE + PIXELS * 16;
/// What is woven or velvet ("matter").
pub(crate) const STUFF: u64 = 65536 + PIXELS * 40 + PIXELS / 16 + SMALL + PIXELS * 56 + 256 + CELLS * 56 + CELLS_LIT * 4 + 64 + RAYS * 16;
pub(crate) const SUNNY: u64 = FACE + PIXELS * 36;
/// What the water passes keep.
pub(crate) const SEA: u64 = WORLD - WATERS_SIZE;
pub(crate) const RISE: u64 = WORLD - WATERS_SIZE - RISES_SIZE;
/// What this frame's light is made of: 1 paths on every pixel, 2 the lamps
/// too, 4 mirrors too, 8 with what glows. 0 none: the picture is the title's.
static WHOLE: AtomicU32 = AtomicU32::new(0);
/// The setting `glass`, as the last frame's gather read it.
static GLASS: AtomicU32 = AtomicU32::new(0);
/// The settings `water`, `wet`, `glints` and `drown`, likewise, as "samples" of glass.hlsl holds them.
static WATER: AtomicU32 = AtomicU32::new(0);
/// Whether the picture is one for Ray Reconstruction to make (`VODKA_PT_RR`).
pub(crate) fn wants_rr() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    if !enabled() || !*ON.get_or_init(|| std::env::var("VODKA_PT_RR").as_deref() != Ok("0")) {
        return false;
    }
    let c = *CONTROL.lock().unwrap_or_else(|e| e.into_inner());
    c.on
}
/// The model of Ray Reconstruction asked for while the game runs.
pub(crate) fn rr_model() -> Option<u32> {
    let model = CONTROL.lock().unwrap_or_else(|e| e.into_inner()).rr;
    (enabled() && model != 0).then_some(model)
}
/// Whether the sun's shadows are to be put into the water.
pub(crate) fn drowns() -> bool {
    WATER.load(Relaxed) >> 24 != 0
}
/// Whether to paint the water by what became of its shadows, to find a fault.
pub(crate) fn looks() -> bool {
    CONTROL.lock().unwrap_or_else(|e| e.into_inner()).look
}
/// How much of the surfaces' relief the denoiser is told of, 0 to 1 (raise.hlsli).
pub(crate) fn relief() -> f32 {
    CONTROL.lock().unwrap_or_else(|e| e.into_inner()).relief
}
/// How quickly the denoiser follows the light, 0 to 1; none: as it does by itself.
pub(crate) fn quick() -> Option<f32> {
    let quick = CONTROL.lock().unwrap_or_else(|e| e.into_inner()).quick;
    (enabled() && quick > 0.0).then_some(quick)
}
/// The private buffer, whatever it holds.
pub(crate) fn buffer() -> Option<&'static ID3D12Resource> {
    if enabled() { world() } else { None }
}
/// The private buffer, while the frame's mirrored light is ours.
pub(crate) fn mirrored() -> Option<&'static ID3D12Resource> {
    if enabled() && WHOLE.load(Relaxed) & 4 != 0 { world() } else { None }
}
/// As if the frame's mirrored light were ours, or not.
#[cfg(test)]
pub(crate) fn mirror_for_test(ours: bool) {
    WHOLE.store(if ours { 4 } else { 0 }, Relaxed);
}
/// Why the light cannot be ours in this frame, though it is asked for: our
/// paths are only a picture once Ray Reconstruction cleaned them, and there is
/// room for so many pixels.
fn hindered() -> Option<&'static str> {
    if crate::dlss::upscaler() != crate::dlss::DLSS {
        Some("Needs DLSS: set Upscaler to DLSS in F10")
    } else if crate::dlss::dispatch_sizes().is_some_and(|[w, h, ..]| u64::from(w) * u64::from(h) > PIXELS) {
        Some("Picture too large: lower Upscaling mode or the resolution")
    } else if REFUSED.load(Relaxed) {
        Some("The graphics card refused a step: update its driver")
    } else if OWN.load(Relaxed).is_null() {
        Some("Getting its shaders ready: longer the first time")
    } else if !crate::rr::ready() {
        Some("Ray Reconstruction is not running")
    } else {
        None
    }
}
fn whole(c: &Control, ready: bool) -> u32 {
    if c.on && c.strength > 0.0 && ready {
        1 | u32::from(c.lamps) << 1 | u32::from(c.mirrors) << 2 | u32::from(c.glow) << 3
    } else {
        0
    }
}

/// Serialize the menu and the first gather of each frame. Keep only the request
/// we suspended. Disabling through NR's normal switch retires its guides and
/// lets the presenter drain outstanding work on its own fences.
fn lighting(ready: impl FnOnce() -> bool) -> (Control, u32) {
    static RESUME_NR: Mutex<bool> = Mutex::new(false);
    let mut resume = RESUME_NR.lock().unwrap_or_else(|e| e.into_inner());
    let c = *CONTROL.lock().unwrap_or_else(|e| e.into_inner());
    // Read readiness without CONTROL held. Ray Reconstruction consults it too.
    let whole = whole(&c, c.on && ready());
    if whole != 0 {
        if crate::dlss::nr::asked() {
            *resume = true;
            crate::dlss::nr::ask(Some(false));
        }
    } else if std::mem::take(&mut *resume) {
        crate::dlss::nr::ask(Some(true));
    }
    (c, whole)
}

fn folder() -> Option<&'static PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| std::env::var_os("VODKA_PT_OUT").map(PathBuf::from).filter(|p| p.is_absolute() && p.is_dir()))
        .as_ref()
}
fn world() -> Option<&'static ID3D12Resource> {
    static BUFFER: OnceLock<Option<ID3D12Resource>> = OnceLock::new();
    BUFFER.get_or_init(|| crate::host::host()?.uav_buffer(Pool::RayTracing, WORLD)).as_ref()
}

/// What the user can change while the game runs (`control.txt`, F3, F2).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Control {
    on: bool,
    strength: f32,
    split: f32,
    bounces: u32,
    samples: u32,
    far: f32,
    clamp: f32,
    reach: f32,
    sun_reach: f32,
    sun: f32,
    lamps: bool,
    mirrors: bool,
    glow: bool,
    picks: u32,
    cut: u32,
    merge: f32,
    /// Every other pixel sends no new path while it still knows a way.
    half: bool,
    /// How far, by its distance, a pixel looks for plants in the picture.
    plants: f32,
    /// How much of the title's own measure of narrow places dims the light:
    /// everywhere, and among plants, which the rays' scene has not.
    deep: f32,
    green: f32,
    /// The same for what dull surfaces mirror.
    veil: f32,
    /// How near a lamp its housing does not shade it, and how near a plant its own do not.
    gap: f32,
    hedge: f32,
    /// Whose shade of trees: 0 the rays', 1 the title's for far lumps, 2 for all leaves.
    /// The rays' alone has the soft edge of the sun's disc.
    trees: u32,
    /// The title's shadow counts where it lets less than one part of this through.
    fine: f32,
    /// How strong the light is that surfaces send into the haze.
    fog: f32,
    /// Whether light that bounces takes what the picture already has.
    reuse: bool,
    /// Whether it asks only the lamps near where it lands.
    grid: bool,
    /// For how many frames a pixel keeps to a way it found light along, 2 to
    /// this; 0 none.
    restir: u32,
    /// How many pixels around may lend a pixel their ways.
    share: u32,
    /// Whether light that bounces ends in the light cache, and how many of its
    /// cells get new light each frame, in thousands.
    cache: bool,
    cells: u32,
    /// The least radius of a lamp, for the edge of its shadows.
    least: f32,
    /// The reference: long paths, nothing kept or shared, summed up for as long
    /// as the camera rests.
    still: bool,
    /// The model of Ray Reconstruction (1 A to 6 F), 0 the usual one.
    rr: u32,
    /// How quickly it follows the light: 0 as it does by itself, to 1.
    quick: f32,
    /// How much of the surfaces' relief it is told of: all is right for a picture it
    /// makes larger; one that has every pixel already looks grainy with it.
    relief: f32,
    /// Whether rays go by what others found from the same place before.
    hints: bool,
    /// How much of the light that bounces outdoors counts, 1 as it is.
    outdoor: f32,
    /// How much light the shade outdoors gets, 1 as it is.
    shade: f32,
    /// How much narrower than they are mirrors spread, 0 as they are.
    sharp: f32,
    /// What glass in front of the picture mirrors: 0 the title's, 1 ours, 2 ours
    /// and the title's own left out.
    glass: u32,
    /// What water in front of the picture mirrors: 0 the title's, 1 ours, 2 ours
    /// with a ray for every other pixel, in turn.
    water: u32,
    /// How much more of it than the title has it, 1 as much (glass.hlsl, `watery`).
    wet: f32,
    /// The sun's glints on its waves, 1 as strong as they are, 0 none of ours.
    glints: f32,
    /// How dark the sun's shadows in it are, 1 as dark as they would be, 0 none.
    drown: f32,
    /// How much of what lies under the water is seen through it, by a ray of ours (0 to 1).
    see: f32,
    /// Paints the water by what became of its shadows (rr/convert.rs, `drown`).
    look: bool,
    reload: u32,
}
impl Control {
    const START: Control = Control {
        on: true,
        strength: 1.0,
        split: 0.0,
        bounces: 6,
        samples: 1,
        far: 20000.0,
        clamp: 100.0,
        reach: 2000.0,
        sun_reach: 2000.0,
        sun: 1.0,
        lamps: true,
        mirrors: true,
        glow: true,
        picks: 1,
        cut: 3,
        merge: 0.5,
        half: false,
        plants: 1.0,
        deep: 0.55,
        green: 1.0,
        veil: 1.0,
        gap: 0.35,
        hedge: 0.5,
        trees: 1,
        fine: 1.0,
        fog: 1.0,
        reuse: false,
        grid: true,
        restir: 1,
        share: 2,
        cache: true,
        cells: 48,
        least: 0.004,
        still: false,
        rr: 0,
        quick: 0.5,
        relief: 1.0,
        hints: true,
        outdoor: 1.0,
        shade: 0.75,
        sharp: 1.0,
        glass: 1,
        water: 1,
        wet: 1.1,
        glints: 0.0,
        drown: 0.5,
        see: 0.22,
        look: false,
        reload: 0,
    };
    fn read(&mut self, text: &str) {
        for (key, value) in text.split_whitespace().filter_map(|w| w.split_once('=')) {
            let Ok(v) = value.parse::<f32>() else { continue };
            match key {
                "on" => self.on = v != 0.0,
                "strength" => self.strength = v.clamp(0.0, 4.0),
                "split" => self.split = v.clamp(0.0, 1.0),
                "bounces" => self.bounces = (v as u32).clamp(1, 8),
                "samples" => self.samples = (v as u32).clamp(1, 16),
                "far" => self.far = v.clamp(10.0, 20000.0),
                "clamp" => self.clamp = v.max(0.1),
                "reach" => self.reach = v.clamp(1.0, 5000.0),
                "sun" => self.sun = v.clamp(0.0, 1.0),
                "lamps" => self.lamps = v != 0.0,
                "mirrors" => self.mirrors = v != 0.0,
                "glow" => self.glow = v != 0.0,
                "picks" => self.picks = (v as u32).clamp(1, 8),
                "cut" => self.cut = v as u32 & 31,
                "merge" => self.merge = v.clamp(0.0, 2.0),
                "half" => self.half = v != 0.0,
                "plants" => self.plants = v.clamp(0.0, 4.0),
                "deep" => self.deep = v.clamp(0.0, 4.0),
                "green" => self.green = v.clamp(0.0, 4.0),
                "veil" => self.veil = v.clamp(0.0, 4.0),
                "gap" => self.gap = v.clamp(0.0, 2.0),
                "hedge" => self.hedge = v.clamp(0.0, 4.0),
                "trees" => self.trees = (v as u32).min(2),
                "fine" => self.fine = v.clamp(1.0, 100.0),
                "fog" => self.fog = v.clamp(0.0, 8.0),
                "reuse" => self.reuse = v != 0.0,
                "grid" => self.grid = v != 0.0,
                "restir" => self.restir = (v as u32).min(5),
                "share" => self.share = (v as u32).min(4),
                "cache" => self.cache = v != 0.0,
                "cells" => self.cells = (v as u32).clamp(1, 128),
                "least" => self.least = v.clamp(0.0, 0.5),
                "still" => self.still = v != 0.0,
                "rr" => self.rr = (v as u32).min(15),
                "quick" => self.quick = v.clamp(0.0, 1.0),
                "relief" => self.relief = v.clamp(0.0, 1.0),
                "hints" => self.hints = v != 0.0,
                "outdoor" => self.outdoor = v.clamp(0.0, 2.5),
                "shade" => self.shade = v.clamp(0.0, 2.5),
                "sharp" => self.sharp = v.clamp(0.0, 1.0),
                "glass" => self.glass = (v as u32).min(2),
                "water" => self.water = (v as u32).min(2),
                "wet" => self.wet = v.clamp(0.0, 15.0),
                "glints" => self.glints = v.clamp(0.0, 15.0),
                "drown" => self.drown = v.clamp(0.0, 15.0),
                "see" => self.see = v.clamp(0.0, 1.0),
                "look" => self.look = v != 0.0,
                "reload" => self.reload = v as u32,
                "sunreach" => self.sun_reach = v.clamp(1.0, 5000.0),
                _ => (),
            }
        }
    }
}
static CONTROL: Mutex<Control> = Mutex::new(Control::START);
/// F3 turns ours on and off, F2 shows both halves. VODKA has F5 to F11.
const KEYS: [i32; 2] = [0x72, 0x71];

#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(key: i32) -> i16;
}
/// The game's window is in front: a key pressed elsewhere is not for it.
fn in_front() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut process = 0;
    // SAFETY: plain queries; no window at all gives process 0.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut process)) };
    process == std::process::id()
}
fn control(frame: u64) {
    static TEXT: Mutex<String> = Mutex::new(String::new());
    static DOWN: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];
    let mut c = CONTROL.lock().unwrap_or_else(|e| e.into_inner());
    if frame % 8 == 0
        && let Some(text) = folder().and_then(|d| std::fs::read_to_string(d.join("control.txt")).ok())
    {
        let mut last = TEXT.lock().unwrap_or_else(|e| e.into_inner());
        if *last != text {
            c.read(&text);
            tracing::info!(control = ?*c, "PT full: settings");
            reload(c.reload);
            *last = text;
        }
    }
    for (key, down) in KEYS.into_iter().zip(&DOWN) {
        // SAFETY: reads the state of one key.
        let now = unsafe { GetAsyncKeyState(key) } as u16 & 0x8000 != 0;
        if !now {
            down.store(false, Relaxed);
        } else if !down.swap(true, Relaxed) && in_front() {
            if key == KEYS[0] {
                c.on = !c.on;
            } else {
                c.split = if c.split > 0.0 { 0.0 } else { 0.5 };
            }
            tracing::info!(on = c.on, split = c.split, "PT full: key");
        }
    }
}

/// The title's near top level as the probe trace bound it: its address in the
/// title's memory, never the host's, which is looked up again for each list.
static SCENE: AtomicU64 = AtomicU64::new(0);
/// The second near top level: vehicles, plants, people, street furniture.
static SCENE1: AtomicU64 = AtomicU64::new(0);
static SCENES: AtomicU64 = AtomicU64::new(0);
const LAMP_SHADOWS: &str = "559d9f0184e15fe3";
/// The structure the title's own rays to the lamps look for shadows in: the
/// one with every near object, not its reduced one.
pub(crate) fn swap_scene(hash: &str, title: Option<u64>) -> Option<u64> {
    if hash != LAMP_SHADOWS || !enabled() {
        return title;
    }
    let near = SCENE1.load(Relaxed);
    let c = *CONTROL.lock().unwrap_or_else(|e| e.into_inner());
    // Where the paths have the lamps, the few the title keeps (those of
    // vehicles) are shaded as it means them to be.
    if c.on && c.lamps && near != 0 && WHOLE.load(Relaxed) & 2 == 0 { Some(near) } else { title }
}
pub(crate) fn note_scene(hash: &str, view: u32, title: Option<u64>) {
    if enabled() && census() {
        note_order(|| format!("  scene {hash} view {view} at {:x}", title.unwrap_or(0)));
    }
    if view == 1 && enabled() && hash == PROBE_TRACE {
        SCENE1.store(title.unwrap_or(0), Relaxed);
    }
    if view == 0 && enabled() && hash == PROBE_TRACE && let Some(t) = title {
        SCENE.store(t, Relaxed);
        SCENES.fetch_add(1, Relaxed);
    }
}

/// `VODKA_PT_DEV`: the passes are taken from `shaders` in the run's folder where
/// it has them, and again each time the setting `reload` changes.
fn dev() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VODKA_PT_DEV").as_deref() == Ok("1"))
}
fn code(name: &str, built: &'static [u8]) -> Cow<'static, [u8]> {
    if dev()
        && let Some(read) = folder().and_then(|d| std::fs::read(d.join("shaders").join(format!("{name}.dxil"))).ok())
    {
        tracing::info!(name, bytes = read.len(), "PT full: a pass from the folder");
        return Cow::Owned(read);
    }
    Cow::Borrowed(built)
}
/// How often `reload` has been done: `on_root` makes its passes anew.
static ROUND: AtomicU32 = AtomicU32::new(0);
fn reload(asked: u32) {
    static LAST: AtomicU32 = AtomicU32::new(0);
    if !dev() || LAST.swap(asked, Relaxed) == asked {
        return;
    }
    std::thread::spawn(move || {
        let Some(made) = make_own() else { return };
        // The ones before stay: the card may still run them.
        OWN.store(Box::into_raw(Box::new(made)), Release);
        ROUND.fetch_add(1, Relaxed);
        tracing::info!(asked, "PT full: passes made anew");
    });
}

fn compute(root: &ID3D12RootSignature, code: &[u8]) -> windows::core::Result<ID3D12PipelineState> {
    let device = &crate::host::host().ok_or_else(windows::core::Error::empty)?.device;
    // SAFETY: the description borrows the live root and code for the call.
    unsafe {
        device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        })
    }
}
/// Our pipeline on the root signature of one of the title's.
fn on_root(p: &HostPipeline, name: &'static str, code: &'static [u8]) -> Option<ID3D12PipelineState> {
    // Some 40 passes; the title may make a pipeline of its own again, on another
    // root signature, and ours follow.
    const MOST: usize = 512;
    type Made = (ID3D12RootSignature, &'static str, Option<ID3D12PipelineState>);
    static MADE: Mutex<Vec<Made>> = Mutex::new(Vec::new());
    static OF: AtomicU32 = AtomicU32::new(0);
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    let round = ROUND.load(Relaxed);
    if OF.swap(round, Relaxed) != round {
        // Never freed: the card may still run them.
        std::mem::forget(std::mem::take(&mut *made));
    }
    if let Some((_, _, s)) = made.iter().find(|(r, n, _)| r.as_raw() == p.root.as_raw() && *n == name) {
        return s.clone();
    }
    if made.len() >= MOST {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!(name, "PT full: too many pipelines, the light is not complete"));
        return None;
    }
    let start = std::time::Instant::now();
    let state = compute(&p.root, &self::code(name, code))
        .map_err(|e| tracing::warn!(name, hash = %p.stages[0].shader.hash, %e, "PT full: pipeline refused"))
        .ok();
    if state.is_some() {
        tracing::info!(name, hash = %p.stages[0].shader.hash, ms = start.elapsed().as_millis() as u64, "PT full: pipeline ready");
    }
    made.push((p.root.clone(), name, state.clone()));
    state
}
/// The small programs of `stages.hlsl`: they follow each other, and the card
/// itself says how many groups the next ones need.
struct Steps {
    tally: ID3D12PipelineState,
    tally_more: ID3D12PipelineState,
    tally_none: ID3D12PipelineState,
    hints: ID3D12PipelineState,
    cells_aim: ID3D12PipelineState,
    cells_settle: ID3D12PipelineState,
    aim: ID3D12PipelineState,
    shoot: ID3D12PipelineState,
    shade: ID3D12PipelineState,
    shade_heavy: ID3D12PipelineState,
    leaf_sun: ID3D12PipelineState,
    go_on: ID3D12PipelineState,
    settle: ID3D12PipelineState,
    choose: ID3D12PipelineState,
    look: ID3D12PipelineState,
    mix: ID3D12PipelineState,
    even_find: ID3D12PipelineState,
    even: ID3D12PipelineState,
    /// Five counts of groups, 16 bytes apart.
    orders: ID3D12Resource,
    indirect: ID3D12CommandSignature,
}
impl Steps {
    fn new(host: &crate::host::Host, root: &ID3D12RootSignature) -> windows::core::Result<Steps> {
        let argument = D3D12_INDIRECT_ARGUMENT_DESC { Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, ..Default::default() };
        let desc = D3D12_COMMAND_SIGNATURE_DESC { ByteStride: 12, NumArgumentDescs: 1, pArgumentDescs: &argument, NodeMask: 0 };
        let mut indirect: Option<ID3D12CommandSignature> = None;
        // SAFETY: a description of one argument, no root arguments.
        unsafe { host.device.CreateCommandSignature(&desc, None::<&ID3D12RootSignature>, &mut indirect)? };
        Ok(Steps {
            tally: compute(root, &code("tally", include_bytes!("full_pt/tally.dxil")))?,
            tally_more: compute(root, &code("tallyMore", include_bytes!("full_pt/tallyMore.dxil")))?,
            tally_none: compute(root, &code("tallyNone", include_bytes!("full_pt/tallyNone.dxil")))?,
            hints: compute(root, &code("hints", include_bytes!("full_pt/hints.dxil")))?,
            cells_aim: compute(root, &code("cellsAim", include_bytes!("full_pt/cellsAim.dxil")))?,
            cells_settle: compute(root, &code("cellsSettle", include_bytes!("full_pt/cellsSettle.dxil")))?,
            aim: compute(root, &code("aim", include_bytes!("full_pt/aim.dxil")))?,
            shoot: compute(root, &code("shoot", include_bytes!("full_pt/shoot.dxil")))?,
            shade: compute(root, &code("shade", include_bytes!("full_pt/shade.dxil")))?,
            shade_heavy: compute(root, &code("shadeHeavy", include_bytes!("full_pt/shadeHeavy.dxil")))?,
            leaf_sun: compute(root, &code("leafSun", include_bytes!("full_pt/leafSun.dxil")))?,
            go_on: compute(root, &code("goOn", include_bytes!("full_pt/goOn.dxil")))?,
            settle: compute(root, &code("settle", include_bytes!("full_pt/settle.dxil")))?,
            choose: compute(root, &code("choose", include_bytes!("full_pt/choose.dxil")))?,
            look: compute(root, &code("look", include_bytes!("full_pt/look.dxil")))?,
            mix: compute(root, &code("mix", include_bytes!("full_pt/mix.dxil")))?,
            even_find: compute(root, &code("evenFind", include_bytes!("full_pt/evenFind.dxil")))?,
            even: compute(root, &code("even", include_bytes!("full_pt/even.dxil")))?,
            orders: host.uav_buffer(Pool::RayTracing, 256).ok_or_else(windows::core::Error::empty)?,
            indirect: indirect.ok_or_else(windows::core::Error::empty)?,
        })
    }
    /// What lies in the row of rays goes its way: what each meets, its colour,
    /// the sun behind leaves, and on from where nothing is known yet.
    /// # Safety
    /// `list` is open with our root signature and its arguments set.
    unsafe fn rays(&self, l: &ID3D12GraphicsCommandList, mark: &dyn Fn(&'static str), names: [&'static str; 4]) {
        // SAFETY: the caller's; the buffer of counts is ours alone, written by
        // the tallies and read by the card's own front end after them.
        unsafe {
            let turn = |from, to| turn(l, &self.orders, from, to);
            let count = |state: &ID3D12PipelineState| {
                l.SetPipelineState(state);
                l.Dispatch(1, 1, 1);
                l.ResourceBarrier(&[everything()]);
                turn(D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT);
            };
            let counted = |state: &ID3D12PipelineState, at: u64| {
                l.SetPipelineState(state);
                l.ExecuteIndirect(&self.indirect, 1, &self.orders, at, None, 0);
                l.ResourceBarrier(&[everything()]);
            };
            l.SetComputeRootUnorderedAccessView(4, self.orders.GetGPUVirtualAddress());
            mark(names[0]);
            count(&self.tally);
            counted(&self.shoot, 0);
            mark(names[1]);
            counted(&self.shade, 48);
            turn(D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            count(&self.tally_more);
            counted(&self.shade_heavy, 64);
            turn(D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            mark(names[2]);
            count(&self.tally_more);
            counted(&self.leaf_sun, 16);
            mark(names[3]);
            counted(&self.go_on, 32);
            turn(D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        }
    }
}
/// # Safety
/// `l` is open and `what` is in the state `from`.
unsafe fn turn(l: &ID3D12GraphicsCommandList, what: &ID3D12Resource, from: D3D12_RESOURCE_STATES, to: D3D12_RESOURCE_STATES) {
    let mut change = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: std::mem::ManuallyDrop::new(Some(what.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: from,
                StateAfter: to,
            }),
        },
    };
    // SAFETY: the caller's; the reference taken above is given back.
    unsafe {
        l.ResourceBarrier(std::slice::from_ref(&change));
        std::mem::ManuallyDrop::drop(&mut (*change.Anonymous.Transition).pResource);
    }
}
struct Own {
    root: ID3D12RootSignature,
    settings: ID3D12PipelineState,
    ready: ID3D12PipelineState,
    grid: ID3D12PipelineState,
    cells_find: ID3D12PipelineState,
    paths: ID3D12PipelineState,
    steps: Steps,
    skin: ID3D12PipelineState,
    fog: ID3D12PipelineState,
    notes: ID3D12PipelineState,
    sun_trace: ID3D12PipelineState,
    sun_compose: ID3D12PipelineState,
    glass: Panes,
    water: Panes,
}
/// The passes of `glass.hlsl`, with a count of groups of their own: the title may
/// run them beside others.
struct Panes {
    find: ID3D12PipelineState,
    tally: ID3D12PipelineState,
    trace: ID3D12PipelineState,
    mix: ID3D12PipelineState,
    orders: ID3D12Resource,
}
/// What `prepare` made, or what `reload` last did (`dev`).
static OWN: AtomicPtr<Own> = AtomicPtr::new(std::ptr::null_mut());
static REFUSED: AtomicBool = AtomicBool::new(false);
/// Our passes; none while they are being made: the title's own light stays until
/// they are all there.
fn own() -> Option<&'static Own> {
    prepare();
    // SAFETY: made whole by `prepare` or `reload`, and never freed.
    unsafe { OWN.load(Acquire).as_ref() }
}
/// Makes our passes beside the game, from its start on. The first time a driver
/// sees them it needs half a minute and more for them, and the title closes
/// itself when one frame lasts that long.
pub(crate) fn prepare() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    if !enabled() {
        return;
    }
    ONCE.call_once(|| {
        let make = || {
            let start = std::time::Instant::now();
            let Some(made) = make_own() else {
                REFUSED.store(true, Relaxed);
                return;
            };
            let made = Box::into_raw(Box::new(made));
            // (Those of `reload` are newer. Either stays: nothing here is freed.)
            let _ = OWN.compare_exchange(std::ptr::null_mut(), made, Release, Relaxed);
            tracing::info!(ms = start.elapsed().as_millis() as u64, "PT full: passes ready");
        };
        if let Err(e) = std::thread::Builder::new().name("pt-prepare".into()).spawn(make) {
            REFUSED.store(true, Relaxed);
            tracing::warn!(%e, "PT full: own pipelines refused");
        }
    });
}
fn make_own() -> Option<Own> {
    let make = || -> windows::core::Result<Own> {
        let host = crate::host::host().ok_or_else(windows::core::Error::empty)?;
        let device = &host.device;
        let paths = &code("paths", include_bytes!("full_pt/paths.dxil"));
        // SAFETY: the container holds the root signature it was compiled with.
        let root: ID3D12RootSignature = unsafe { device.CreateRootSignature(0, paths)? };
        Ok(Own {
            settings: compute(&root, &code("settings", include_bytes!("full_pt/settings.dxil")))?,
            ready: compute(&root, &code("ready", include_bytes!("full_pt/ready.dxil")))?,
            grid: compute(&root, &code("grid", include_bytes!("full_pt/grid.dxil")))?,
            cells_find: compute(&root, &code("cellsFind", include_bytes!("full_pt/cellsFind.dxil")))?,
            paths: compute(&root, paths)?,
            steps: Steps::new(host, &root)?,
            skin: compute(&root, &code("skin", include_bytes!("full_pt/skin.dxil")))?,
            fog: compute(&root, &code("fog", include_bytes!("full_pt/fog.dxil")))?,
            notes: compute(&root, &code("notes", include_bytes!("full_pt/notes.dxil")))?,
            sun_trace: compute(&root, &code("sunTrace", include_bytes!("full_pt/sunTrace.dxil")))?,
            sun_compose: compute(&root, &code("sunCompose", include_bytes!("full_pt/sunCompose.dxil")))?,
            glass: Panes {
                find: compute(&root, &code("glassFind", include_bytes!("full_pt/glassFind.dxil")))?,
                tally: compute(&root, &code("glassTally", include_bytes!("full_pt/glassTally.dxil")))?,
                trace: compute(&root, &code("glassTrace", include_bytes!("full_pt/glassTrace.dxil")))?,
                mix: compute(&root, &code("glassMix", include_bytes!("full_pt/glassMix.dxil")))?,
                orders: host.uav_buffer(Pool::RayTracing, 256).ok_or_else(windows::core::Error::empty)?,
            },
            water: Panes {
                find: compute(&root, &code("waterFind", include_bytes!("full_pt/waterFind.dxil")))?,
                tally: compute(&root, &code("waterTally", include_bytes!("full_pt/waterTally.dxil")))?,
                trace: compute(&root, &code("waterTrace", include_bytes!("full_pt/waterTrace.dxil")))?,
                mix: compute(&root, &code("waterMix", include_bytes!("full_pt/waterMix.dxil")))?,
                orders: host.uav_buffer(Pool::RayTracing, 256).ok_or_else(windows::core::Error::empty)?,
            },
            root,
        })
    };
    make().map_err(|e| tracing::warn!(%e, "PT full: own pipelines refused")).ok()
}

fn everything() -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER { pResource: std::mem::ManuallyDrop::new(None) }),
        },
    }
}
fn barrier(list: &HostList) {
    // SAFETY: a global UAV barrier on an open list.
    unsafe { list.list.ResourceBarrier(&[everything()]) }
}

/// `VODKA_PT_ORDER`: the title's dispatches of two whole frames, by list, now
/// and then, in `order-<frame>.txt`.
static CENSUS: Mutex<Option<Vec<String>>> = Mutex::new(None);
fn census() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VODKA_PT_ORDER").is_some())
}
fn note_order(line: impl FnOnce() -> String) {
    if let Some(lines) = CENSUS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        lines.push(line());
    }
}
fn census_frame(frame: u64) {
    let mut c = CENSUS.lock().unwrap_or_else(|e| e.into_inner());
    match frame % 600 {
        300 => *c = Some(Vec::new()),
        302 => {
            if let (Some(lines), Some(dir)) = (c.take(), folder()) {
                let _ = std::fs::write(dir.join(format!("order-{frame}.txt")), lines.join("\n"));
            }
        }
        _ => (),
    }
}

/// Where an indirect dispatch's group counts lie: one after another for the
/// title's materials.
pub(crate) fn note_arguments(at: u64) {
    if enabled() && census() {
        note_order(|| format!("  args {at:x}"));
    }
}
/// Before a dispatch of the title's, all of whose arguments are set. True if
/// the list's compute root signature is another afterwards.
pub(crate) fn before(list: &HostList, p: &HostPipeline, shifts: impl FnOnce() -> Option<u64>) -> bool {
    if !p.compute || !enabled() {
        return false;
    }
    let Some(s) = p.stages.first() else { return false };
    let hash = s.shader.hash.as_str();
    if census() {
        note_order(|| format!("{} {hash}{}", list.id(), if list.compute { " compute" } else { "" }));
    }
    let Some(param) = s.pt_world else { return false };
    let Some(w) = world() else { return false };
    // SAFETY: an open list with the stage's root signature; the buffer lives
    // as long as the process.
    unsafe { list.list.SetComputeRootUnorderedAccessView(param, w.GetGPUVirtualAddress()) };
    let run = |jobs: &[(&'static str, &'static [u8], [u32; 3])]| -> bool {
        let mut ready = Vec::with_capacity(jobs.len());
        for &(name, code, groups) in jobs {
            let Some(state) = on_root(p, name, code) else { return false };
            ready.push((state, groups));
        }
        list.flush_pending_barriers();
        for (state, [x, y, z]) in &ready {
            barrier(list);
            // SAFETY: the pipelines are made for the bound root signature and
            // read what the title's own dispatch reads.
            unsafe {
                list.list.SetPipelineState(state);
                list.list.Dispatch(*x, *y, *z);
            }
        }
        barrier(list);
        // SAFETY: the title's own pipeline again.
        unsafe { list.list.SetPipelineState(&p.pso) };
        true
    };
    match hash {
        PROBE_TRACE => {
            run(&[("records", include_bytes!("full_pt/records.dxil"), [1, 1, 1])]);
            false
        }
        LIGHTS => {
            static LAST: AtomicU64 = AtomicU64::new(0);
            if LAST.swap(list.id(), Relaxed) != list.id() {
                describe(p);
                run(&[
                    ("lampsBegin", include_bytes!("full_pt/lampsBegin.dxil"), [1, 1, 1]),
                    ("lampsMask", include_bytes!("full_pt/lampsMask.dxil"), [64, 1, 1]),
                    ("lampsCopy", include_bytes!("full_pt/lampsCopy.dxil"), [4, 1, 1]),
                    ("sky", include_bytes!("full_pt/sky.dxil"), [4, 4, 1]),
                    ("clouds", include_bytes!("full_pt/clouds.dxil"), [32, 32, 1]),
                    ("skyFine", include_bytes!("full_pt/skyFine.dxil"), [32, 32, 1]),
                ]);
            }
            false
        }
        SUN_RECORDS => {
            run(&[("sunRecords", include_bytes!("full_pt/sunRecords.dxil"), [1, 1, 1])]);
            false
        }
        // Each time: the tables may move from frame to frame.
        MATERIALS => {
            run(&[("materials", include_bytes!("full_pt/materials.dxil"), [1, 1, 1])]);
            false
        }
        SERIES => {
            run(&[("series", include_bytes!("full_pt/series.dxil"), [1, 1, 1])]);
            false
        }
        LAMP_SHADOWS => {
            run(&[("nightInputs", include_bytes!("full_pt/nightInputs.dxil"), [1, 1, 1])]);
            false
        }
        LAMP_TILES | GLEAM_FILTER | GLEAM_BLUR | CONES | PROBES | TILES | HAZE | MATTER | MOTION => false,
        PANE_TILES => false,
        PANES => {
            PANES_DONE.store(0, Relaxed);
            if WHOLE.load(Relaxed) & 4 == 0 || GLASS.load(Relaxed) == 0 {
                return false;
            }
            let Some(shifts) = shifts() else { return false };
            run(&[("glassInputs", include_bytes!("full_pt/glassInputs.dxil"), [FULL.0, FULL.1, 1])]) && panes(list, shifts, 0)
        }
        WATERS => {
            WATERS_DONE.store(0, Relaxed);
            let how = WATER.load(Relaxed);
            if WHOLE.load(Relaxed) & 4 == 0 || how == 0 {
                return false;
            }
            let Some(shifts) = shifts() else { return false };
            run(&[
                ("waterBegin", include_bytes!("full_pt/waterBegin.dxil"), [1, 1, 1]),
                ("waterInputs", include_bytes!("full_pt/waterInputs.dxil"), [FULL.0, FULL.1, 1]),
            ]) && panes(list, shifts, how)
        }
        SUN_FIRST => sun(list, shifts, run),
        _ => gather(list, p, w, shifts, run),
    }
}

/// What every pass of ours on its own root signature binds.
fn own_root(list: &HostList, own: &Own, w: &ID3D12Resource, at: [u64; 5], shifts: u64, words: &[u32; 16]) {
    let [scene, instances, scene1, instances1, pool] = at;
    let l = &list.list;
    // SAFETY: the title's view heap is bound; our root signature indexes it as
    // the title's own ray tracing passes do. All buffers outlive the list.
    unsafe {
        l.SetComputeRootSignature(&own.root);
        l.SetComputeRootUnorderedAccessView(1, w.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(2, instances);
        l.SetComputeRootUnorderedAccessView(3, pool);
        l.SetComputeRootUnorderedAccessView(4, w.GetGPUVirtualAddress());
        l.SetComputeRootShaderResourceView(5, scene);
        l.SetComputeRootShaderResourceView(6, shifts);
        l.SetComputeRootShaderResourceView(7, scene1);
        l.SetComputeRootUnorderedAccessView(8, instances1);
        l.SetComputeRoot32BitConstants(0, 16, words.as_ptr().cast(), 0);
    }
}
/// The near top levels as this list may read them.
fn scenes(list: &HostList) -> Option<([u64; 5], bool)> {
    let title = SCENE.load(Relaxed);
    if title == 0 {
        return None;
    }
    let (scene, instances) = crate::rt::structure(list, Some(title), PROBE_TRACE, 0)?;
    let title1 = SCENE1.load(Relaxed);
    let near = if title1 == 0 { None } else { crate::rt::structure(list, Some(title1), PROBE_TRACE, 1) };
    let (scene1, instances1) = near.unwrap_or((scene, instances));
    Some(([scene, instances, scene1, instances1, crate::rt::pool()?], near.is_some()))
}
fn sun_words(c: &Control, second: bool) -> [u32; 16] {
    let mut words = [0u32; 16];
    words[0] = c.fine.to_bits();
    words[1] = c.trees;
    words[4] = if c.on { c.sun } else { 0.0 }.to_bits();
    words[5] = c.split.to_bits();
    words[7] = u32::from(second);
    words[13] = c.sun_reach.to_bits();
    words
}
/// The last list whose title shadow passes ours is laid over.
static SUN_LIST: AtomicU64 = AtomicU64::new(0);
static SHIFTS: AtomicU64 = AtomicU64::new(0);
/// Before the first of the title's shadow mask passes: what they read.
fn sun(
    list: &HostList,
    shifts: impl FnOnce() -> Option<u64>,
    run: impl Fn(&[(&'static str, &'static [u8], [u32; 3])]) -> bool,
) -> bool {
    SUN_LIST.store(0, Relaxed);
    let c = *CONTROL.lock().unwrap_or_else(|e| e.into_inner());
    if WHOLE.load(Relaxed) == 0 || !c.on || c.sun <= 0.0 {
        return false;
    }
    let Some(shifts) = shifts() else { return false };
    if run(&[("sunInputs", include_bytes!("full_pt/sunInputs.dxil"), [1, 1, 1])]) {
        SHIFTS.store(shifts, Relaxed);
        SUN_LIST.store(list.id(), Relaxed);
    }
    false
}
/// After the last of them: a ray to the sun where they found it lit, one to
/// what is near for each pixel, and ours over the title's.
fn sun_over(list: &HostList) -> bool {
    if SUN_LIST.swap(0, Relaxed) != list.id() {
        return false;
    }
    let c = *CONTROL.lock().unwrap_or_else(|e| e.into_inner());
    if c.sun <= 0.0 {
        return false;
    }
    let (Some(own), Some(w), Some((at, second))) = (own(), world(), scenes(list)) else { return false };
    list.note_gpu_work();
    barrier(list);
    own_root(list, own, w, at, SHIFTS.load(Relaxed), &sun_words(&c, second));
    let l = &list.list;
    // SAFETY: as in `own_root`; the depth, the normals and the mask are what
    // the title's dispatches before this used, in this list.
    unsafe {
        crate::cardzones::own(list, "PT sun trace");
        l.SetPipelineState(&own.sun_trace);
        l.Dispatch(FULL.0, FULL.1, 1);
        l.ResourceBarrier(&[everything()]);
        crate::cardzones::own(list, "PT sun compose");
        l.SetPipelineState(&own.sun_compose);
        l.Dispatch(FULL.0, FULL.1, 1);
        l.ResourceBarrier(&[everything()]);
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| tracing::info!(second, "PT full: first sun pass"));
    barrier(list);
    true
}

/// The lists ours of the glass and of the water were last recorded in.
static PANES_DONE: AtomicU64 = AtomicU64::new(0);
static WATERS_DONE: AtomicU64 = AtomicU64::new(0);
/// What windows and windscreens mirror (`glass.hlsl`); `glassPut` brings it into
/// the title's picture of it after the title's own pass. True if the list's compute root signature is another afterwards.
/// `water`: 0 for the glass, else as [`WATER`] has it.
fn panes(list: &HostList, shifts: u64, water: u32) -> bool {
    let c = *CONTROL.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(own), Some(w), Some((at, near))) = (own(), world(), scenes(list)) else { return false };
    let mut words = words(&c, WHOLE.load(Relaxed), CUT.load(Relaxed), near);
    words[14] |= EARLY;
    if water != 0 {
        words[1] = water;
    }
    list.note_gpu_work();
    own_root(list, own, w, at, shifts, &words);
    crate::cardzones::own(list, if water != 0 { "PT water" } else { "PT glass" });
    // SAFETY: as in `own_root`.
    unsafe { pane_passes(&list.list, own, if water != 0 { &own.water } else { &own.glass }, water != 0, &words) };
    static ONCE: std::sync::Once = std::sync::Once::new();
    static WET: std::sync::Once = std::sync::Once::new();
    if water != 0 {
        WET.call_once(|| tracing::info!(near, water = water & 3, "PT full: first water"));
        WATERS_DONE.store(list.id(), Relaxed);
    } else {
        ONCE.call_once(|| tracing::info!(near, "PT full: first glass"));
        PANES_DONE.store(list.id(), Relaxed);
    }
    true
}
/// # Safety
/// `l` is open with our root signature and its arguments set (`own_root`), and
/// `glassInputs` has run.
unsafe fn pane_passes(l: &ID3D12GraphicsCommandList, own: &Own, g: &Panes, wet: bool, words: &[u32; 16]) {
    // SAFETY: the caller's; the counts are written by the tally alone and read
    // by the card's front end after it.
    unsafe {
        let go = |state: &ID3D12PipelineState, x: u32, y: u32| {
            l.SetPipelineState(state);
            l.Dispatch(x, y, 1);
            l.ResourceBarrier(&[everything()]);
        };
        l.SetComputeRootUnorderedAccessView(4, g.orders.GetGPUVirtualAddress());
        go(&own.ready, 1, 1);
        if words[14] & GRID != 0 {
            go(&own.grid, 48 / 8, 48 * 12 / 8);
        }
        go(&g.find, FULL.0, FULL.1);
        go(&g.tally, 1, 1);
        turn(l, &g.orders, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT);
        // (water: not every pixel has a ray, but each is mixed)
        for (state, at) in [(&g.trace, 0), (&g.mix, if wet { 16 } else { 0 })] {
            l.SetPipelineState(state);
            l.ExecuteIndirect(&own.steps.indirect, 1, &g.orders, at, None, 0);
            l.ResourceBarrier(&[everything()]);
        }
        turn(l, &g.orders, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    }
}

/// Once: which of the title's table entries the light pass's registers are.
fn describe(p: &HostPipeline) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let s = &p.stages[0];
        tracing::info!(user = ?s.user_data, cbvs = ?s.promoted_cbvs, srvs = ?s.promoted_srvs, tables = ?s.promoted_table_srvs,
            fallback = s.fallback, lean = s.lean, "PT full: light pass bindings");
    });
}

fn gather(
    list: &HostList,
    p: &HostPipeline,
    w: &ID3D12Resource,
    shifts: impl FnOnce() -> Option<u64>,
    run: impl Fn(&[(&'static str, &'static [u8], [u32; 3])]) -> bool,
) -> bool {
    // Once per frame, before its first gather: both are in one list. (Lists
    // are recorded side by side: no count of frames holds here.)
    static DONE: AtomicU64 = AtomicU64::new(0);
    static FRAMES: AtomicU64 = AtomicU64::new(0);
    if SCENES.load(Relaxed) == 0 || DONE.swap(list.id(), Relaxed) == list.id() {
        return false;
    }
    let frame = FRAMES.fetch_add(1, Relaxed);
    control(frame);
    let (c, whole) = lighting(|| hindered().is_none());
    if census() {
        census_frame(frame);
    }
    let (Some(own), Some(shifts), Some(host)) = (own(), shifts(), crate::host::host()) else { return false };
    let Some((at, near)) = self::scenes(list) else { return false };
    let second = p.stages[0].shader.hash == GATHER_B;
    if WHOLE.swap(whole, Relaxed) != whole {
        tracing::info!(whole, "PT full: way");
    }
    let cut = cut(&c, whole);
    if CUT.swap(cut, Relaxed) != cut {
        tracing::info!(cut, "PT full: left out");
    }
    // Beside the title's own picture its own rays are needed.
    GLASS.store(if c.glass == 2 && (c.split > 0.0 || c.strength != 1.0) { 1 } else { c.glass }, Relaxed);
    let sixteenths = |v: f32| ((v * 16.0).round() as u32).min(255);
    WATER.store(if c.water == 0 { 0 } else { c.water | ((c.see * 63.0).round() as u32).min(63) << 2 | sixteenths(c.wet) << 8 | sixteenths(c.glints) << 16 | sixteenths(c.drown) << 24 }, Relaxed);
    if whole == 0 {
        FOG.store(false, Relaxed);
        return false;
    }
    let (name, every): (&str, &'static [u8]) = if second {
        ("gbufferFullB", include_bytes!("full_pt/gbufferFullB.dxil"))
    } else {
        ("gbufferFullA", include_bytes!("full_pt/gbufferFullA.dxil"))
    };
    if !run(&[(name, every, [FULL.0, FULL.1, 1])]) {
        return false;
    }
    if whole & 2 != 0 && !run(&[("lampsSame", include_bytes!("full_pt/lampsSame.dxil"), [4, 1, 1])]) {
        return false;
    }
    if !run(&[("begin", include_bytes!("full_pt/begin.dxil"), [1, 1, 1])]) {
        return false;
    }
    if whole & 4 != 0 {
        // Without it car paint has no varnish: no reason to stop.
        if second {
            run(&[("paintB", include_bytes!("full_pt/paintB.dxil"), [FULL.0, FULL.1, 1])]);
        } else {
            run(&[("paintA", include_bytes!("full_pt/paintA.dxil"), [FULL.0, FULL.1, 1])]);
        }
    }
    let haze = c.fog > 0.0 && c.split == 0.0;
    FOG.store(haze, Relaxed);
    if frame == 0 {
        tracing::info!(second, "PT full: first frame");
        crate::pipeline::entry::world();
    }
    let shot = notes(frame, host);
    let words = words(&c, whole, cut, near);
    list.note_gpu_work();
    let l = &list.list;
    own_root(list, own, w, at, shifts, &words);
    // SAFETY: as in `own_root`.
    unsafe {
        passes(l, own, &words, haze.then_some(c.fog), &|name| crate::cardzones::own(list, name));
        if let Some(shot) = shot {
            l.SetComputeRootUnorderedAccessView(4, shot.buffer.GetGPUVirtualAddress());
            l.SetPipelineState(&own.notes);
            l.Dispatch(1, 1, 1);
            l.ResourceBarrier(&[everything()]);
            list.hold(Box::new(Export(shot)));
        }
    }
    true
}

/// All the light of a frame, from what the picture shows to what lies in the
/// private buffer for the title's own passes to take.
/// # Safety
/// `l` is open with our root signature and its arguments set (`own_root`).
unsafe fn passes(l: &ID3D12GraphicsCommandList, own: &Own, words: &[u32; 16], haze: Option<f32>, mark: &dyn Fn(&'static str)) {
    // SAFETY: the caller's.
    unsafe {
        let go = |state: &ID3D12PipelineState, x: u32, y: u32, z: u32| {
            l.SetPipelineState(state);
            l.Dispatch(x, y, z);
            l.ResourceBarrier(&[everything()]);
        };
        go(&own.settings, 1, 1, 1);
        go(&own.ready, 1, 1, 1);
        if words[14] & HINTED != 0 {
            mark("PT hints");
            go(&own.steps.hints, 256, (HINTS / 256) as u32, 1);
        }
        if words[14] & GRID != 0 {
            mark("PT lamp grid");
            go(&own.grid, 48 / 8, 48 * 12 / 8, 1);
        }
        let s = &own.steps;
        if words[14] & CACHE != 0 {
            mark("PT cells find");
            go(&own.cells_find, (CELLS / 64) as u32, 1, 1);
            mark("PT cells aim");
            go(&s.cells_aim, 64, (CELLS_LIT / 64 / 64) as u32, 1);
            s.rays(l, mark, ["PT cells shoot", "PT cells shade", "PT cells leaf sun", "PT cells go on"]);
            mark("PT cells settle");
            go(&s.cells_settle, 64, (CELLS_LIT / 64 / 64) as u32, 1);
            go(&s.tally_none, 1, 1, 1);
        }
        if words[14] & REFERENCE != 0 {
            mark("PT paths");
            go(&own.paths, FULL.0, FULL.1, 1);
        } else {
            mark("PT aim");
            go(&s.aim, FULL.0, FULL.1, 1);
            for part in 0..(RAYS / PIXELS) as u32 {
                l.SetComputeRoot32BitConstants(0, 1, [words[6] | part << 24].as_ptr().cast(), 6);
                s.rays(l, mark, ["PT shoot", "PT shade", "PT leaf sun", "PT go on"]);
            }
            l.SetComputeRoot32BitConstants(0, 1, [words[6]].as_ptr().cast(), 6);
            mark("PT settle");
            go(&s.settle, FULL.0, FULL.1, 1);
        }
        mark("PT choose");
        go(&s.choose, FULL.0, FULL.1, 1);
        mark("PT look");
        go(&s.look, FULL.0, FULL.1, 1);
        // The haze has nothing to do with the picture: it runs beside "mix".
        if let Some(haze) = haze {
            mark("PT haze and mix");
            l.SetComputeRoot32BitConstants(0, 1, [words[0].min(2)].as_ptr().cast(), 0);
            l.SetComputeRoot32BitConstants(0, 1, [haze.to_bits()].as_ptr().cast(), 11);
            l.SetPipelineState(&own.fog);
            l.Dispatch(16, 9, 6);
            l.SetComputeRoot32BitConstants(0, 1, [words[0]].as_ptr().cast(), 0);
            l.SetComputeRoot32BitConstants(0, 1, [words[11]].as_ptr().cast(), 11);
        } else {
            mark("PT mix");
        }
        go(&s.mix, FULL.0, FULL.1, 1);
        if words[14] & REFERENCE == 0 {
            mark("PT even");
            go(&s.even_find, FULL.0, FULL.1, 1);
            go(&s.even, FULL.0, FULL.1, 1);
        }
        mark("PT skin");
        go(&own.skin, FULL.0, FULL.1, 1);
    }
}

/// Switches of `tune` (`trace.hlsl`).
const CACHE: u32 = 0x200;
const REFERENCE: u32 = 0x400;
const PICTURE: u32 = 0x800;
const HALF: u32 = 0x1000;
const GRID: u32 = 0x2000;
const HINTED: u32 = 0x4000;
const EARLY: u32 = 0x8000;
/// The settings as the passes of ours read them.
fn words(c: &Control, whole: u32, cut: u32, near: bool) -> [u32; 16] {
    let part = |v: f32, bit: u32| ((v * 100.0).round() as u32).min(1023) << bit;
    let grid = if c.grid && c.lamps { GRID } else { 0 };
    let tune = if c.still {
        REFERENCE | grid
    } else {
        c.restir.min(5) | c.share.min(4) << 6 | grid
            | if c.cache { CACHE } else { 0 }
            | if c.reuse { PICTURE } else { 0 }
            | if c.half { HALF } else { 0 }
            | if c.hints { HINTED } else { 0 }
    };
    [
        if c.still { 8 } else { c.bounces },
        c.samples,
        c.plants.to_bits(),
        part(c.deep, 0) | part(c.green, 10) | part(c.veil, 20),
        c.strength.to_bits(),
        c.split.to_bits(),
        whole | ((c.merge * 100.0) as u32) << 8 | cut << 16 | ((c.sharp * 50.0).round() as u32) << 26,
        u32::from(near),
        c.far.to_bits(),
        c.clamp.to_bits(),
        c.gap.to_bits(),
        c.hedge.to_bits(),
        c.reach.to_bits(),
        c.sun_reach.to_bits(),
        tune | ((c.least * 500.0).round() as u32).min(255) << 16 | ((c.outdoor * 100.0).round() as u32).min(255) << 24,
        c.picks | c.cells * 16 << 8 | ((c.shade * 100.0).round() as u32).min(255) << 20,
    ]
}

/// After the title's dispatch, with its arguments still set.
/// True if the list's compute root signature is another afterwards.
pub(crate) fn after(list: &HostList, p: &HostPipeline) -> bool {
    if !p.compute || !enabled() {
        return false;
    }
    let Some(s) = p.stages.first() else { return false };
    if s.shader.hash.as_str() == SUN_LAST {
        return sun_over(list);
    }
    type Job = (&'static str, &'static [u8], [u32; 3]);
    const EVERY: [u32; 3] = [FULL.0, FULL.1, 1];
    let whole = WHOLE.load(Relaxed);
    let hash = s.shader.hash.as_str();
    let glass = if hash == PANE_TILES { GLASS.load(Relaxed) } else { 0 };
    let jobs: &[Job] = match hash {
        HAZE if whole != 0 && FOG.load(Relaxed) => &[("fogLight", include_bytes!("full_pt/fogLight.dxil"), EVERY)],
        MOTION if whole != 0 => &[
            ("putLight", include_bytes!("full_pt/putLight.dxil"), EVERY),
            ("putWaves", include_bytes!("full_pt/putWaves.dxil"), [FULL.0 / 2, FULL.1 / 2, 1]),
        ],
        MATTER if whole != 0 && !s.promoted_table_srvs.is_empty() => &[("matter", include_bytes!("full_pt/matter.dxil"), EVERY)],
        MATTER if whole != 0 => &[("matterLists", include_bytes!("full_pt/matterLists.dxil"), EVERY)],
        GLEAM_FILTER if whole & 4 != 0 => &[("putGleam", include_bytes!("full_pt/putGleam.dxil"), EVERY)],
        GLEAM_BLUR if whole & 4 != 0 => &[("putGleamB", include_bytes!("full_pt/putGleamB.dxil"), EVERY)],
        CONES if whole & 4 != 0 => &[("wideCone", include_bytes!("full_pt/wideCone.dxil"), EVERY)],
        PROBES if CUT.load(Relaxed) & 1 != 0 => &[("noProbes", include_bytes!("full_pt/noProbes.dxil"), [64, 32, 1])],
        TILES if CUT.load(Relaxed) & 2 != 0 => &[("noTiles", include_bytes!("full_pt/noTiles.dxil"), [1, 1, 1])],
        PANE_TILES if whole & 4 != 0 && glass == 2 => &[("noPanes", include_bytes!("full_pt/noPanes.dxil"), [1, 1, 1])],
        PANES if PANES_DONE.swap(0, Relaxed) == list.id() => &[("glassPut", include_bytes!("full_pt/glassPut.dxil"), EVERY)],
        WATERS if WATERS_DONE.swap(0, Relaxed) == list.id() => &[("waterPut", include_bytes!("full_pt/waterPut.dxil"), EVERY)],
        LAMP_TILES if whole & 2 != 0 => &[
            ("lampsNone", include_bytes!("full_pt/lampsNone.dxil"), [1, 1, 1]),
            ("lampsKnown", include_bytes!("full_pt/lampsKnown.dxil"), [16, 1, 1]),
            ("lampsTaken", include_bytes!("full_pt/lampsTaken.dxil"), [60, 34, 1]),
        ],
        _ => return false,
    };
    let (Some(param), Some(w)) = (s.pt_world, world()) else { return false };
    let mut ready = Vec::with_capacity(jobs.len());
    for &(name, code, groups) in jobs {
        let Some(state) = on_root(p, name, code) else {
            // Without it only the play of waves on hulls is missing.
            if name == "putWaves" {
                continue;
            }
            return false;
        };
        ready.push((state, groups));
    }
    barrier(list);
    // SAFETY: the same root signature and arguments as the title's dispatch.
    unsafe {
        list.list.SetComputeRootUnorderedAccessView(param, w.GetGPUVirtualAddress());
        for (state, [x, y, z]) in &ready {
            list.list.SetPipelineState(state);
            list.list.Dispatch(*x, *y, *z);
            list.list.ResourceBarrier(&[everything()]);
        }
        list.list.SetPipelineState(&p.pso);
    }
    barrier(list);
    false
}

// ------------------------------------------------------------------- the log
struct Shot {
    buffer: ID3D12Resource,
    at: usize,
    frame: u64,
}
struct Export(Arc<Shot>);
/// Now and then, or when `request.txt` asks: what the passes counted.
fn notes(frame: u64, host: &crate::host::Host) -> Option<Arc<Shot>> {
    let asked = frame % 4 == 0 && folder().is_some_and(|d| std::fs::remove_file(d.join("request.txt")).is_ok());
    // Some 40 lines each time: for whoever works on it, not for a player's log.
    if !asked && !(dev() && frame % 600 == 60) {
        return None;
    }
    let (buffer, at) = host.shared_buffer(Pool::RayTracing, DUMP as u64)?;
    // SAFETY: a new buffer of that size, mapped for as long as it lives.
    unsafe { std::ptr::write_bytes(at, 0, DUMP) };
    Some(Arc::new(Shot { buffer, at: at as usize, frame }))
}
impl Drop for Export {
    fn drop(&mut self) {
        let shot = self.0.clone();
        let _ = std::thread::Builder::new().name("pt-log".into()).spawn(move || tell(&shot));
    }
}
fn tell(shot: &Shot) {
    // SAFETY: the list that wrote it has retired; the resource is held.
    let bytes = unsafe { std::slice::from_raw_parts(shot.at as *const u8, DUMP) };
    let word = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    let real = |i: usize| f32::from_bits(word(i));
    tracing::info!(
        frame = shot.frame, tick = word(0), full = ?[word(16), word(20)], still = word(24), exposure = real(28), level = real(124),
        clouds = ?[real(380), real(368), real(372)], theirs = ?[real(1008), real(1012), real(1016), real(1020)], memory = real(996),
        records = ?[word(32), word(36), word(40), word(44)], sun = ?[real(48), real(52), real(56)], sun_on = word(60),
        sun_rgb = ?[real(64), real(68), real(72)], lamps = word(76), lamp_tick = word(92), sky_tick = word(96),
        camera = ?[real(80), real(84), real(88)], rays = word(384), sky = word(388), looks = word(392),
        cells_lit = word(2176), cells = word(2180), "PT full: statistics"
    );
    let base = 1024;
    let marks = word(base + 128);
    let order: Vec<u32> = (0..marks.min(64)).map(|i| word(base + 132 + 4 * ((marks - marks.min(64) + i) as usize & 63))).map(|v| v & 255).collect();
    let n = word(base + 472).max(1) as f32 * 4096.0;
    let mean = |at: usize| word(base + at) as f32 / n;
    // The numbers of the materials no rule is known for, as far as rays met them.
    let unknown: Vec<usize> = (0..512).filter(|n| word(base + 1088 + n / 32 * 4) >> (n % 32) & 1 != 0).collect();
    tracing::info!(?unknown, "PT full: materials without a rule");
    // Panes that rays went through, vehicles, and materials without a rule.
    for at in (0..8).map(|i| 4096 + i * 256).filter(|&at| word(at) != 0) {
        let record: Vec<String> = (0..28).map(|i| format!("{:x}", word(at + 8 + i * 4))).collect();
        let constants: Vec<String> = (0..32).map(|i| at + 120 + i * 4).map(|i| if (1e-4..1e4).contains(&real(i).abs()) { format!("{:.3}", real(i)) } else { format!("{:x}", word(i)) }).collect();
        tracing::info!(number = word(at + 8) >> 22, record = record.join(" "), constants = constants.join(" "), pictures = ?[format!("{:08x}", word(at + 248)), format!("{:08x}", word(at + 252))], "PT full: a pane");
    }
    for at in (0..12).map(|i| 6144 + i * 96).filter(|&at| word(at) != 0) {
        let car = |i: usize| word(at + 4 + i * 4);
        tracing::info!(
            number = (word(at) - 1) & 1023, instance = car(0), part = car(1), record = car(2) / 116, head = format!("{:x}", car(19)), paints = car(14), first = car(8), paint = car(9),
            rgb = format!("{:06x}", car(3)), row = format!("{:x}", car(4)), over = f32::from_bits(car(5)), finish = format!("{:x}", car(6)), own = format!("{:06x}", car(7)), said = format!("{:x}", car(18)),
            coat = format!("{:x} {:x}", car(10), car(20)), marks = ?[car(15), car(16)], shift = car(17), vertex = format!("{:x}", car(21)),
            colour = ?[f32::from_bits(car(11)), f32::from_bits(car(12)), f32::from_bits(car(13))], "PT full: a vehicle"
        );
    }
    for at in (0..8).map(|i| 7296 + i * 32).filter(|&at| word(at) != 0) {
        tracing::info!(number = word(at) - 1, words = ?(1..8).map(|i| format!("{:x}", word(at + i * 4))).collect::<Vec<_>>(), "PT full: a strange material");
    }
    let look = base + 640;
    let kinds: Vec<u32> = (0..16).map(|i| word(look + 4 * i)).collect();
    let half = |v: u32| { let (e, m) = ((v >> 10) & 31, v & 1023); if e == 0 { m as f32 / 16_777_216.0 } else { (1.0 + m as f32 / 1024.0) * (e as f32 - 15.0).exp2() } };
    let some: Vec<String> = (0..12).map(|i| look + 64 + 32 * i).map(|a| format!(
        "type {} flags {:04x} size {:.3} {:.3} power {:.4} soft {:.4} bounce {:.3} mono {:.3} away {:.1}",
        word(a) & 3, word(a) >> 16, real(a + 4), real(a + 8), real(a + 12), real(a + 16), real(a + 20), half(word(a + 24) << 5), real(a + 28))).collect();
    tracing::info!(?kinds, ?some, "PT full: lamps");
    let taken: u32 = (0..32).map(|i| word(base + 4 * i).count_ones()).sum();
    tracing::info!(
        whole = word(base + 392), matched = word(base + 388), taken, lamps_title = word(base + 508), placed = word(base + 504), lamp_away = real(base + 436), light_tick = word(base + 400), light_size = ?[word(base + 404), word(base + 408)],
        gleam = ?[word(base + 412), word(base + 416), word(base + 420)], blur = ?[word(base + 424), word(base + 428), word(base + 432)],
        light_title = mean(464), light_ours = mean(468), gleam_title = mean(476), gleam_ours = mean(480),
        paint = word(base + 512), haze_title = word(base + 528) as f32 / (4096.0 * word(base + 536).max(1) as f32), haze_ours = word(base + 532) as f32 / (4096.0 * word(base + 536).max(1) as f32),
        glow = ?[word(base + 484), word(base + 488), word(base + 496)], woven = word(base + 548), velvet = word(base + 552), lamps_beside = word(base + 556), bulbs = word(base + 636), middle = ?(real(7552), real(7556), real(7560), word(7564)), water = ?[word(base + 460), word(base + 500) & 0x7fff, word(base + 500) >> 16 & 0x7fff, word(base + 500) >> 15 & 1, word(base + 500) >> 31], see_through = word(base + 564), glass = ?[word(base + 600), word(base + 604) & 0xffff, word(base + 604) >> 16, word(base + 608) & 0xffff, word(base + 608) >> 16, word(base + 612)], went = real(base + 616), sky = ?[word(base + 620) & 0xffff, word(base + 620) >> 16], sky_reach = real(base + 624), sky_up = ?[half(word(base + 628) & 0xffff), half(word(base + 628) >> 16)], sky_near = ?[half(word(base + 632) & 0xffff), half(word(base + 632) >> 16)], hour = real(base + 492), ?order, "PT full: whole"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wall in front of the camera under an even sky, nothing else in the
    /// world: every pass of a frame runs on the card, in order, and the wall is
    /// lit. With `LARP_D3D12_DEBUG=1` the debug layer watches.
    #[test]
    #[ignore = "run alone on a hardware adapter with ray tracing"]
    fn a_frame_on_the_card() {
        const W: u32 = 256;
        const H: u32 = 128;
        const FG: usize = 65536;
        const LIGHT: u64 = FG as u64 + PIXELS * 16;
        const TICK: u32 = 2;
        let host = crate::host::host().expect("D3D12 host");
        let device = &host.device;
        let messages = device.cast::<ID3D12InfoQueue>().ok();
        let own: &Own = Box::leak(Box::new(make_own().expect("every pipeline")));
        let world = host.uav_buffer(Pool::RayTracing, WORLD).unwrap();
        let [empty, nothing] = [0; 2].map(|_| host.uav_buffer(Pool::RayTracing, 1 << 16).unwrap());
        let buffer = |size: u64, heap, flags, state| {
            let heap = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: flags,
                ..Default::default()
            };
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: plain creation.
            unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.unwrap();
            made.unwrap()
        };
        // What the title's passes would have left.
        let size = FG + (W * H * 16) as usize;
        let up = buffer(size as u64, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
        let light = u64::from(W * H) * 8;
        let back = buffer(light, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
        let f = f32::to_bits;
        let mut words32 = vec![0u32; size / 4];
        let mut put = |at: usize, v: &[u32]| words32[at / 4..at / 4 + v.len()].copy_from_slice(v);
        put(0, &[TICK, 0x5054_3237, W / 2, H / 2, W, H]);
        put(28, &[f(1.0), 3, 0, TICK, 0, 0, 0, f(1.0), 0, 0, 0, 0, 0, 0, 0, 0, TICK, TICK]);
        for old in 0..2 {
            put(128 + old * 96, &[f(1.0), 0, 0, f(1.0), 0, 0, f(0.5), 0, 0, f(1.0), 0, 0, 0, 0, 0, 0]);
        }
        const HALF: u32 = 0x3800;
        (0..32 * 32).for_each(|i| put(1024 + i * 8, &[HALF | HALF << 16, HALF]));
        // (0, -1, 0): towards the camera.
        (0..(W * H) as usize).for_each(|i| put(FG + i * 16, &[f(5.0), 32768, 100, 0x0080_0080]));
        // SAFETY: a mapped upload buffer of `size` bytes, and plain creations.
        let (queue, pool, list, fence, heap, stages) = unsafe {
            let mut at = std::ptr::null_mut();
            up.Map(0, None, Some(&mut at)).unwrap();
            std::ptr::copy_nonoverlapping(words32.as_ptr(), at.cast::<u32>(), words32.len());
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
            let pool: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list: ID3D12GraphicsCommandList4 = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &pool, None).unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 64,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .unwrap();
            let stages = std::cell::RefCell::new(Vec::new());
            (queue, pool, list, fence, heap, stages)
        };
        if let Some(m) = &messages {
            // SAFETY: the queue of messages lives as long as the host.
            unsafe { m.ClearStoredMessages() };
        }
        // A pane two metres away over the left half, facing the camera, and the
        // even sky as mirrors see it.
        const GLASS: u64 = WORLD - WATERS_SIZE - RISES_SIZE - 4096 - 8192 - PIXELS / 8 - PIXELS * 36 - 256;
        const PANE: u64 = GLASS + 256 + PIXELS * 4;
        const FOUND: u64 = GLASS + 256 + PIXELS * 20 + PIXELS * 8;
        // And level water two metres ahead over the lower half, a ray for every other pixel.
        const SEA: u64 = WORLD - WATERS_SIZE;
        const WET: u64 = SEA + 256 + PIXELS * 8;
        const FINE: u64 = 65536 + PIXELS * 40 + PIXELS / 16 + 4096 + 256 * 256 * 8;
        const FINE_SIZE: usize = 256 * 256 * 8;
        let layer_size = (W * H * 8) as usize;
        let sea = (layer_size + FINE_SIZE + 256) as u64;
        let more = buffer(sea + layer_size as u64, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
        let mirror = buffer(light, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
        let sea_mirror = buffer(light, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
        let mut said_ = vec![0u32; (layer_size + FINE_SIZE + 256 + layer_size) / 4];
        let lower = (W * H / 2) as usize * 2;
        said_[sea as usize / 4 + lower..].chunks_exact_mut(2).for_each(|v| v.copy_from_slice(&[2048 | 2048 << 12, f(0.5)]));
        (0..(W * H) as usize).filter(|i| i % (W as usize) < W as usize / 2).for_each(|i| said_[i * 2..i * 2 + 2].copy_from_slice(&[2048, f(0.5)]));
        said_[layer_size / 4..(layer_size + FINE_SIZE) / 4].chunks_exact_mut(2).for_each(|v| v.copy_from_slice(&[HALF | HALF << 16, HALF]));
        let head = (layer_size + FINE_SIZE) / 4;
        said_[head] = 1;
        said_[head + 4..head + 6].copy_from_slice(&[W, H]);
        said_[head + 51] = 1;
        for old in 0..2 {
            said_[head + 8 + old * 16..head + 24 + old * 16].copy_from_slice(&[f(1.0), 0, 0, f(1.0), 0, 0, f(0.5), 0, 0, f(1.0), 0, 0, 0, 0, 0, 0]);
        }
        said_[head + 40..head + 42].copy_from_slice(&[f(1.0), 0]);
        // SAFETY: a mapped upload buffer of that size.
        unsafe {
            let mut at = std::ptr::null_mut();
            more.Map(0, None, Some(&mut at)).unwrap();
            std::ptr::copy_nonoverlapping(said_.as_ptr(), at.cast::<u32>(), said_.len());
        }
        let uav = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        let tree = buffer(1 << 16, D3D12_HEAP_TYPE_DEFAULT, uav, D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE);
        let control = Control { on: true, strength: 1.0, samples: 1, bounces: 3, ..Control::START };
        let words = words(&control, 1, 0, true);
        // SAFETY: everything recorded outlives the wait below.
        unsafe {
            let turn = |r: &ID3D12Resource, from, to| {
                let mut change = D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                            pResource: std::mem::ManuallyDrop::new(Some(r.clone())),
                            Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                            StateBefore: from,
                            StateAfter: to,
                        }),
                    },
                };
                list.ResourceBarrier(std::slice::from_ref(&change));
                std::mem::ManuallyDrop::drop(&mut (*change.Anonymous.Transition).pResource);
            };
            list.BuildRaytracingAccelerationStructure(
                &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                    DestAccelerationStructureData: tree.GetGPUVirtualAddress(),
                    Inputs: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
                        ..Default::default()
                    },
                    ScratchAccelerationStructureData: empty.GetGPUVirtualAddress(),
                    ..Default::default()
                },
                None,
            );
            list.ResourceBarrier(&[everything()]);
            list.CopyBufferRegion(&world, 0, &up, 0, size as u64);
            list.CopyBufferRegion(&world, FINE, &more, layer_size as u64, FINE_SIZE as u64);
            list.CopyBufferRegion(&world, GLASS, &more, (layer_size + FINE_SIZE) as u64, 256);
            list.CopyBufferRegion(&world, SEA, &more, (layer_size + FINE_SIZE) as u64, 256);
            for y in 0..u64::from(H) {
                list.CopyBufferRegion(&world, PANE + y * u64::from(W) * 8, &more, y * u64::from(W) * 8, u64::from(W) * 8);
                list.CopyBufferRegion(&world, WET + y * u64::from(W) * 8, &more, sea + y * u64::from(W) * 8, u64::from(W) * 8);
            }
            turn(&world, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            list.SetDescriptorHeaps(&[Some(heap.clone())]);
            list.SetComputeRootSignature(&own.root);
            for slot in [1, 2, 3, 4, 8] {
                let to = if slot == 1 { &world } else { &empty };
                list.SetComputeRootUnorderedAccessView(slot, to.GetGPUVirtualAddress());
            }
            list.SetComputeRootShaderResourceView(5, tree.GetGPUVirtualAddress());
            list.SetComputeRootShaderResourceView(6, nothing.GetGPUVirtualAddress());
            list.SetComputeRootShaderResourceView(7, tree.GetGPUVirtualAddress());
            list.SetComputeRoot32BitConstants(0, 16, words.as_ptr().cast(), 0);
            for _ in 0..2 {
                passes(&list, own, &words, Some(1.0), &|name| stages.borrow_mut().push(name));
            }
            let mut early = words;
            early[14] |= EARLY;
            list.SetComputeRoot32BitConstants(0, 16, early.as_ptr().cast(), 0);
            pane_passes(&list, own, &own.glass, false, &early);
            early[1] = 2 | 16 << 8;
            list.SetComputeRoot32BitConstants(0, 16, early.as_ptr().cast(), 0);
            pane_passes(&list, own, &own.water, true, &early);
            turn(&world, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
            list.CopyBufferRegion(&back, 0, &world, LIGHT, light);
            list.CopyBufferRegion(&mirror, 0, &world, FOUND, light);
            list.CopyBufferRegion(&sea_mirror, 0, &world, WET, light);
            list.Close().unwrap();
            queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            queue.Signal(&fence, 1).unwrap();
            fence.SetEventOnCompletion(1, windows::Win32::Foundation::HANDLE::default()).unwrap();
            device.GetDeviceRemovedReason().expect("the card held");
        }
        drop(pool);
        let mut said = Vec::new();
        if let Some(m) = &messages {
            // SAFETY: sizes as the queue gives them.
            unsafe {
                for i in 0..m.GetNumStoredMessages() {
                    let mut n = 0usize;
                    let _ = m.GetMessage(i, None, &mut n);
                    let mut room = vec![0u64; n.div_ceil(8)];
                    let one = room.as_mut_ptr().cast::<D3D12_MESSAGE>();
                    if m.GetMessage(i, Some(one), &mut n).is_ok() && (*one).Severity.0 <= D3D12_MESSAGE_SEVERITY_WARNING.0 {
                        said.push(std::ffi::CStr::from_ptr((*one).pDescription.cast()).to_string_lossy().into_owned());
                    }
                }
            }
        }
        eprintln!("debug layer: {} , {} messages", messages.is_some(), said.len());
        assert!(said.is_empty(), "{said:#?}");
        // SAFETY: the copy is done; `light` bytes.
        let seen: Vec<u64> = unsafe {
            let mut at = std::ptr::null_mut();
            back.Map(0, None, Some(&mut at)).unwrap();
            std::slice::from_raw_parts(at.cast::<u64>(), (W * H) as usize).to_vec()
        };
        let real = |v: u64| { let v = v as u32; let (e, m) = ((v >> 10) & 31, v & 1023); if e == 31 { f32::NAN } else if e == 0 { m as f32 / 16_777_216.0 } else { (1.0 + m as f32 / 1024.0) * (e as f32 - 15.0).exp2() } };
        let red: Vec<f32> = seen.iter().map(|&v| real(v & 0xffff)).collect();
        let mean = red.iter().sum::<f32>() / red.len() as f32;
        let lit = red.iter().filter(|v| **v > 0.0).count() as f32 / red.len() as f32;
        eprintln!("wall: mean {mean}, lit {lit}, stages {:?}", stages.borrow());
        assert!(mean.is_finite() && mean > 0.05 && mean < 5.0 && lit > 0.9, "{mean} {lit}");
        // SAFETY: the copy is done; rows of W x 8 bytes.
        let red9 = |v: u64| if v >> 58 == 0 { 0.0 } else { (v & 511) as f32 * (((v >> 27) & 31) as f32 - 24.0).exp2() };
        let of = |mirror: &ID3D12Resource| -> Vec<f32> { unsafe {
            let mut at = std::ptr::null_mut();
            mirror.Map(0, None, Some(&mut at)).unwrap();
            std::slice::from_raw_parts(at.cast::<u64>(), (W * H) as usize).iter().map(|&v| red9(v)).collect()
        } };
        let glass = of(&mirror);
        let wet = of(&sea_mirror);
        let half_of = |left: bool| glass.iter().enumerate().filter(move |(i, _)| (i % (W as usize) < W as usize / 2) == left).map(|(_, v)| *v);
        let (low, high) = half_of(true).fold((f32::MAX, 0.0f32), |(a, b), v| (a.min(v), b.max(v)));
        eprintln!("glass: {low} to {high}, beside it {}", half_of(false).fold(0.0f32, f32::max));
        // Ours looks up at the sky, or down at what lies under it (a part of it).
        assert!(low > 0.1 && high < 0.52 && half_of(false).all(|v| v == 0.0), "{low} {high}");
        let (none, water) = wet.split_at(wet.len() / 2);
        let (low, high) = water.iter().fold((f32::MAX, 0.0f32), |(a, b), v| (a.min(*v), b.max(*v)));
        eprintln!("water: {low} to {high}, above it {}", none.iter().fold(0.0f32, |a, b| a.max(*b)));
        // All of it, those without a ray too, mirrors nothing but the even sky.
        assert!(low > 0.45 && high < 0.52 && none.iter().all(|v| *v == 0.0), "{low} {high}");
    }
}
