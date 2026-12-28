// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit opt-in for both VODKA entry points. Never forward arbitrary
//! launch flags or infer a native launch from an installed component.
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::Command;

fn command(exe: &Path, args: &[OsString]) -> io::Result<Command> {
    let root = exe.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut cmd = Command::new(root.join("native").join("vodka-native.exe"));
    cmd.args(args);
    Ok(cmd)
}

/// Only the graphical launcher supplies a dialog. The command line must
/// also work with redirected output and without an interactive desktop.
pub(crate) fn dispatch(dialog: Option<fn(&str)>) {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some("--native".as_ref()) {
        return;
    }
    let result =
        std::env::current_exe().and_then(|exe| command(&exe, &args.collect::<Vec<_>>())?.status());
    match result {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => {
            report(error, dialog, io::stderr());
            std::process::exit(1);
        }
    }
}

fn report(error: io::Error, dialog: Option<fn(&str)>, mut stderr: impl io::Write) {
    let message = format!(
        "Cannot start native\\vodka-native.exe ({error}). Install the optional native package or launch normally to use the default renderer."
    );
    let _ = writeln!(stderr, "{message}");
    if let Some(show) = dialog {
        show(&message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_launcher_reports_to_stderr_and_only_the_gui_shows_a_dialog() {
        let mut output = Vec::new();
        report(io::ErrorKind::NotFound.into(), None, &mut output);
        let message = String::from_utf8(output).unwrap();
        assert!(message.contains(r"native\vodka-native.exe"));
        assert!(message.contains("default renderer"));

        static SHOWN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let show = |text: &str| SHOWN.set(text.to_owned()).unwrap();
        report(io::ErrorKind::NotFound.into(), Some(show), io::sink());
        assert_eq!(SHOWN.get().unwrap(), message.trim_end());
    }

    #[test]
    fn native_launch_is_relative_to_installation_and_preserves_arguments() {
        let args = [
            "play",
            r"C:\Games & saves\Current",
            "--resolution",
            "1920x1080",
        ]
        .map(OsString::from);
        let cmd = command(Path::new("install/launcher.exe"), &args).unwrap();
        assert_eq!(
            Path::new(cmd.get_program()),
            Path::new("install/native/vodka-native.exe")
        );
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), args);
    }
}
