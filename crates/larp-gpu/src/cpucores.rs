//! Physical-core detection and worker-pool sizing for non-SMT CPUs
//! (including 4C/4T Intel Haswell i5-4460, where upstream halves the
//! command-list translator pool down to 2 workers).
//!
//! Problem originally identified in `explitsy-arch/kozaku-launcher`.
//! Set `LARP_SMT_OFF_TUNING=0` (or `off`) to restore upstream sizing.

use std::sync::OnceLock;

/// Returns `(detected_physical_cores, logical_processors)` for the host CPU.
fn detected_topology() -> (Option<usize>, usize) {
    static TOPO: OnceLock<(Option<usize>, usize)> = OnceLock::new();
    *TOPO.get_or_init(|| {
        let logical = std::thread::available_parallelism().map_or(4, |n| n.get());
        let physical = physical_cores().filter(|&p| p >= 1 && p <= logical);
        (physical, logical)
    })
}

/// Returns `(physical_cores, logical_processors)` for the host CPU.
/// Falls back to `logical` when physical core count cannot be queried.
pub fn cores() -> (usize, usize) {
    let (physical, logical) = detected_topology();
    (physical.unwrap_or(logical), logical)
}

/// Parses `LARP_SMT_OFF_TUNING`. Enabled by default unless explicitly set to
/// `0`, `off`, `false`, or `no` (case-insensitive).
pub fn parse_smt_off_tuning(raw: Option<&str>) -> bool {
    !raw.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "off" | "false" | "no"
        )
    })
}

/// Returns `true` unless `LARP_SMT_OFF_TUNING` is explicitly disabled (`0`/`off`/`false`/`no`).
pub fn smt_off_tuning_enabled() -> bool {
    parse_smt_off_tuning(std::env::var("LARP_SMT_OFF_TUNING").ok().as_deref())
}

/// Pure helper that decides whether non-SMT tuning should activate.
/// Fails closed (`None`) when `physical` could not be determined so SMT hosts
/// on unsupported platforms are never misclassified as non-SMT.
pub fn detect_non_smt_cores(physical: Option<usize>, logical: usize, enabled: bool) -> Option<usize> {
    let physical = physical?;
    (enabled && physical == logical && physical >= 4).then_some(physical)
}

/// Physical core count when SMT / Hyper-Threading is absent on a CPU with at
/// least 4 physical cores (`physical == logical && physical >= 4`); `None` otherwise.
///
/// Extends Kozaku's `>= 6` guard down to 4C/4T so CPUs like Core i5-4460
/// receive proper translator sizing instead of falling back to 2 workers.
pub fn smt_off_cores() -> Option<usize> {
    static OFF: OnceLock<Option<usize>> = OnceLock::new();
    *OFF.get_or_init(|| {
        let enabled = smt_off_tuning_enabled();
        let (physical, logical) = detected_topology();
        let result = detect_non_smt_cores(physical, logical, enabled);
        tracing::info!(
            physical = physical.unwrap_or(0),
            logical,
            smt_off_tuning = result.is_some(),
            "cpucores: detected host CPU topology"
        );
        result
    })
}

/// Command-list translator threads for a non-SMT CPU with `physical` cores:
/// - 4C/4T (e.g. i5-4460): 3 translators (leaves 1 core responsive for main/render/title)
/// - 5C/5T+: `physical - 2`, clamped to `3..=8` (4 on 6C/6T, 6 on 8C/8T, max 8)
pub fn smt_off_translators(physical: usize) -> usize {
    if physical == 4 {
        3
    } else if physical >= 5 {
        physical.saturating_sub(2).clamp(3, 8)
    } else {
        physical.clamp(1, 2)
    }
}

/// In-world pipeline worker concurrency cap on a non-SMT CPU:
/// - 4C/4T or 5C/5T: 1 worker (prevents shader compilation from stalling the 4-core render loop)
/// - 6C/6T+: `(physical * 2 / 6).clamp(1, 3)` (matches Kozaku for 6C/8C+)
pub fn smt_off_in_world_cap(physical: usize) -> usize {
    if physical <= 5 {
        1
    } else {
        (physical * 2 / 6).clamp(1, 3)
    }
}

/// Optional DirectStorage worker cap on low-core CPUs (`logical <= 4`), so
/// burst I/O threads do not saturate all 4 cores during driving/streaming.
pub fn low_core_dstorage_workers(physical: usize, logical: usize) -> Option<usize> {
    (logical <= 4 && physical <= 4).then_some(2)
}

#[cfg(windows)]
fn physical_cores() -> Option<usize> {
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationProcessorCore,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };
    let mut len = 0u32;
    // SAFETY: size query with null output buffer.
    unsafe {
        GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            std::ptr::null_mut(),
            &mut len,
        )
    };
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: `buf` is 8-byte aligned and holds at least `len` bytes.
    let ok = unsafe {
        GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            buf.as_mut_ptr()
                .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>(),
            &mut len,
        )
    };
    if ok == 0 {
        return None;
    }
    // SAFETY: kernel initialized `len` bytes inside `buf`.
    let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), len as usize) };
    let (mut at, mut count) = (0usize, 0usize);
    while at + 8 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().ok()?) as usize;
        if size < 8 || at + size > bytes.len() {
            return None;
        }
        count += 1;
        at += size;
    }
    (count > 0).then_some(count)
}

#[cfg(target_os = "linux")]
fn physical_cores() -> Option<usize> {
    use std::collections::BTreeSet;
    let entries = std::fs::read_dir("/sys/devices/system/cpu").ok()?;
    let mut cores = BTreeSet::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        let Some(rest) = s.strip_prefix("cpu") else { continue };
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let topo = entry.path().join("topology");
        let list = std::fs::read_to_string(topo.join("core_cpus_list"))
            .or_else(|_| std::fs::read_to_string(topo.join("thread_siblings_list")))
            .ok();
        if let Some(raw) = list {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                cores.insert(trimmed.to_owned());
            }
        }
    }
    (!cores.is_empty()).then_some(cores.len())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn physical_cores() -> Option<usize> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i5_4460_4c_4t_non_smt_sizes() {
        assert_eq!(detect_non_smt_cores(Some(4), 4, true), Some(4));
        assert_eq!(smt_off_translators(4), 3);
        assert_eq!(smt_off_in_world_cap(4), 1);
        assert_eq!(low_core_dstorage_workers(4, 4), Some(2));
    }

    #[test]
    fn larger_non_smt_sizes() {
        assert_eq!(smt_off_translators(5), 3);
        assert_eq!(smt_off_in_world_cap(5), 1);
        assert_eq!(smt_off_translators(6), 4);
        assert_eq!(smt_off_in_world_cap(6), 2);
        assert_eq!(smt_off_translators(8), 6);
        assert_eq!(smt_off_in_world_cap(8), 2);
        assert_eq!(smt_off_translators(16), 8);
        assert_eq!(smt_off_in_world_cap(16), 3);
    }

    #[test]
    fn smt_on_small_and_unknown_cores_fail_closed() {
        assert_eq!(detect_non_smt_cores(None, 8, true), None);
        assert_eq!(detect_non_smt_cores(None, 4, true), None);
        assert_eq!(detect_non_smt_cores(Some(4), 8, true), None);
        assert_eq!(detect_non_smt_cores(Some(2), 2, true), None);
        assert_eq!(detect_non_smt_cores(Some(4), 4, false), None);

        assert_eq!(smt_off_translators(0), 1);
        assert_eq!(smt_off_translators(1), 1);
        assert_eq!(smt_off_translators(2), 2);
        assert_eq!(smt_off_in_world_cap(0), 1);
        assert_eq!(smt_off_in_world_cap(2), 1);
        assert_eq!(low_core_dstorage_workers(2, 4), Some(2));
        assert_eq!(low_core_dstorage_workers(4, 8), None);
        assert_eq!(low_core_dstorage_workers(6, 6), None);
        assert_eq!(low_core_dstorage_workers(6, 12), None);
    }

    #[test]
    fn env_parsing_edge_cases() {
        assert!(parse_smt_off_tuning(None));
        assert!(parse_smt_off_tuning(Some("")));
        assert!(parse_smt_off_tuning(Some("1")));
        assert!(parse_smt_off_tuning(Some("on")));
        assert!(parse_smt_off_tuning(Some("invalid")));
        assert!(!parse_smt_off_tuning(Some("0")));
        assert!(!parse_smt_off_tuning(Some(" 0 ")));
        assert!(!parse_smt_off_tuning(Some("off")));
        assert!(!parse_smt_off_tuning(Some("Off")));
        assert!(!parse_smt_off_tuning(Some("OFF")));
        assert!(!parse_smt_off_tuning(Some("false")));
        assert!(!parse_smt_off_tuning(Some("False")));
        assert!(!parse_smt_off_tuning(Some("NO")));
    }
}
