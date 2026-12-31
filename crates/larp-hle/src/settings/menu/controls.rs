// VODKA Continued, 2026-12-27. Share Normal's F10 catalog, controls and layout with Native.
//! Mouse, keyboard and key binding rows stored in bindings.ini.

use std::path::PathBuf;

use larp_overlay::settings::Control;

use crate::modules::gameinput::mnk;
use crate::vehicle::AutoCenterMode;

pub(super) use super::catalog::Id;

include!("fields.rs");

pub(super) fn fixed(id: Id) -> Option<(&'static str, &'static str)> {
    if id != Id::PromptStyle {
        return None;
    }
    let mode = mnk::PromptMode::from_env()?;
    let Field::Stepper { names, .. } = entry(id).2 else { return None };
    Some(("LARP_PROMPTS", names[mode as usize]))
}

pub(super) fn next_start(id: Id) -> bool {
    id == Id::PromptStyle || (id == Id::VehicleAutoCenter && !crate::vehicle::auto_center_hook_active())
}

/// The step shown differs from the one this run started with.
pub(super) fn waits_for_start(id: Id, shown: Option<usize>) -> bool {
    let Some((prompts, auto_center)) = mnk::started_with() else { return false };
    let started = if id == Id::PromptStyle { prompts as usize } else { auto_center as usize };
    next_start(id) && shown.unwrap_or_else(|| index(id)) != started
}

pub(super) fn active() -> Result<(), &'static str> {
    mnk::enabled().then_some(()).ok_or("Keyboard and mouse controls are off.")
}

fn save(id: Id, edit: impl FnOnce() -> Save) -> Result<(), String> {
    if fixed(id).is_some() {
        return Err("The environment fixes this value.".into());
    }
    if let Err(reason) = active() {
        tracing::warn!(?id, reason, "mouse and keyboard controls unavailable");
        return Err(reason.to_owned());
    }
    edit().map(|_| ()).map_err(|error| {
        tracing::warn!(?id, %error, file = ?mnk::bindings_path(), "could not save mouse and keyboard controls");
        "Could not save the change to bindings.ini.".to_owned()
    })
}

pub(super) fn bind(id: usize, vk: Option<u8>) -> Result<(), String> {
    if vk.is_some_and(crate::modules::gameinput::shortcut) {
        return Err("That key is used by a shortcut.".into());
    }
    save(Id::Bind(id), || {
        let meta = mnk::CONTROLS.get(id).ok_or("unknown key binding")?;
        mnk::set_binding(meta.key, vk)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs, path::Path, process, thread};

    // The live store is initialized once per process. Give each test a fresh one and a private file.
    fn isolated(initial: Option<&str>, check: impl FnOnce(&Path)) {
        const CHILD: &str = "LARP_TEST_MENU_CONTROLS";
        if let Some(root) = env::var_os(CHILD) {
            let root = PathBuf::from(root);
            let path = root.join("bindings.ini");
            assert_eq!(root.parent(), Some(env::temp_dir().as_path()));
            assert_eq!(env::var_os("LARP_MNK_BINDINGS").as_deref(), Some(path.as_os_str()));
            check(&path);
            return;
        }
        let current = thread::current();
        let test = current.name().unwrap();
        let name = test.rsplit("::").next().unwrap();
        let root = env::temp_dir().join(format!("larp-controls-{}-{name}", process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("bindings.ini");
        if let Some(text) = initial {
            fs::write(&path, text).unwrap();
        }
        let output = process::Command::new(env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, &root)
            .env_remove("LARP_PROMPTS")
            .env("LARP_MNK", "1")
            .env("LARP_MNK_BINDINGS", &path)
            .env("LARP_DATA_DIR", &root)
            .output();
        fs::remove_dir_all(root).unwrap();
        let output = output.unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn edits_and_resets_use_the_live_defaults() {
        isolated(None, |path| {
            active().unwrap();
            assert_eq!(mnk::bindings_path().as_deref(), Some(path));
            for id in [
                Id::AimSensitivity, Id::StickSensitivity, Id::InvertY, Id::SprintMode, Id::KeyboardDriving,
                Id::VehicleAutoCenter, Id::GasRamp, Id::NativeActions, Id::AircraftBumperYaw, Id::AircraftTenkeyless,
                Id::WheelWeaponSwitch, Id::AutoPadLayout, Id::PromptStyle,
            ] {
                let original = control(id, None, false);
                assert!(is_default(id), "{id:?}");
                assert!(!waits_for_start(id, None), "{id:?}");
                let next = (index(id) + 1) % count(id);
                assert_eq!(waits_for_start(id, Some(next)), next_start(id));
                let preview = control(id, Some(next), false);
                assert_ne!(preview, original);
                assert!(is_default(id));
                apply(id, next).unwrap();
                assert!(!is_default(id));
                assert_eq!(index(id), next);
                assert_eq!(control(id, None, false), preview);
                reset(id).unwrap();
                assert_eq!(control(id, None, false), original);
            }
            for (i, meta) in mnk::CONTROLS.iter().enumerate() {
                assert!(is_default(Id::Bind(i)), "{}", meta.key);
                assert_eq!(default_text(Id::Bind(i)), mnk::format_binding(meta.key));
            }
            let i = mnk::CONTROLS.iter().position(|m| m.key == "A").unwrap();
            bind(i, Some(6)).unwrap();
            assert_eq!(control(Id::Bind(i), None, false), Control::Key { text: "Mouse5".into(), listening: false });
            assert_eq!(control(Id::Bind(i), None, true), Control::Key { text: "Press a key".into(), listening: true });
            assert!(!is_default(Id::Bind(i)));
            let confirm = || mnk::bound_keys().into_iter()
                .find(|(button, _)| *button == larp_core::pad::PadControl::A)
                .map(|(_, keys)| keys).unwrap_or_default();
            assert_eq!(confirm(), [6]);
            bind(i, None).unwrap();
            assert_eq!(mnk::format_binding("A"), "(unbound)");
            assert!(confirm().is_empty());
            apply(Id::InvertY, 1).unwrap();
            reset(Id::Bind(i)).unwrap();
            assert_eq!(mnk::format_binding("A"), "Shift, Enter");
            assert_eq!(confirm(), [16, 13]);
            assert!(mnk::invert_y());
            reset(Id::ResetDefaults).unwrap();
            assert!(!mnk::invert_y());
        });
    }

    #[test]
    fn a_style_loaded_at_startup_is_not_waiting_for_the_next_start() {
        isolated(Some("MoveUp = W\nPrompts = keys\n"), |_| {
            assert!(!is_default(Id::PromptStyle));
            assert!(!waits_for_start(Id::PromptStyle, None));
            reset(Id::PromptStyle).unwrap();
            assert!(is_default(Id::PromptStyle) && waits_for_start(Id::PromptStyle, None));
        });
    }

    #[test]
    fn resetting_everything_keeps_the_icon_style_the_environment_covers() {
        isolated(Some("MoveUp = W\nPrompts = keys\nInvertY = 1\n"), |path| {
            // SAFETY: this child process runs just this test.
            unsafe { env::set_var("LARP_PROMPTS", "playstation") };
            reset(Id::ResetDefaults).unwrap();
            assert!(!mnk::invert_y());
            assert_eq!(mnk::prompt_mode(), mnk::PromptMode::Keys);
            assert!(fs::read_to_string(path).unwrap().contains("Prompts = keys"));
        });
    }

    #[test]
    fn short_gas_ramps_are_enabled_and_survive_unrelated_edits() {
        isolated(Some("MoveUp = W\nGasRiseMs = 100\nGasFallMs = 123\n"), |path| {
            assert_eq!(index(Id::GasRamp), 1);
            assert!(!is_default(Id::GasRamp));
            apply(Id::InvertY, 1).unwrap();
            assert_eq!(mnk::gas_rise_ms(), 100);
            assert!(fs::read_to_string(path).unwrap().contains("GasFallMs = 123"));
            reset(Id::GasRamp).unwrap();
            assert_eq!(mnk::gas_rise_ms(), 0);
        });
    }

    #[test]
    fn off_step_sensitivity_survives_previews_and_failed_saves() {
        let ini = "MoveUp = W\nAimSensitivity = 0.00153\nSensitivity = 0.211\n";
        isolated(Some(ini), |path| {
            assert_eq!(AIM_SENS_STEPS[index(Id::AimSensitivity)], 0.0015);
            assert_eq!(STICK_SENS_STEPS[index(Id::StickSensitivity)], 0.220);
            assert!(!is_default(Id::AimSensitivity));
            let Control::Slider { value, .. } = control(Id::AimSensitivity, None, false) else { panic!() };
            assert_eq!(value, "0.00153");
            assert_eq!(fs::read_to_string(path).unwrap(), ini);

            let blocker = mnk::block_binding_save(path);
            assert!(reset(Id::AimSensitivity).is_err());
            drop(blocker);
            assert_eq!(mnk::aim_sensitivity(), 0.00153);
            fs::write(path, "MoveUp = bad key").unwrap();
            assert!(apply(Id::InvertY, 1).is_err());
            assert_eq!(fs::read_to_string(path).unwrap(), "MoveUp = bad key");
            assert!(!mnk::invert_y());
        });
    }

    #[test]
    fn inactive_store_refuses_edits() {
        isolated(Some("Enabled = 0\n"), |path| {
            let reason = active().unwrap_err();
            assert!(is_default(Id::Bind(0)));
            assert_eq!(apply(Id::InvertY, 1).unwrap_err(), reason);
            assert_eq!(bind(0, None).unwrap_err(), reason);
            assert_eq!(reset(Id::ResetDefaults).unwrap_err(), reason);
            assert_eq!(fs::read_to_string(path).unwrap(), "Enabled = 0\n");
        });
    }
}
