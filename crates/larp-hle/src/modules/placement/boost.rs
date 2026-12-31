// VODKA Continued, 2026-12-29. Shared from placement.rs (skuzadev, 3ae46882 and 243ce9b5).
//! Keep host wake boosts, let the game control the process, or apply its requests to game threads alone.
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, OwnedHandle};
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PriorityBoost {
    Keep,
    Allow,
    Title,
}

fn parse_priority_boost(value: Option<&str>) -> PriorityBoost {
    let value = value.unwrap_or_default().trim();
    if value.eq_ignore_ascii_case("title") {
        PriorityBoost::Title
    } else if value == "0" || value.eq_ignore_ascii_case("allow") {
        PriorityBoost::Allow
    } else {
        PriorityBoost::Keep
    }
}

fn priority_boost() -> PriorityBoost {
    static MODE: OnceLock<PriorityBoost> = OnceLock::new();
    *MODE.get_or_init(|| parse_priority_boost(std::env::var("LARP_PRIORITY_BOOST").ok().as_deref()))
}

pub(super) fn title_only() -> bool {
    priority_boost() == PriorityBoost::Title
}

pub(super) fn finished() {
    if title_only() {
        // SAFETY: this ID cannot be reused while this thread is running.
        let id = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        TITLE_BOOST.lock().unwrap_or_else(|e| e.into_inner()).threads.remove(&id);
    }
}

// Serialize registration and Windows writes so a racing creation cannot
// miss a change or overwrite a newer request. None leaves initial boosts alone.
struct TitleBoost {
    disable: Option<bool>,
    threads: BTreeMap<u32, OwnedHandle>,
}

static TITLE_BOOST: Mutex<TitleBoost> = Mutex::new(TitleBoost { disable: None, threads: BTreeMap::new() });

impl TitleBoost {
    fn prune(&mut self) {
        use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;

        // ExitThread and termination can bypass title_start's normal return.
        // SAFETY: the registry owns each handle throughout the zero-time wait.
        self.threads.retain(|_, thread| unsafe { WaitForSingleObject(thread.as_raw_handle(), 0) == WAIT_TIMEOUT });
    }
}

fn apply_title_boost(thread: *mut c_void, disable: bool) -> std::io::Result<()> {
    use windows_sys::Win32::System::Threading::SetThreadPriorityBoost;
    // SAFETY: a live borrowed handle during registration or an owned duplicate
    // protected by TITLE_BOOST. Windows never takes ownership.
    if unsafe { SetThreadPriorityBoost(thread, i32::from(disable)) } == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(super) fn track_title_thread(thread: *mut c_void) {
    use windows_sys::Win32::System::Threading::GetThreadId;
    // SAFETY: either our own pseudo-handle or a newly created suspended
    // thread, before the caller can close its handle. Only keep a duplicate.
    let borrowed = unsafe { BorrowedHandle::borrow_raw(thread) };
    let owned = borrowed.try_clone_to_owned();
    let mut state = TITLE_BOOST.lock().unwrap_or_else(|e| e.into_inner());
    state.prune();
    let update = state.disable.map(|disable| apply_title_boost(thread, disable));
    let tracked = owned.map(|owned| {
        // SAFETY: the duplicate is valid and refers to this same thread.
        let id = unsafe { GetThreadId(owned.as_raw_handle()) };
        state.threads.insert(id, owned);
    });
    drop(state);
    if let Some(Err(error)) = update {
        tracing::warn!(%error, "priority boost: title thread update failed");
    }
    if let Err(error) = tracked {
        tracing::warn!(%error, "priority boost: could not track title thread");
    }
}

pub(super) fn request(disable: i32, forward: impl FnOnce() -> i32) -> i32 {
    route(priority_boost(), disable, forward, update_title)
}

fn route(mode: PriorityBoost, disable: i32, forward: impl FnOnce() -> i32, title: impl FnOnce(bool)) -> i32 {
    match mode {
        PriorityBoost::Title => {
            title(disable != 0);
            1
        }
        PriorityBoost::Keep if disable != 0 => {
            tracing::debug!("priority boost: kept Windows wake boosts enabled");
            1
        }
        _ => forward(),
    }
}

fn update_title(disable: bool) {
    let mut state = TITLE_BOOST.lock().unwrap_or_else(|e| e.into_inner());
    state.disable = Some(disable);
    state.prune();
    let count = state.threads.len();
    let mut errors = Vec::new();
    for thread in state.threads.values() {
        if let Err(error) = apply_title_boost(thread.as_raw_handle(), disable) {
            errors.push(error);
        }
    }
    drop(state);
    if disable && count > errors.len() {
        static LOGGED: OnceLock<()> = OnceLock::new();
        LOGGED.get_or_init(|| {
            tracing::info!(
                threads = count,
                failed = errors.len(),
                "priority boost: disabled wake boosts on title threads only (LARP_PRIORITY_BOOST=title)"
            )
        });
    }
    for error in errors {
        tracing::warn!(%error, "priority boost: title thread update failed");
    }
}

#[cfg(test)]
pub(super) fn snapshot() -> (Option<bool>, usize) {
    let state = TITLE_BOOST.lock().unwrap();
    (state.disable, state.threads.len())
}

#[cfg(test)]
mod tests {
    #[test]
    fn priority_boost_modes_preserve_keep_and_allow() {
        use super::{PriorityBoost, parse_priority_boost};
        for value in [None, Some("1"), Some(" keep "), Some(" OFF "), Some(""), Some("unknown")] {
            assert_eq!(parse_priority_boost(value), PriorityBoost::Keep);
        }
        for value in ["0", "allow"] {
            assert_eq!(parse_priority_boost(Some(value)), PriorityBoost::Allow);
        }
        assert_eq!(parse_priority_boost(Some(" Title ")), PriorityBoost::Title);
    }

    #[test]
    fn title_requests_never_change_process_policy() {
        use super::{PriorityBoost::*, route};
        for off in [0, 1, -1] {
            let mut applied = None;
            assert_eq!(route(Title, off, || panic!(), |value| applied = Some(value)), 1);
            assert_eq!(applied, Some(off != 0));
            assert_eq!(route(Allow, off, || 0, |_| panic!()), 0);
        }
        assert_eq!(route(Keep, 1, || panic!(), |_| panic!()), 1);
        assert_eq!(route(Keep, 0, || 0, |_| panic!()), 0);
    }
}
