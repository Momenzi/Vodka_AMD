// VODKA Continued, 2026-12-28. Share skuzadev's frame generation reports (06767b18, e64bf0c1).
// SPDX-License-Identifier: GPL-3.0-or-later
//! What F10 says about frame generation: whether the saved choice can run in
//! this session, the rate it is held to, and what the player can do instead.

use super::*;
use larp_overlay::generation::{self, Backend, Choice, MULTIPLIER, Report};
pub(super) use larp_overlay::generation::{GENERATOR, auto_label};

pub(super) fn report(s: &State, key: &str) -> Report {
    choice(s).map(|choice| generation::report(&s.menu.frame_gen, choice, key)).unwrap_or_default()
}

pub(super) fn facts(s: &State, key: &str) -> Vec<(String, String)> {
    generation::facts(&s.menu.frame_gen, key)
}

/// The generator's row stands on Auto.
pub(super) fn is_auto(s: &State, opt: &Opt) -> bool {
    opt.def.key == GENERATOR && saved(s, opt).is_none()
}

fn saved(s: &State, opt: &Opt) -> Option<f64> {
    let pick = s.menu.shown_index(Item::Option(opt.def.key)).or(opt.wanted);
    opt.env.as_ref().map(|e| e.1).or_else(|| pick.map(|i| opt.def.choices[i].value))
}

fn choice(s: &State) -> Option<Choice> {
    let generator = option(s, GENERATOR)?;
    let generated = saved(s, option(s, MULTIPLIER)?).unwrap_or(0.0);
    Some(Choice {
        rate: generated as u32 + 1,
        saved: saved(s, generator).and_then(Backend::from_setting),
        run: generator.written().and_then(Backend::from_setting),
    })
}
