//! More than one generated frame from Intel's XeSS frame generation on a card that is not Intel's
//! (`LARP_XESS_FG_UNLOCK=1` with `LARP_XESS_FG=3` or `4`). Off unless asked for.
//!
//! Intel's library answers one generated frame (2x) on AMD and NVIDIA cards. The limit is a handful of constants
//! in `libxess_fg.dll` and `libxell.dll`; with them raised, the 2x model the library already runs on these cards
//! makes the in-between frames of 3x and 4x as well. This module changes those constants in the two libraries
//! after they are loaded into this process. Nothing on disk is touched.
//!
//! The places and the bytes are the "host unlock" of MFG Unlocker (dashdogy/MFG-Unlocker, MIT licence,
//! `source/native/xess/host_unlock.cpp`), for the pair of libraries in XeSS SDK 3.0.2 (XeSS frame generation
//! 1.3.1). Any other build of either library fails the byte checks below and is left as it is: the run then
//! continues at the library's own limit.
//!
//! This is outside what Intel supports. Picture quality and stability are not Intel's to answer for here.

use std::ffi::c_void;

/// One place in a library: the instruction at `rva`, the bytes before and after it that say this is the build
/// the place was found in, and what the instruction becomes for `generated` frames.
struct Place {
    name: &'static str,
    /// In `libxess_fg.dll` (else `libxell.dll`).
    fg: bool,
    rva: u32,
    lead: &'static [u8],
    before: &'static [u8],
    tail: &'static [u8],
    after: fn(u8) -> Vec<u8>,
}

/// Generated frames this can be asked for: 2 (3x) or 3 (4x).
const RANGE: std::ops::RangeInclusive<u8> = 2..=3;

const PLACES: [Place; 6] = [
    // The count an override may set: `mov dword ptr [rdi+16Ch], 1`.
    Place {
        name: "override clamp",
        fg: true,
        rva: 0x1A_45C2,
        lead: &[0x84, 0xC0, 0x75, 0x11],
        before: &[0xC7, 0x87, 0x6C, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00],
        tail: &[0xC6, 0x87, 0x68, 0x01, 0x00, 0x00, 0x01],
        after: |n| vec![0xC7, 0x87, 0x6C, 0x01, 0x00, 0x00, n, 0x00, 0x00, 0x00],
    },
    // The ceiling where nothing overrides it: `mov ebx, 3`.
    Place {
        name: "default ceiling",
        fg: true,
        rva: 0x1A_517D,
        lead: &[
            0x89, 0x5C, 0x24, 0x08, 0x57, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8B, 0xF9,
        ],
        before: &[0xBB, 0x03, 0x00, 0x00, 0x00],
        tail: &[0xE8],
        after: |n| vec![0xBB, n, 0x00, 0x00, 0x00],
    },
    // What the properties report as the most: `mov eax, 1`.
    Place {
        name: "reported maximum",
        fg: true,
        rva: 0x20_973B,
        lead: &[0xEB, 0x05],
        before: &[0xB8, 0x01, 0x00, 0x00, 0x00],
        tail: &[0x89, 0x47, 0x20, 0x33, 0xC0],
        after: |n| vec![0xB8, n, 0x00, 0x00, 0x00],
    },
    // For more than one generated frame the library swaps its 2x model for one this build does not carry; the
    // test is made to pass always, so the 2x model stays: `je +9` becomes `jmp +6`.
    Place {
        name: "keep the 2x model",
        fg: true,
        rva: 0x1A_5DE4,
        lead: &[0x80, 0x79, 0x4D, 0x00],
        before: &[0x74, 0x09],
        tail: &[
            0x80, 0x79, 0x64, 0x00, 0x74, 0x03, 0xB0, 0x01, 0xC3, 0x32, 0xC0, 0xC3,
        ],
        after: |_| vec![0xEB, 0x06],
    },
    // Setting the count to or from 1 builds the whole pipeline again (and 1 gets the 2x-only setup); both
    // compares are made to never match, so every count runs on the pipeline made at the start.
    Place {
        name: "count change without a rebuild",
        fg: true,
        rva: 0x21_B86B,
        lead: &[
            0x48, 0x83, 0xEC, 0x78, 0x8B, 0x41, 0x14, 0x3B, 0xC2, 0x74, 0x0D,
        ],
        before: &[0x83, 0xF8, 0x01, 0x74, 0x0F, 0x83, 0xFA, 0x01, 0x74, 0x0A],
        tail: &[0x89, 0x51, 0x14, 0x33, 0xC0],
        after: |_| vec![0x83, 0xF8, 0x00, 0x74, 0x0F, 0x83, 0xFA, 0x00, 0x74, 0x0A],
    },
    // XeLL's own gate on the count it is told: `cmp ebx, 3`.
    Place {
        name: "latency library count gate",
        fg: false,
        rva: 0xD1C9,
        lead: &[
            0x8B, 0xFA, 0x48, 0x85, 0xC9, 0x75, 0x05, 0x8D, 0x41, 0xF8, 0xEB, 0x42,
        ],
        before: &[0x83, 0xFB, 0x03, 0x76, 0x07],
        tail: &[0xB8, 0xFC, 0xFF, 0xFF, 0xFF, 0xEB, 0x36],
        after: |n| vec![0x83, 0xFB, n, 0x76, 0x07],
    },
];

/// A change still to be made: where, what is there, what goes there.
#[derive(Debug, PartialEq, Eq)]
struct Change {
    name: &'static str,
    fg: bool,
    rva: u32,
    before: Vec<u8>,
    after: Vec<u8>,
}

/// Every change of `places` for `value`, or the first place that is not the build this was made for. `read` gives
/// `len` bytes of a library at an address relative to its start (`None`: not readable there).
fn plan(
    places: &[Place],
    value: u8,
    read: impl Fn(bool, u32, usize) -> Option<Vec<u8>>,
) -> Result<Vec<Change>, String> {
    let mut changes = Vec::new();
    for place in places {
        let start = place.rva - place.lead.len() as u32;
        let expected: Vec<u8> = [place.lead, place.before, place.tail].concat();
        if read(place.fg, start, expected.len()).as_deref() != Some(&expected[..]) {
            return Err(format!(
                "{}: not the library build this was made for",
                place.name
            ));
        }
        let after = (place.after)(value);
        debug_assert_eq!(after.len(), place.before.len());
        if after != place.before {
            changes.push(Change {
                name: place.name,
                fg: place.fg,
                rva: place.rva,
                before: place.before.to_vec(),
                after,
            });
        }
    }
    Ok(changes)
}

/// Raises the libraries' ceiling to `generated` frames: every place or none. Call before a context is made.
pub(crate) fn lift(fg: *mut c_void, xell: *mut c_void, generated: u8) -> Result<usize, String> {
    if !RANGE.contains(&generated) {
        return Err(format!(
            "{generated} generated frames is outside {}..={}",
            RANGE.start(),
            RANGE.end()
        ));
    }
    apply(&PLACES, fg, xell, generated)
}

fn apply(places: &[Place], fg: *mut c_void, xell: *mut c_void, value: u8) -> Result<usize, String> {
    let base = |in_fg: bool| if in_fg { fg } else { xell } as usize;
    let changes = plan(places, value, |in_fg, rva, len| {
        readable(base(in_fg), rva, len)
    })?;
    for (done, change) in changes.iter().enumerate() {
        let at = (base(change.fg) + change.rva as usize) as *mut u8;
        if let Err(why) = write(at, &change.after) {
            // Put back what was already changed, so the libraries are never left half way.
            for earlier in &changes[..done] {
                let _ = write(
                    (base(earlier.fg) + earlier.rva as usize) as *mut u8,
                    &earlier.before,
                );
            }
            return Err(format!("{}: {why}", change.name));
        }
    }
    Ok(changes.len())
}

/// `len` bytes at `rva` of the module at `base`, where they are committed code of that module's own image.
fn readable(base: usize, rva: u32, len: usize) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_IMAGE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, VirtualQuery,
    };
    if base == 0 || len == 0 {
        return None;
    }
    let at = base + rva as usize;
    // SAFETY: a zeroed plain structure for the answer.
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the query reads nothing at the address itself.
    if unsafe { VirtualQuery(at as *const c_void, &mut m, size_of_val(&m)) } != size_of_val(&m) {
        return None;
    }
    let owned = m.AllocationBase as usize == base && m.State == MEM_COMMIT && m.Type == MEM_IMAGE;
    let inside = at + len <= m.BaseAddress as usize + m.RegionSize;
    if !owned || !inside || m.Protect != PAGE_EXECUTE_READ {
        return None;
    }
    // SAFETY: the range is committed, readable and inside one region of the module's image.
    Some(unsafe { std::slice::from_raw_parts(at as *const u8, len) }.to_vec())
}

fn write(at: *mut u8, bytes: &[u8]) -> Result<(), &'static str> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut prior = 0;
    // SAFETY: `readable` found the range committed in the module's image; no context exists yet, so no thread
    // runs this code while it changes.
    unsafe {
        if VirtualProtect(at.cast(), bytes.len(), PAGE_EXECUTE_READWRITE, &mut prior) == 0 {
            return Err("the page could not be made writable");
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len());
        let flushed = FlushInstructionCache(GetCurrentProcess(), at.cast(), bytes.len()) != 0;
        let mut unused = 0;
        let restored = VirtualProtect(at.cast(), bytes.len(), prior, &mut unused) != 0;
        if !flushed || !restored || std::slice::from_raw_parts(at, bytes.len()) != bytes {
            return Err("the change could not be verified");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Both libraries as the places expect them.
    fn pair() -> HashMap<(bool, u32), Vec<u8>> {
        PLACES
            .iter()
            .map(|p| {
                (
                    (p.fg, p.rva - p.lead.len() as u32),
                    [p.lead, p.before, p.tail].concat(),
                )
            })
            .collect()
    }

    fn reader(
        image: &HashMap<(bool, u32), Vec<u8>>,
    ) -> impl Fn(bool, u32, usize) -> Option<Vec<u8>> + '_ {
        |fg, rva, len| image.get(&(fg, rva)).filter(|b| b.len() == len).cloned()
    }

    #[test]
    fn four_times_raises_every_count_and_leaves_what_already_allows_three() {
        let image = pair();
        let changes = plan(&PLACES, 3, reader(&image)).unwrap();
        let names: Vec<_> = changes.iter().map(|c| c.name).collect();
        // The default ceiling and XeLL's gate already read 3.
        assert_eq!(
            names,
            [
                "override clamp",
                "reported maximum",
                "keep the 2x model",
                "count change without a rebuild"
            ]
        );
        assert_eq!(changes[0].after[6], 3);
        assert_eq!(changes[1].after, [0xB8, 3, 0, 0, 0]);
        assert_eq!(changes[2].after, [0xEB, 0x06]);
        assert!(changes.iter().all(|c| c.before.len() == c.after.len()));
    }

    #[test]
    fn three_times_sets_two_generated_frames_in_all_six_places() {
        let image = pair();
        let changes = plan(&PLACES, 2, reader(&image)).unwrap();
        assert_eq!(changes.len(), 6);
        assert_eq!(changes[1].after, [0xBB, 2, 0, 0, 0]);
        assert_eq!(changes[5].after, [0x83, 0xFB, 2, 0x76, 0x07]);
    }

    #[test]
    fn another_build_of_a_library_changes_nothing() {
        let mut image = pair();
        let key = (true, 0x20_973B - 2);
        image.get_mut(&key).unwrap()[3] = 0x02;
        assert_eq!(
            plan(&PLACES, 3, reader(&image)).unwrap_err(),
            "reported maximum: not the library build this was made for"
        );
        image.remove(&(false, 0xD1C9 - 12));
        assert!(plan(&PLACES, 3, reader(&pair())).is_ok());
        assert!(plan(&PLACES, 3, reader(&image)).is_err());
    }

    #[test]
    fn counts_outside_three_and_four_times_are_refused_before_anything_is_read() {
        let none = std::ptr::null_mut();
        assert!(lift(none, none, 1).unwrap_err().contains("outside"));
        assert!(lift(none, none, 4).unwrap_err().contains("outside"));
        // In range, but no library there: the first place is not found, nothing is written.
        assert!(lift(none, none, 3).unwrap_err().contains("override clamp"));
    }
}
