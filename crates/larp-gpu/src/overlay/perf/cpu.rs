// SPDX-License-Identifier: GPL-3.0-or-later
// VODKA Continued, 2026-12-27. Share the Normal F9 sampler by skuzadev
// (bc10254c) with Native. Thread lifetime matching by Ibn-batutta (2657a5f4).
//! The process's threads and their CPU time. Only sampled for an open Full panel.

/// Thread IDs and kernel + user times in 100 ns units. Windows can reuse
/// an ID after a thread exits, including between consecutive samples.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ThreadTime {
    id: u32,
    created: u64,
    ticks: u64,
}

#[cfg(any(test, all(windows, target_arch = "x86_64")))]
fn process_threads(mut buf: &[u8], me: u32) -> Vec<ThreadTime> {
    const HEADER: usize = 0x100;
    const THREAD: usize = 0x50;
    while buf.len() >= HEADER {
        let next = u32::from_le_bytes(buf[..4].try_into().unwrap()) as usize;
        let end = if next == 0 { buf.len() } else { next };
        if !(HEADER..=buf.len()).contains(&end) {
            break;
        }
        // UniqueProcessId is at +0x50. +0x68 is the process key (#315).
        let pid = u64::from_le_bytes(buf[0x50..0x58].try_into().unwrap());
        if pid == u64::from(me) {
            let count = u32::from_le_bytes(buf[4..8].try_into().unwrap()) as usize;
            let mut out = Vec::with_capacity(count.min((end - HEADER) / THREAD));
            for thread in buf[HEADER..end].chunks_exact(THREAD).take(count) {
                let tid = u64::from_le_bytes(thread[0x30..0x38].try_into().unwrap()) as u32;
                if tid != 0 {
                    let kernel = i64::from_le_bytes(thread[..8].try_into().unwrap()).max(0) as u64;
                    let user = i64::from_le_bytes(thread[8..16].try_into().unwrap()).max(0) as u64;
                    let created = u64::from_le_bytes(thread[16..24].try_into().unwrap());
                    out.push(ThreadTime { id: tid, created, ticks: kernel + user });
                }
            }
            return out;
        }
        buf = &buf[end..];
    }
    Vec::new()
}

#[cfg(test)]
#[test]
fn thread_sample_matches_the_process_id_and_stays_within_its_record() {
    let mut buf = [0u8; 0x350];
    buf[..4].copy_from_slice(&0x100u32.to_le_bytes());
    buf[0x68..0x70].copy_from_slice(&42u64.to_le_bytes()); // Decoy process key.
    let process = &mut buf[0x100..];
    process[..4].copy_from_slice(&0x150u32.to_le_bytes());
    process[4..8].copy_from_slice(&2u32.to_le_bytes()); // Only one complete thread fits.
    process[0x50..0x58].copy_from_slice(&42u64.to_le_bytes());
    process[0x100..0x108].copy_from_slice(&7i64.to_le_bytes());
    process[0x108..0x110].copy_from_slice(&11i64.to_le_bytes());
    process[0x110..0x118].copy_from_slice(&23u64.to_le_bytes());
    process[0x130..0x138].copy_from_slice(&17u64.to_le_bytes());
    process[0x180..0x188].copy_from_slice(&99u64.to_le_bytes()); // In the next process.
    assert_eq!(process_threads(&buf, 42), [ThreadTime { id: 17, created: 23, ticks: 18 }]);
    assert!(process_threads(&buf, 43).is_empty());
}

// Use the same intervals for the panel and the optional log. Keep the
// normal panel allocation-free here, including when every thread is busy.
pub(super) fn thread_usage(before: &[ThreadTime], now: &[ThreadTime], log: bool) -> (Option<u64>, Vec<(u32, u64)>) {
    let mut active = Vec::new();
    let busiest = now.iter().filter_map(|t| {
        let old = before.iter().find(|p| p.id == t.id && p.created == t.created)?;
        let ticks = t.ticks.checked_sub(old.ticks)?;
        if log && ticks > 0 {
            active.push((t.id, ticks));
        }
        Some(ticks)
    }).max();
    active.sort_unstable_by_key(|&(id, ticks)| (std::cmp::Reverse(ticks), id));
    (busiest, active)
}

#[test]
fn thread_usage_compares_only_the_same_lifetime_and_orders_active_threads() {
    let t = |id, created, ticks| ThreadTime { id, created, ticks };
    let before = [t(1, 2, 10), t(2, 1, 10), t(3, 4, 20), t(4, 3, 0), t(5, 1, 8)];
    let now = [t(1, 8, 90), t(2, 1, 13), t(3, 4, 20), t(4, 3, 7), t(5, 1, 1), t(6, 1, 99)];
    assert_eq!(thread_usage(&before, &now, true), (Some(7), vec![(4, 7), (2, 3)]));
    assert_eq!(thread_usage(&before, &now, false), (Some(7), vec![]));
    assert_eq!(thread_usage(&before, &now[..1], true), (None, vec![]));
    assert_eq!(thread_usage(&before, &now[2..3], true), (Some(0), vec![]));
}

/// Each thread of this process: its id and kernel + user time (100 ns units).
/// Uses `NtQuerySystemInformation(SystemProcessInformation)` directly instead
/// of `CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD)` so it avoids mapping and
/// unmapping a kernel section (`ZwUnmapViewOfSection`) and ~100 OpenThread
/// syscalls every second while the F9 overlay is open.
#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn threads() -> Vec<ThreadTime> {
    use std::ffi::c_void;
    use std::sync::Mutex;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(
            class: u32,
            info: *mut c_void,
            len: u32,
            ret_len: *mut u32,
        ) -> i32;
    }

    const SYSTEM_PROCESS_INFORMATION: u32 = 5;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = -1073741820; // 0xC0000004
    static BUF: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    let mut buf = BUF.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if buf.len() < 256 * 1024 {
        buf.resize(256 * 1024, 0);
    }
    let mut ret_len = 0u32;
    for _ in 0..4 {
        // SAFETY: querying SystemProcessInformation into a reusable buffer.
        let st = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESS_INFORMATION,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut ret_len,
            )
        };
        if st >= 0 {
            // SAFETY: plain process ID query.
            let me = unsafe { GetCurrentProcessId() };
            return process_threads(&buf[..ret_len as usize], me);
        }
        if st == STATUS_INFO_LENGTH_MISMATCH {
            let next_len = (ret_len as usize).max(buf.len() * 2).min(32 * 1024 * 1024);
            buf.resize(next_len, 0);
        } else {
            break;
        }
    }
    Vec::new()
}
#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(super) fn threads() -> Vec<ThreadTime> {
    Vec::new()
}
