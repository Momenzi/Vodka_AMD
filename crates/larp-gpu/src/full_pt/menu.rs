//! What the F1 menu shows of the path tracing, and what it changes.

use super::{CONTROL, Control, WHOLE, enabled, folder, hindered};
use std::sync::atomic::Ordering::Relaxed;

/// The profiles: a name, a line about it, and what it sets, as `control.txt` has
/// it. The launcher of the pack has the same four.
pub const PROFILES: [(&str, &str, &str); 4] = [
    ("Light", "Fastest, a little more noise", "samples=1 bounces=3 picks=1 half=1 cells=32 reach=1200 sunreach=1200 restir=1 share=2"),
    ("Normal", "Recommended", "samples=1 bounces=6 picks=1 half=0 cells=48 reach=2000 sunreach=2000 restir=1 share=2"),
    ("High", "Two paths a pixel, more reach", "samples=2 bounces=6 picks=2 half=0 cells=96 reach=2500 sunreach=2500 restir=1 share=2"),
    ("Max", "Four paths, eight bounces", "samples=4 bounces=8 picks=4 half=0 cells=128 reach=3500 sunreach=3500 restir=1 share=2"),
];

/// VODKA's settings that count otherwise while the path tracing is on: the key,
/// what becomes of it, and why. `Forced on` and `Switched off` are what this code
/// does (`wants_rr`, `cut`); `Replaced` is still worked out, then written over.
pub const TAKEN: [(&str, &str, &str); 14] = [
    ("ray_reconstruction", "Forced on", "Always on with path tracing, whatever you chose: nothing else cleans the grain of the rays."),
    ("upscaler", "Must be DLSS", "With any other upscaler path tracing pauses, as Ray Reconstruction is a part of DLSS."),
    ("global_illumination_quality", "Switched off", "The game's own bounce light is not traced: ours lights the scene. A few of its steps still run. Medium is the tested value."),
    ("reflection_quality", "Switched off", "The game's own reflections are not traced: ours are shown, at their full size whatever this says. Low saves memory."),
    ("directional_shadow_quality", "Replaced", "Sun shadows on surfaces are traced. The game still draws its own for people, far trees and haze: Low is enough."),
    ("shadow_soft_shadows", "Keep on Low", "The rays make the shade of trees. Higher values blur the game's own so much that it hides sunlight from them."),
    ("directional_screen_space_shadow_quality", "Replaced", "The rays already make the fine sun shadows this adds. Leave it on its default."),
    ("local_shadow_quality", "Replaced", "Lamp shadows on surfaces are traced. Headlights, haze and hair still use the game's: Low is enough."),
    ("rt_directional_shadows", "Replaced", "Our rays stand in for these. Leave it on its default, or they are paid for twice."),
    ("rt_local_shadows", "Replaced", "Our rays stand in for these. Leave it on its default, or they are paid for twice."),
    ("water_lighting_quality", "Replaced nearby", "Sea, rivers and pools near you are lit by our rays. It still counts in the distance."),
    ("frame_generation", "Keep off", "Never tested with path tracing. The launcher turns it off at each start."),
    ("raw_reflections", "Keep off", "It changes the very steps path tracing uses. Never tested together."),
    ("neural_rendering", "Switched off", "Paused while path tracing runs. Your setting applies again when path tracing stops or pauses."),
];

/// What becomes of this setting now, if path tracing takes it over.
pub fn takes(key: &str) -> Option<&'static str> {
    let c = enabled().then(|| *CONTROL.lock().unwrap_or_else(|e| e.into_inner())).filter(|c| c.on)?;
    let how = TAKEN.iter().find(|t| t.0 == key)?.1;
    let ours = how == "Forced on" || super::whole(&c, hindered().is_none()) != 0;
    (ours && (how == "Forced on" || how == "Switched off" || how.starts_with("Replaced"))).then_some(how)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Status {
    pub on: bool,
    /// The light of the last frame was ours.
    pub running: bool,
    /// Why it cannot be, although it is on.
    pub hindered: Option<&'static str>,
    pub split: bool,
    /// The one whose every value is set, if any.
    pub profile: Option<usize>,
    pub paths: u32,
    pub bounces: u32,
    /// Ray Reconstruction made the last picture.
    pub denoised: bool,
    /// Width and height rendered at, then shown at.
    pub sizes: Option<[u32; 4]>,
    /// How busy the card is, in percent.
    pub busy: Option<f32>,
}

fn with(c: &Control, i: usize) -> Control {
    let mut c = *c;
    c.read(PROFILES[i].2);
    c
}

/// Whether this run has path tracing, on or off.
pub fn there() -> bool {
    enabled()
}

/// `None` when this run has no path tracing at all.
pub fn status() -> Option<Status> {
    if !enabled() {
        return None;
    }
    let c = *CONTROL.lock().unwrap_or_else(|e| e.into_inner());
    Some(Status {
        on: c.on,
        running: c.on && WHOLE.load(Relaxed) & 1 != 0,
        hindered: hindered().filter(|_| c.on),
        split: c.split > 0.0,
        profile: (0..PROFILES.len()).find(|&i| with(&c, i) == c),
        paths: c.samples,
        bounces: c.bounces,
        denoised: crate::rr::made_the_last(),
        sizes: crate::dlss::dispatch_sizes(),
        busy: crate::overlay::card_busy(),
    })
}

pub fn turn(on: bool) {
    CONTROL.lock().unwrap_or_else(|e| e.into_inner()).on = on;
    sync_neural_rendering();
    tracing::info!(on, "PT full: menu");
}

/// Keep the F10 switch and the renderer in step even between gathers.
pub fn sync_neural_rendering() -> bool {
    enabled() && super::lighting(|| hindered().is_none()).1 != 0
}

pub fn side_by_side(split: bool) {
    CONTROL.lock().unwrap_or_else(|e| e.into_inner()).split = if split { 0.5 } else { 0.0 };
    tracing::info!(split, "PT full: menu");
}

/// `text` with the values of `new` in place of its own.
fn merged(text: &str, new: &str) -> String {
    let key = |word: &str| word.split_once('=').map(|(k, _)| k.to_owned());
    let set: Vec<_> = new.split_whitespace().filter_map(key).collect();
    let kept = text.split_whitespace().filter(|w| key(w).is_none_or(|k| !set.contains(&k)));
    kept.chain(new.split_whitespace()).collect::<Vec<_>>().join(" ")
}

/// Takes a profile from the next frame on.
pub fn take(i: usize) {
    let Some((name, _, values)) = PROFILES.get(i) else { return };
    CONTROL.lock().unwrap_or_else(|e| e.into_inner()).read(values);
    tracing::info!(profile = name, "PT full: menu");
    // The file is read again when it changes: it must say the same.
    if let Some(path) = folder().map(|d| d.join("control.txt")) {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        if let Err(error) = std::fs::write(&path, merged(&text, values)) {
            tracing::warn!(%error, "PT full: control.txt not written");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neural_rendering_follows_live_light_and_resumes_only_if_requested() {
        use super::super::lighting;
        use crate::dlss::nr;

        // The renderer and its switches are process globals.
        const CHILD: &str = "LARP_TEST_PT_NR";
        if std::env::var_os(CHILD).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env(CHILD, "1").env("VODKA_PT_FULL", "1").output().unwrap();
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert!(result.status.success() && stdout.contains("1 passed;"), "{stdout}{}", String::from_utf8_lossy(&result.stderr));
            return;
        }
        let frame = |ready| lighting(|| ready).1 != 0;
        assert_eq!(TAKEN.iter().find(|row| row.0 == "neural_rendering").unwrap().1, "Switched off");
        nr::ask(Some(true));
        assert!(!frame(false) && nr::asked()); // Still preparing at startup.
        assert!(frame(true) && !nr::asked());
        side_by_side(true);
        assert!(frame(true) && !nr::asked());
        nr::ask(Some(true)); // A late request must not slip through.
        assert!(frame(true) && !nr::asked());
        turn(false);
        assert!(nr::asked() && nr::epoch() == 0);
        assert!(!frame(true) && nr::asked());
        turn(true);
        assert!(frame(true) && !nr::asked());
        assert!(!frame(false) && nr::asked()); // Paused.
        assert!(frame(true) && !nr::asked());
        CONTROL.lock().unwrap().read("strength=0");
        assert!(!frame(true) && nr::asked());
        nr::ask(Some(false));
        CONTROL.lock().unwrap().read("strength=1");
        assert!(frame(true) && !nr::asked());
        turn(false);
        assert!(!nr::asked());
    }

    #[test]
    fn profiles_differ_and_the_usual_one_is_how_it_starts() {
        assert_eq!(with(&Control::START, 1), Control::START);
        for i in 0..PROFILES.len() {
            let c = with(&Control::START, i);
            assert_eq!((0..PROFILES.len()).find(|&j| with(&c, j) == c), Some(i));
        }
    }

    #[test]
    fn a_profile_leaves_the_rest_of_the_file() {
        assert_eq!(merged("wet=1.1 samples=1\r\nreload=3", "samples=4 picks=2"), "wet=1.1 reload=3 samples=4 picks=2");
        assert_eq!(merged("", "samples=4"), "samples=4");
    }
}
