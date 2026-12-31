// VODKA Continued, 2026-12-29. Shared from skuzadev's 479e0dbf and 54f97e26. Preserve the launcher's restart code.
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

/// Only for an orderly close or restart, after draining saves. The caller
/// still needs to finish its logging before it ends the process.
pub(super) fn prepare(code: u32, wine: bool, streamline: bool, frame_generation: bool) -> bool {
    let switch = std::env::var_os("LARP_CLEAN_EXIT");
    let clean = clean_exit(switch.as_deref(), wine, streamline || frame_generation)
        && prepare_clean_exit(
            code,
            clean_exit_timeout(std::env::var_os("LARP_CLEAN_EXIT_TIMEOUT_MS").as_deref()),
            hide_windows,
            arm_exit_watchdog,
        );
    tracing::info!(
        wine, streamline, frame_generation, switch = ?switch,
        "title: calling {}",
        if clean { "ExitProcess" } else { "TerminateProcess" }
    );
    clean
}

/// Whether to end the process with `ExitProcess` (DLL teardown and,
/// under Wine, the host's exit handlers) instead of `TerminateProcess`.
/// `LARP_CLEAN_EXIT=1`/`0` decides; otherwise only under Wine, and not
/// with Streamline or frame generation (avoid DLL teardown under their threads).
fn clean_exit(env: Option<&std::ffi::OsStr>, wine: bool, teardown_risk: bool) -> bool {
    match env.and_then(|v| v.to_str()).map(str::trim) {
        Some("1") => true,
        Some("0") => false,
        _ => wine && !teardown_risk,
    }
}

/// How long `ExitProcess` may take before the watchdog ends the process
/// with `TerminateProcess`.
const CLEAN_EXIT_TIMEOUT: Duration = Duration::from_secs(20);

/// The watchdog delay: `LARP_CLEAN_EXIT_TIMEOUT_MS` in milliseconds, `0`
/// turns the watchdog off (`None`); unset or unparsable means the default.
fn clean_exit_timeout(env: Option<&std::ffi::OsStr>) -> Option<Duration> {
    match env.and_then(|v| v.to_str()).map(|v| v.trim().parse::<u64>()) {
        Some(Ok(0)) => None,
        Some(Ok(ms)) => Some(Duration::from_millis(ms)),
        _ => Some(CLEAN_EXIT_TIMEOUT),
    }
}

/// Hide the windows first because Wine can take a minute to exit. Count
/// visible windows, since an asynchronous hide request may still be pending.
fn prepare_clean_exit(
    code: u32,
    timeout: Option<Duration>,
    hide: impl FnOnce() -> usize,
    arm: impl FnOnce(Duration, u32) -> std::io::Result<()>,
) -> bool {
    let visible_windows = hide();
    let Some(timeout) = timeout else {
        tracing::info!(visible_windows, "title: ExitProcess watchdog disabled");
        return true;
    };
    let timeout_ms = timeout.as_millis() as u64;
    match arm(timeout, code) {
        Ok(()) => {
            tracing::info!(visible_windows, timeout_ms, "title: ExitProcess watchdog started");
            true
        }
        Err(error) => {
            tracing::warn!(
                visible_windows, timeout_ms, %error,
                "title: ExitProcess watchdog failed to start, falling back to TerminateProcess"
            );
            false
        }
    }
}

/// Ends the process with `TerminateProcess` if `ExitProcess` has not
/// finished after `timeout`. This covers a stall before `ExitProcess` ends
/// the other threads (e.g. waiting for the loader lock); a stall after that
/// point also ends this thread, and only the hidden windows remain.
fn arm_exit_watchdog(timeout: Duration, code: u32) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("larp: exit watchdog".into())
        .spawn(move || {
            std::thread::sleep(timeout);
            // A stalled thread may own stderr. Do not wait for it or for the log queue.
            // SAFETY: end our own process with the original exit status.
            unsafe { TerminateProcess(GetCurrentProcess(), code) };
        })
        .map(drop)
}

/// Hides this process's visible top-level windows. Windows of other threads
/// are hidden asynchronously (their thread may be busy or blocked), so wait
/// a moment, bounded, for them to go. Returns how many were visible.
fn hide_windows() -> usize {
    use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    unsafe extern "system" fn collect(hwnd: HWND, windows: LPARAM) -> i32 {
        let mut pid = 0u32;
        // SAFETY: `hwnd` comes from `EnumWindows`; `pid` is a local.
        unsafe { wm::GetWindowThreadProcessId(hwnd, &mut pid) };
        // SAFETY: as above.
        if pid == unsafe { GetCurrentProcessId() } && unsafe { wm::IsWindowVisible(hwnd) } != 0 {
            // SAFETY: `windows` is the `Vec` `hide_windows` passes below.
            unsafe { (*(windows as *mut Vec<HWND>)).push(hwnd) };
        }
        1
    }
    let mut windows: Vec<HWND> = Vec::new();
    // SAFETY: `collect` only pushes into `windows`, which outlives the call.
    unsafe { wm::EnumWindows(Some(collect), &mut windows as *mut Vec<HWND> as LPARAM) };
    // SAFETY: plain calls on window handles of this process.
    unsafe {
        let me = GetCurrentThreadId();
        for &hwnd in &windows {
            // The original window may have gone away since enumeration.
            let mut pid = 0;
            let thread = wm::GetWindowThreadProcessId(hwnd, &mut pid);
            if thread == 0 || pid != GetCurrentProcessId() {
                continue;
            }
            if thread == me {
                wm::ShowWindow(hwnd, wm::SW_HIDE);
            } else {
                wm::ShowWindowAsync(hwnd, wm::SW_HIDE);
            }
        }
        let deadline = std::time::Instant::now() + Duration::from_millis(250);
        while windows.iter().any(|&hwnd| wm::IsWindowVisible(hwnd) != 0)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    windows.len()
}

#[cfg(test)]
mod exit_tests {
    use super::{CLEAN_EXIT_TIMEOUT, clean_exit, clean_exit_timeout};
    use std::ffi::OsStr;
    use std::time::Duration;

    #[test]
    fn clean_exit_only_under_wine_without_frame_generation() {
        assert!(clean_exit(None, true, false));
        assert!(!clean_exit(None, true, true));
        assert!(!clean_exit(None, false, false));
        assert!(!clean_exit(Some(OsStr::new("")), false, false));
    }

    #[test]
    fn clean_exit_switch_overrides_the_default() {
        assert!(clean_exit(Some(OsStr::new("1")), false, true));
        assert!(!clean_exit(Some(OsStr::new("0")), true, false));
        assert!(clean_exit(Some(OsStr::new("junk")), true, false));
    }

    #[test]
    fn clean_exit_timeout_parses_the_switch() {
        assert_eq!(clean_exit_timeout(None), Some(CLEAN_EXIT_TIMEOUT));
        assert_eq!(clean_exit_timeout(Some(OsStr::new("5000"))), Some(Duration::from_millis(5000)));
        assert_eq!(clean_exit_timeout(Some(OsStr::new(" 1500 "))), Some(Duration::from_millis(1500)));
        assert_eq!(clean_exit_timeout(Some(OsStr::new("0"))), None);
        assert_eq!(clean_exit_timeout(Some(OsStr::new(""))), Some(CLEAN_EXIT_TIMEOUT));
        assert_eq!(clean_exit_timeout(Some(OsStr::new("-1"))), Some(CLEAN_EXIT_TIMEOUT));
        assert_eq!(clean_exit_timeout(Some(OsStr::new("20s"))), Some(CLEAN_EXIT_TIMEOUT));
    }

    #[test]
    fn a_disabled_watchdog_still_hides_the_windows() {
        let mut hidden = false;
        let clean = super::prepare_clean_exit(0, None, || {
            hidden = true;
            1
        }, |_, _| panic!("disabled watchdog"));
        assert!(hidden && clean);
    }

    #[test]
    fn watchdog_keeps_the_exit_code_and_refusal_forces_immediate_exit() {
        for code in [0, 0x564f_4401] {
            for refused in [false, true] {
                let mut armed = None;
                let clean = super::prepare_clean_exit(code, Some(CLEAN_EXIT_TIMEOUT), || 0, |time, status| {
                    armed = Some((time, status));
                    if refused { Err(std::io::Error::other("no worker")) } else { Ok(()) }
                });
                assert_eq!(armed, Some((Duration::from_secs(20), code)));
                assert_ne!(clean, refused);
            }
        }
    }
}
