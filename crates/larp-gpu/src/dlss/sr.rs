// VODKA Continued, 2026-12-28. Share skuzadev's DLSS mode, adapter and exposure choices (a7faaf53, 90aeb8ff, 01a10509).
// SPDX-License-Identifier: GPL-3.0-or-later
/// `NVSDK_NGX_DLSS_Hint_Render_Preset_K`: the transformer model's default
/// for DLAA, Quality and Balanced.
const PRESET_K: u32 = 11;
/// `..._L` and `..._M`: NVIDIA's choice for Ultra Performance and for Performance.
const PRESET_L: u32 = 12;
const PRESET_M: u32 = 13;

/// The preset asked (`LARP_DLSS_PRESET`: a letter or the number), if any.
pub(super) fn asked_preset(value: Option<&str>) -> Option<u32> {
    let value = value?.trim();
    // NGX 310.9.16 removed A–D, deprecated E/F and reserves G–I and N/O.
    match value.to_ascii_uppercase().as_str() {
        "J" => Some(10),
        "K" => Some(PRESET_K),
        "L" => Some(PRESET_L),
        "M" => Some(PRESET_M),
        _ => value.parse().ok().filter(|n| matches!(*n, 0 | 10..=13)),
    }
}

/// The preset for a perf-quality value: the one asked, else NVIDIA's own choice, K up to Balanced,
/// M for Performance and L for Ultra Performance. RTX 20 and 30 cards keep K: they compute M and L
/// without FP8, which costs more than the lower render size gains.
pub(super) fn sr_preset(asked: Option<u32>, without_fp8: bool, quality: i32) -> u32 {
    asked.unwrap_or(match quality {
        0 if !without_fp8 => PRESET_M,
        3 if !without_fp8 => PRESET_L,
        _ => PRESET_K,
    })
}

/// Only J and K accept an exposure texture (SR guide §3.9).
pub(super) fn needs_auto_exposure(preset: u32) -> bool {
    !matches!(preset, 10 | PRESET_K)
}
