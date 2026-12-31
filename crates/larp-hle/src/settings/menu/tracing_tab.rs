//! The path tracing's own tab in F10: what the F1 menu offers, as rows like the
//! others, so a controller reaches it too. It is there only in a run that has
//! path tracing, and last, so no other tab moves.

use super::*;
use super::change::Steps;
pub(super) use super::catalog::Line;
use super::pathtracing::{DLAA_MOST, LOOKS, PICTURES, VERSION, large, launcher, line_of, look, picture, relaunch};
use larp_gpu::path_tracing::{self as tracing_, PROFILES, TAKEN};
use larp_overlay::settings::{Control, Info, Setting};

/// Where a profile that is none of the four stands: tuned by hand.
const USUAL: usize = 1;
const GOOD: usize = 2;

pub(super) fn words(line: Line) -> (&'static str, &'static str) {
    match line {
        Line::Power => ("Path tracing", "Sun, sky, lamps, bounces and mirrors are traced. Off is the game's own light. F3 does the same, and F1 opens a menu of its own."),
        Line::Split => ("Side by side", "The left half of the picture without path tracing, the right half with it. Both are worked out then, so do not judge FPS by it. F2 does the same."),
        Line::Profile => ("Profile", ""),
        Line::Picture => ("Picture after a restart", "How large the game is rendered before it is upscaled. It counts most for FPS. Choose, save your game, then restart it below."),
        Line::Look => ("Settings after a restart", "Optimised: the light settings path tracing replaces are on Low, for more FPS. Your own: yours as you had them, only to compare. Path tracing goes over them either way."),
        Line::Relaunch => ("Restart the game", "Closes the game and starts it again with what is chosen here. What you did not save is lost."),
        Line::Rendered => ("Rendered at", "The size of the picture that is traced, and the size it is shown at."),
        Line::Upscaling => ("Upscaled with", "What makes the traced picture as large as the screen."),
        Line::Denoiser => ("Denoiser", "What cleans the grain of the rays. Path tracing needs Ray Reconstruction."),
        Line::Paths => ("Paths a pixel", "How many paths of light start at each pixel, and how often each may bounce."),
        Line::Card => ("Graphics card", "How busy the card is. Below 90 %, something else holds the game back."),
        Line::Taken(i) => (catalog::words(TAKEN[i as usize].0).label, TAKEN[i as usize].2),
        Line::Once => ("Set once by the pack", "Motion blur, depth of field, heat haze and vignettes off. Sun shadows, local light shadows and reflections Low, global illumination Medium. Change them as you like."),
    }
}

/// A restart is offered only where the launcher that started the game is known.
pub(super) fn visible(s: &State, line: Line) -> bool {
    match line {
        Line::Relaunch => launcher().is_some(),
        Line::Look => look().is_some(),
        // Our launcher leaves these settings as they are.
        Line::Once => false,
        Line::Taken(i) => option(s, TAKEN[i as usize].0).is_some(),
        _ => true,
    }
}

/// The picture for the next start: the one picked, else the one that runs.
fn wanted(s: &State, status: &tracing_::Status) -> usize {
    s.menu.shown_index(Item::Tracing(Line::Picture)).or(s.menu.picture)
        .or_else(|| picture(status.sizes)).unwrap_or(GOOD)
}

fn steps(s: &State, line: Line, status: &tracing_::Status) -> Option<(Steps, bool)> {
    let shown = s.menu.shown_index(Item::Tracing(line));
    let all = |count: usize, at: Option<usize>| Steps { order: (0..count).collect(), at: shown.or(at) };
    Some(match line {
        Line::Power => (all(2, Some(status.on.into())), true),
        Line::Split => (all(2, Some(status.split.into())), true),
        Line::Profile => (all(PROFILES.len(), status.profile), false),
        Line::Picture if launcher().is_some() => (all(PICTURES.len(), Some(wanted(s, status))), false),
        Line::Look => (all(LOOKS.len(), s.menu.look.or_else(look)), false),
        _ => return None,
    })
}

pub(super) fn setting(s: &State, line: Line) -> Setting {
    let label = words(line).0.to_owned();
    let fixed = |text: String| Setting { label: label.clone(), control: Control::Fixed(text), tag: None, changed: false };
    let Some(status) = tracing_::status() else { return fixed("Not running".into()) };
    let (mut tag, mut changed) = (None, false);
    let control = match (line, steps(s, line, &status)) {
        (Line::Power | Line::Split, Some((steps, _))) => {
            if line == Line::Power && status.on && status.hindered.is_some() {
                tag = Some(larp_overlay::settings::Tag { text: "Paused".into(), warn: true });
            }
            Control::Switch(steps.at == Some(1))
        }
        (Line::Profile, Some((steps, _))) => {
            changed = steps.at != Some(USUAL);
            let value = steps.at.map_or("Custom", |i| PROFILES[i].0).to_owned();
            // Between two of them, so that both arrows lead somewhere.
            Control::Stepper { value, index: steps.at.unwrap_or(USUAL), count: PROFILES.len() }
        }
        (Line::Picture, Some((steps, _))) => {
            let index = steps.at.unwrap_or(GOOD);
            if picture(status.sizes).is_some_and(|now| now != index) {
                tag = Some("Needs a restart".into());
            }
            Control::Stepper { value: PICTURES[index].1.into(), index, count: PICTURES.len() }
        }
        (Line::Look, Some((steps, _))) => {
            let index = steps.at.unwrap_or(0);
            if look().is_some_and(|now| now != index) {
                tag = Some("Needs a restart".into());
            }
            Control::Stepper { value: LOOKS[index].1.into(), index, count: LOOKS.len() }
        }
        (Line::Relaunch, _) => Control::Button(if s.menu.armed { "Press again to restart" } else { "Restart" }.into()),
        _ => return fixed(figure(line, &status)),
    };
    Setting { label, control, tag, changed }
}

fn figure(line: Line, status: &tracing_::Status) -> String {
    let unknown = || "Not known yet".to_owned();
    match line {
        Line::Rendered => status.sizes.map_or_else(unknown, |[w, h, to_w, to_h]| format!("{w}×{h} to {to_w}×{to_h}")),
        Line::Upscaling | Line::Picture => picture(status.sizes).map_or_else(unknown, |i| match PICTURES[i].1 {
            "DLAA" => "DLAA".into(),
            name => format!("DLSS {name}"),
        }),
        Line::Denoiser => if status.denoised { "Ray Reconstruction" } else { "Not running" }.into(),
        Line::Paths if !status.on => "None".into(),
        Line::Paths => format!("{}, up to {} bounces", status.paths, status.bounces),
        Line::Taken(_) if !status.on => "As you set it".into(),
        Line::Taken(i) if TAKEN[i as usize].0 == "neural_rendering" =>
            tracing_::takes("neural_rendering").unwrap_or("As you set it").into(),
        Line::Taken(i) => TAKEN[i as usize].1.into(),
        Line::Once => "Yours to change".into(),
        Line::Card => status.busy.map_or_else(unknown, |busy| format!("{busy:.0} % busy")),
        _ => String::new(),
    }
}

pub(super) fn info(s: &State, line: Line) -> Info {
    let (title, about) = words(line);
    let mut info = Info { title: title.into(), about: about.into(), ..Info::default() };
    let Some(status) = tracing_::status() else { return info };
    let fact = |what: &str, how: &str| (what.to_owned(), how.to_owned());
    match line {
        Line::Power => {
            info.notice = status.hindered.map(str::to_owned);
            info.facts = vec![fact("Applies", "Now"), fact("Version", VERSION)];
        }
        Line::Split => info.facts = vec![fact("Applies", "Now")],
        Line::Profile => {
            info.about = PROFILES.iter().map(|p| format!("{}: {}.", p.0, p.1)).collect::<Vec<_>>().join(" ");
            info.facts = vec![fact("Applies", "Now"), fact("Default", PROFILES[USUAL].0)];
            info.reset = steps(s, line, &status).is_some_and(|(steps, _)| steps.at != Some(USUAL));
        }
        Line::Picture if launcher().is_none() => {
            info.notice = Some("Change it under Upscaling mode in the Graphics tab. Quality is recommended.".into());
        }
        Line::Picture => {
            let picked = wanted(s, &status);
            let name = PICTURES[picked].1;
            if large(picked, status.sizes) {
                info.notice = Some("High VRAM and RAM usage.".into());
            }
            info.facts = vec![fact("Applies", "After a restart"), fact(name, &line_of(picked, status.sizes))];
        }
        Line::Look => {
            let now = look().map_or("Not known", |i| LOOKS[i].1);
            info.facts = vec![fact("Applies", "After a restart"), fact("Now", now)];
        }
        Line::Taken(i) => {
            if let Some(opt) = option(s, TAKEN[i as usize].0) {
                let own = if opt.def.key == "neural_rendering" && opt.env.is_some() {
                    opt.wanted.map_or_else(|| change::default_text(opt), |i| catalog::capital(opt.def.choices[i].text))
                } else {
                    view::own_value(s, opt)
                };
                info.facts = vec![("Your setting".into(), own), fact("With path tracing off", "Yours counts")];
            }
        }
        _ => (),
    }
    info
}

pub(super) fn status(line: Line) -> Option<Status> {
    let why = tracing_::status().filter(|_| line == Line::Power)?.hindered?;
    Some(Status { text: format!("Paused: {why}"), problem: true })
}

pub(super) fn edit(s: &mut State, line: Line, action: Action, now: Instant) -> bool {
    let Some(status) = tracing_::status() else { return false };
    if line == Line::Relaunch {
        if action != Action::Press || launcher().is_none() {
            return false;
        }
        if std::mem::replace(&mut s.menu.armed, true) {
            s.menu.armed = false;
            let profile = status.profile.map_or("normal".into(), |i| PROFILES[i].0.to_lowercase());
            let done = relaunch(&profile, PICTURES[wanted(s, &status)].0, s.menu.look);
            s.menu.report(done.map_err(|why| format!("Not restarted: {why}")), "The game closes and starts again...");
        }
        return true;
    }
    if action == Action::Reset {
        if line == Line::Profile {
            s.menu.pending = None;
            commit(s, line, USUAL);
        }
        return line == Line::Profile;
    }
    let Some((mut steps, switch)) = steps(s, line, &status) else { return false };
    if line == Line::Profile {
        steps.at = steps.at.or(Some(USUAL));
    }
    let Some(index) = steps.next(action, switch) else { return false };
    s.menu.status = None;
    if switch {
        commit(s, line, index);
    } else {
        // Not each one on the way to the one that is meant.
        s.menu.pending = Some(Pending { item: Item::Tracing(line), index, due: Some(now + change::PAUSE) });
    }
    true
}

pub(super) fn commit(s: &mut State, line: Line, index: usize) {
    let done = match line {
        Line::Power => {
            tracing_::turn(index == 1);
            Ok(format!("Path tracing {}.", if index == 1 { "on" } else { "off" }))
        }
        Line::Split => {
            tracing_::side_by_side(index == 1);
            Ok(format!("Side by side {}.", if index == 1 { "on" } else { "off" }))
        }
        Line::Profile => {
            tracing_::take(index);
            Ok(format!("Profile: {}.", PROFILES[index].0))
        }
        Line::Picture => {
            let too_large = tracing_::status().and_then(|s| s.sizes).is_some_and(|[_, _, w, h]| w * h > DLAA_MOST);
            if PICTURES[index].0 == "dlaa" && too_large {
                Err("DLAA goes up to 2560 x 1440 (3440 x 1440 on wide screens).".into())
            } else {
                s.menu.picture = Some(index);
                Ok(format!("{} after a restart.", PICTURES[index].1))
            }
        }
        Line::Look => {
            s.menu.look = Some(index);
            Ok(format!("{} settings after a restart.", LOOKS[index].1))
        }
        _ => return,
    };
    let said = done.as_deref().unwrap_or_default().to_owned();
    s.menu.report(done.map(drop), &said);
}
