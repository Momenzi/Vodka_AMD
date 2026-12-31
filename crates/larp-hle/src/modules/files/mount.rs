// VODKA Continued, 2026-12-29. Share Normal's virtual drive handling with Native.
// Adapted from Selene0623, VODKA #4044 (GPL-3.0-or-later), ported in 272d26f9.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

pub(super) const SEPARATORS: [u16; 2] = [b'\\' as u16, b'/' as u16];
pub(super) const VERBATIM: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];

/// Host paths from this length on take the `\\?\` form, which lifts the
/// host's MAX_PATH limit (248 characters for a directory, 260 for a file).
pub(super) const LONG: usize = 248;

/// Maximum NUL scan, in code units for wide paths or bytes for ANSI.
pub(super) const PATH_CAP: usize = 32_768;

/// `root` as UTF-16, absolute, without trailing separators (a drive root
/// keeps its own).
pub(super) fn root_wide(root: &Path) -> Vec<u16> {
    let root = std::path::absolute(root).unwrap_or_else(|_| root.to_owned());
    let mut wide: Vec<u16> = root.as_os_str().encode_wide().collect();
    let minimum = if wide.starts_with(&VERBATIM) { VERBATIM.len() + 3 } else { 3 };
    while wide.len() > minimum && wide.last().is_some_and(|c| SEPARATORS.contains(c)) {
        wide.pop();
    }
    wide
}

/// Normalize only the virtual tail, never popping part of the mount root.
/// Use the output itself as the component stack, including for short paths.
/// Adapted from Selene0623, VODKA #4044 (GPL-3.0-or-later).
pub(super) fn push_tail(out: &mut Vec<u16>, tail: &[u16]) {
    let backslash = u16::from(b'\\');
    let dot = u16::from(b'.');
    let root = out.len();
    for part in tail.split(|c| SEPARATORS.contains(c)) {
        match part {
            [] => {}
            [d] if *d == dot => {}
            [d, e] if [*d, *e] == [dot; 2] => {
                let keep = out[root..].iter().rposition(|&c| c == backslash).unwrap_or(0);
                out.truncate(root + keep);
            }
            _ => {
                if out.last() != Some(&backslash) {
                    out.push(backslash);
                }
                out.extend_from_slice(part);
            }
        }
    }
    // Preserve directory syntax, including the existing bare drive mapping.
    if (tail.is_empty() || tail.last().is_some_and(|c| SEPARATORS.contains(c)))
        && out.last() != Some(&backslash)
    {
        out.push(backslash);
    }
}

pub(super) fn mounted_path(prefix: &[u16], root: &[u16], tail: &[u16]) -> Vec<u16> {
    let join = !root.last().is_some_and(|c| SEPARATORS.contains(c))
        && !tail.first().is_some_and(|c| SEPARATORS.contains(c));
    let verbatim = !prefix.is_empty() || root.len() + usize::from(join) + tail.len() >= LONG;
    let mut out = Vec::with_capacity(root.len() + tail.len() + 10);
    if !verbatim || root.starts_with(&VERBATIM) {
        out.extend_from_slice(root);
    } else {
        out.extend_from_slice(&VERBATIM);
        if let Some(unc) = root.strip_prefix(&[u16::from(b'\\'); 2][..]) {
            out.extend("UNC\\".encode_utf16());
            out.extend_from_slice(unc);
        } else {
            out.extend_from_slice(root);
        }
    }
    push_tail(&mut out, tail);
    out.push(0);
    out
}
