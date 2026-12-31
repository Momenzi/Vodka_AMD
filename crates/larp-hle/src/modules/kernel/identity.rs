// VODKA Continued, 2026-12-29. Shared from Normal's kernel.rs by skuzadev and contributors.
// GPL-3.0-or-later. See ce75e9b6 and 0585b408.
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, SetLastError};

/// `GetModuleFileName`'s contract: copy with a NUL; if it does not fit,
/// truncate to the buffer, report `ERROR_INSUFFICIENT_BUFFER` and return
/// the buffer size.
///
/// # Safety
/// A non-null `out` points to space for `size` units, separate from `text`.
pub(super) unsafe fn copy_truncated<T: Copy + Default>(text: &[T], out: *mut T, size: u32) -> u32 {
    if out.is_null() || size == 0 {
        // SAFETY: this thread's last error.
        unsafe { SetLastError(ERROR_INSUFFICIENT_BUFFER) };
        return 0;
    }
    let n = text.len().min(size as usize - 1);
    // SAFETY: the caller supplies room for n units and the terminator.
    unsafe {
        out.copy_from_nonoverlapping(text.as_ptr(), n);
        out.add(n).write(T::default());
    }
    if n < text.len() {
        // SAFETY: this thread's last error.
        unsafe { SetLastError(ERROR_INSUFFICIENT_BUFFER) };
        return size;
    }
    n as u32
}

pub(super) fn title_log_lines(text: &str) -> impl Iterator<Item = &str> {
    text.trim_end().lines().flat_map(|line| line.split('\r'))
}

pub(super) fn log_title_output(text: &str) {
    // Keep one crash record, but give each line its own title prefix in the log.
    larp_loader::note_title_output(text.trim());
    for line in title_log_lines(text) {
        tracing::info!(target: "title", "{line}");
    }
}

/// The title's `main` arguments: the count and the vector the C runtime's
/// `__argc` and `__argv` would hold in a process of the title's own.
pub(super) struct TitleArgs {
    pub(super) argc: usize,
    pub(super) argv: usize,
}

impl TitleArgs {
    /// Each title gets one writable C argument vector for the lifetime of its process.
    pub(super) fn new(exe: &std::path::Path, args: &[String]) -> Self {
        let strings: Vec<*mut std::ffi::c_char> = std::iter::once(exe.to_string_lossy().into_owned())
            .chain(args.iter().cloned())
            .filter_map(|arg| std::ffi::CString::new(arg).ok())
            .map(std::ffi::CString::into_raw)
            .collect();
        let argc = Box::leak(Box::new(strings.len() as i32));
        // The vector ends with a null pointer, as the C runtime's does.
        let vector: &'static mut [*mut std::ffi::c_char] = Box::leak(
            strings
                .into_iter()
                .chain(std::iter::once(std::ptr::null_mut()))
                .collect(),
        );
        let argv = Box::leak(Box::new(vector.as_mut_ptr()));
        Self {
            argc: std::ptr::from_mut(argc) as usize,
            argv: std::ptr::from_mut(argv) as usize,
        }
    }
}

/// Validates a BCP-47 locale override from `LARP_GAME_LANGUAGE` (e.g. `"es-MX"`,
/// `"zh-CN"`, `"fr-FR"`). Returns `None` for empty / `"auto"` / `"default"` / `"system"`.
pub(super) fn parse_game_language(raw: Option<&str>) -> Option<String> {
    let tag = raw?.trim();
    if tag.is_empty()
        || tag.eq_ignore_ascii_case("auto")
        || tag.eq_ignore_ascii_case("default")
        || tag.eq_ignore_ascii_case("system")
    {
        return None;
    }
    if tag.len() <= 32
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        Some(tag.replace('_', "-"))
    } else {
        tracing::warn!(value = tag, "LARP_GAME_LANGUAGE: invalid locale tag, ignoring");
        None
    }
}

/// Writes `locale` as NUL-terminated UTF-16 into `out[..cap]`, returning the
/// number of UTF-16 code units written (including NUL) or `0` on insufficient buffer.
pub(super) fn write_locale_wide(locale: &str, out: *mut u16, cap: i32) -> i32 {
    let wide: Vec<u16> = locale.encode_utf16().chain(Some(0)).collect();
    if out.is_null() || cap <= 0 || (cap as usize) < wide.len() {
        return 0;
    }
    // SAFETY: caller supplied `out` writable for `cap` UTF-16 code units.
    unsafe {
        std::ptr::copy_nonoverlapping(wide.as_ptr(), out, wide.len());
    }
    wide.len() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::{CStr, c_char};
    use std::path::Path;
    use windows_sys::Win32::Foundation::GetLastError;

    #[test]
    fn original_name_keeps_the_game_switch_first_and_restart_arguments_intact() {
        let exe = Path::new(r"G:\original game\é\title.exe");
        for args in [vec![], vec!["-skipToIIS".to_owned()], vec!["restart".to_owned(), "two words".to_owned(), "日本".to_owned()]] {
            let title = TitleArgs::new(exe, &args);
            let expected = std::iter::once(exe.to_str().unwrap()).chain(args.iter().map(String::as_str));
            // SAFETY: the argument block stays alive, with a null pointer after the last argument.
            unsafe {
                let argc = *(title.argc as *mut i32);
                assert_eq!(argc as usize, args.len() + 1);
                let argv = *(title.argv as *mut *mut *mut c_char);
                for (i, arg) in expected.enumerate() {
                    assert_eq!(CStr::from_ptr(*argv.add(i)).to_bytes(), arg.as_bytes());
                }
                assert!((*argv.add(argc as usize)).is_null());
            }
        }
    }

    #[test]
    fn title_path_terminates_even_a_single_unit_buffer() {
        let mut name = [0xCCu8; 5];
        // SAFETY: each non-null output holds its stated capacity.
        unsafe {
            assert_eq!(copy_truncated(b"abc", std::ptr::null_mut(), 0), 0);
            assert_eq!(GetLastError(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(copy_truncated(b"abc", name.as_mut_ptr(), 1), 1);
            assert_eq!(GetLastError(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(name, [0, 0xCC, 0xCC, 0xCC, 0xCC]);
            assert_eq!(copy_truncated(b"abc", name.as_mut_ptr(), 3), 3);
            assert_eq!(GetLastError(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(&name, b"ab\0\xcc\xcc");
            assert_eq!(copy_truncated(b"abc", name.as_mut_ptr(), 4), 3);
            assert_eq!(&name, b"abc\0\xcc");
        }
    }
}
