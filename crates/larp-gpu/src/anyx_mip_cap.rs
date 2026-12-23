//! Opt-in zero-disk selective runtime 8 GB mip-cap (`ANYX_MIP_CAP_8GB=1`,
//! default OFF, `RUNTIME_ONLY`).
//!
//! Tuned for 8 GB RX 6600 XT running `1280x720 -> 1920x1080` FSR 3.1.6 Quality:
//! selectively skips mip 0 (`first_level = 0 -> 1`) ONLY on oversized `>= 2048px`
//! mip-chained 2D BC1/BC3/BC7 streamed textures, while strictly protecting:
//! - UI/HUD atlases, fonts, text decals (non-mipmapped or `< 8` mips, uncompressed)
//! - 1D / 3D textures and LUTs
//! - Cubemaps and texture arrays (`depth_or_array_size != 1`)
//! - MSAA, render targets, depth-stencil targets, and UAV textures
//! - Normal maps (`BC5`) and precision single/dual-channel masks (`BC4`, `R8`, `RG8`, `R16`, `RG16`)
//! - HDR/IBL (`BC6H`) and CPU-read / shifted textures
//! - Any texture already dropped (`requested_first > 0`) by VODKA's own `texture_drop` or pressure.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

pub const ENV_ANYX_MIP_CAP_8GB: &str = "ANYX_MIP_CAP_8GB";

const DIM_TEXTURE2D: u32 = 3;
const FLAG_ALLOW_RENDER_TARGET: u32 = 0x1;
const FLAG_ALLOW_DEPTH_STENCIL: u32 = 0x2;
const FLAG_ALLOW_UNORDERED_ACCESS: u32 = 0x4;
const FLAG_FORBIDDEN_MASK: u32 =
    FLAG_ALLOW_RENDER_TARGET | FLAG_ALLOW_DEPTH_STENCIL | FLAG_ALLOW_UNORDERED_ACCESS;

/// Minimum width or height (px) eligible for selective mip-0 capping.
const MIN_CAP_EXTENT: u64 = 2048;
/// Require a full mip chain (`>= 8` levels) so UI/HUD atlases, fonts, and
/// decals with 1–4 levels are never touched.
const MIN_FULL_MIP_CHAIN: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    AlreadyCapped,
    CpuReadOrShifted,
    NotTexture2D,
    ArrayOrCubemap,
    Multisampled,
    TargetOrUav,
    BelowSizeThreshold,
    NotFullMipChain,
    ExcludedFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MipCapDecision {
    Cap { est_saved_bytes: u64 },
    Skip(SkipReason),
}

static ENABLED: OnceLock<bool> = OnceLock::new();
static CAPPED_COUNT: AtomicU64 = AtomicU64::new(0);
static SKIPPED_COUNT: AtomicU64 = AtomicU64::new(0);
static EST_SAVED_BYTES: AtomicU64 = AtomicU64::new(0);
static LOGGED_BUCKET: AtomicU64 = AtomicU64::new(0);

fn parse_env(raw: Option<&str>) -> bool {
    raw.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "on" | "true" | "yes"
        )
    })
}

/// Returns whether `ANYX_MIP_CAP_8GB` is enabled (opt-in, default OFF).
pub(crate) fn enabled() -> bool {
    *ENABLED.get_or_init(|| {
        let on = parse_env(std::env::var(ENV_ANYX_MIP_CAP_8GB).ok().as_deref());
        if on {
            tracing::info!(
                min_px = MIN_CAP_EXTENT,
                min_mips = MIN_FULL_MIP_CHAIN,
                formats = "BC1/BC3/BC7",
                "anyx-mip-cap: selective 8 GB runtime mip-0 cap enabled (ANYX_MIP_CAP_8GB=1)"
            );
        }
        on
    })
}

/// Returns bytes per 4x4 BC block for eligible diffuse/albedo/roughness formats
/// ONLY (`BC1`, `BC3`, `BC7`), returning `None` for all excluded formats
/// (`BC4`, `BC5` normal maps, `BC6H` HDR/IBL, and uncompressed UI/LUT/mask formats).
fn eligible_bc_block_bytes(dxgi_format: u32) -> Option<u64> {
    match dxgi_format {
        // DXGI_FORMAT_BC1_TYPELESS (70), BC1_UNORM (71), BC1_UNORM_SRGB (72)
        70 | 71 | 72 => Some(8),
        // DXGI_FORMAT_BC3_TYPELESS (76), BC3_UNORM (77), BC3_UNORM_SRGB (78)
        76 | 77 | 78 => Some(16),
        // DXGI_FORMAT_BC7_TYPELESS (97), BC7_UNORM (98), BC7_UNORM_SRGB (99)
        97 | 98 | 99 => Some(16),
        _ => None,
    }
}

/// Pure eligibility check against a console `D3D12_RESOURCE_DESC` word array (`[u32; 14]`).
pub(crate) fn decide(
    key: &[u32; 14],
    cpu_read: bool,
    shifted: bool,
    requested_first: u32,
) -> MipCapDecision {
    if requested_first > 0 {
        return MipCapDecision::Skip(SkipReason::AlreadyCapped);
    }
    if cpu_read || shifted {
        return MipCapDecision::Skip(SkipReason::CpuReadOrShifted);
    }
    let dimension = key[0];
    if dimension != DIM_TEXTURE2D {
        return MipCapDecision::Skip(SkipReason::NotTexture2D);
    }
    let width = u64::from(key[4]) | (u64::from(key[5]) << 32);
    let height = u64::from(key[6]);
    let depth_or_array = key[7] & 0xffff;
    let mip_levels = key[7] >> 16;
    let format = key[8];
    let sample_count = key[9];
    let flags = key[12];

    if depth_or_array != 1 {
        return MipCapDecision::Skip(SkipReason::ArrayOrCubemap);
    }
    if sample_count != 1 {
        return MipCapDecision::Skip(SkipReason::Multisampled);
    }
    if (flags & FLAG_FORBIDDEN_MASK) != 0 {
        return MipCapDecision::Skip(SkipReason::TargetOrUav);
    }
    if width < MIN_CAP_EXTENT && height < MIN_CAP_EXTENT {
        return MipCapDecision::Skip(SkipReason::BelowSizeThreshold);
    }
    if mip_levels < MIN_FULL_MIP_CHAIN {
        return MipCapDecision::Skip(SkipReason::NotFullMipChain);
    }
    let Some(block_bytes) = eligible_bc_block_bytes(format) else {
        return MipCapDecision::Skip(SkipReason::ExcludedFormat);
    };

    let blocks_x = width.div_ceil(4);
    let blocks_y = height.div_ceil(4);
    let mip0_bytes = blocks_x.saturating_mul(blocks_y).saturating_mul(block_bytes);
    MipCapDecision::Cap {
        est_saved_bytes: mip0_bytes,
    }
}

/// Computes the effective `first` mip level for a streamed mip handle.
/// Returns `requested_first` unchanged when `ANYX_MIP_CAP_8GB` is off or excluded.
pub(crate) fn cap_first_level(
    key: &[u32; 14],
    cpu_read: bool,
    shifted: bool,
    requested_first: u32,
) -> u32 {
    if !enabled() {
        return requested_first;
    }
    match decide(key, cpu_read, shifted, requested_first) {
        MipCapDecision::Cap { est_saved_bytes } => {
            let capped = CAPPED_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
            EST_SAVED_BYTES.fetch_add(est_saved_bytes, Ordering::Relaxed);
            maybe_log_summary(capped);
            1
        }
        MipCapDecision::Skip(_) => {
            SKIPPED_COUNT.fetch_add(1, Ordering::Relaxed);
            requested_first
        }
    }
}

fn maybe_log_summary(capped: u64) {
    let bucket = if capped == 1 {
        1
    } else if capped == 64 {
        2
    } else if capped >= 250 && capped.is_multiple_of(250) {
        2 + (capped / 250)
    } else {
        return;
    };
    let prev = LOGGED_BUCKET.swap(bucket, Ordering::Relaxed);
    if prev >= bucket {
        return;
    }
    let skipped = SKIPPED_COUNT.load(Ordering::Relaxed);
    let saved_bytes = EST_SAVED_BYTES.load(Ordering::Relaxed);
    tracing::info!(
        capped,
        skipped,
        est_saved_mb = format_args!("{:.1}", saved_bytes as f64 / (1024.0 * 1024.0)),
        "anyx-mip-cap: selective 8 GB mip-0 cap summary"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc_2d(width: u64, height: u32, array_size: u16, mips: u16, format: u32, flags: u32) -> [u32; 14] {
        let mut k = [0u32; 14];
        k[0] = DIM_TEXTURE2D;
        k[4] = width as u32;
        k[5] = (width >> 32) as u32;
        k[6] = height;
        k[7] = u32::from(array_size) | (u32::from(mips) << 16);
        k[8] = format;
        k[9] = 1; // sample_count
        k[12] = flags;
        k
    }

    #[test]
    fn eligible_2k_and_4k_bc1_bc3_bc7_are_capped_with_exact_mip0_savings() {
        // 2048x2048 BC7 (98) with 12 mips -> mip 0 = 512 * 512 * 16 = 4 MiB saved.
        let bc7_2k = desc_2d(2048, 2048, 1, 12, 98, 0);
        assert_eq!(
            decide(&bc7_2k, false, false, 0),
            MipCapDecision::Cap { est_saved_bytes: 4 * 1024 * 1024 }
        );

        // 4096x4096 BC1_SRGB (72) with 13 mips -> mip 0 = 1024 * 1024 * 8 = 8 MiB saved.
        let bc1_4k = desc_2d(4096, 4096, 1, 13, 72, 0);
        assert_eq!(
            decide(&bc1_4k, false, false, 0),
            MipCapDecision::Cap { est_saved_bytes: 8 * 1024 * 1024 }
        );

        // 2048x1024 BC3_UNORM (77) with 12 mips -> mip 0 = 512 * 256 * 16 = 2 MiB saved.
        let bc3_rect = desc_2d(2048, 1024, 1, 12, 77, 0);
        assert_eq!(
            decide(&bc3_rect, false, false, 0),
            MipCapDecision::Cap { est_saved_bytes: 2 * 1024 * 1024 }
        );
    }

    #[test]
    fn ui_hud_fonts_luts_cubemaps_targets_and_normal_maps_are_never_capped() {
        // UI/HUD atlas or font: 2048x2048 BC7 but only 1 mip (or 4 mips < 8).
        let ui_atlas = desc_2d(2048, 2048, 1, 1, 98, 0);
        assert_eq!(decide(&ui_atlas, false, false, 0), MipCapDecision::Skip(SkipReason::NotFullMipChain));
        let font_4mip = desc_2d(2048, 2048, 1, 4, 98, 0);
        assert_eq!(decide(&font_4mip, false, false, 0), MipCapDecision::Skip(SkipReason::NotFullMipChain));

        // Uncompressed RGBA8 UI/HUD/LUT even with full mip chain.
        let rgba8_2k = desc_2d(2048, 2048, 1, 12, 28, 0);
        assert_eq!(decide(&rgba8_2k, false, false, 0), MipCapDecision::Skip(SkipReason::ExcludedFormat));

        // 3D LUT (dimension == 4) and 1D LUT (dimension == 2).
        let mut lut3d = desc_2d(2048, 2048, 1, 12, 98, 0);
        lut3d[0] = 4;
        assert_eq!(decide(&lut3d, false, false, 0), MipCapDecision::Skip(SkipReason::NotTexture2D));
        let mut lut1d = desc_2d(2048, 1, 1, 12, 98, 0);
        lut1d[0] = 2;
        assert_eq!(decide(&lut1d, false, false, 0), MipCapDecision::Skip(SkipReason::NotTexture2D));

        // Cubemap (6 slices) & Texture2DArray (4 slices).
        let cubemap = desc_2d(2048, 2048, 6, 12, 98, 0);
        assert_eq!(decide(&cubemap, false, false, 0), MipCapDecision::Skip(SkipReason::ArrayOrCubemap));
        let array_tex = desc_2d(2048, 2048, 4, 12, 98, 0);
        assert_eq!(decide(&array_tex, false, false, 0), MipCapDecision::Skip(SkipReason::ArrayOrCubemap));

        // Render target, depth-stencil, UAV targets.
        for flag in [FLAG_ALLOW_RENDER_TARGET, FLAG_ALLOW_DEPTH_STENCIL, FLAG_ALLOW_UNORDERED_ACCESS] {
            let target = desc_2d(2048, 2048, 1, 12, 98, flag);
            assert_eq!(decide(&target, false, false, 0), MipCapDecision::Skip(SkipReason::TargetOrUav));
        }

        // BC5 normal maps (82, 83, 84), BC4 masks (79, 80, 81), BC6H HDR (94, 95, 96), R8 (61), RG8 (49), R16 (56).
        for fmt in [82, 83, 84, 79, 80, 81, 94, 95, 96, 61, 49, 56] {
            let excluded = desc_2d(2048, 2048, 1, 12, fmt, 0);
            assert_eq!(
                decide(&excluded, false, false, 0),
                MipCapDecision::Skip(SkipReason::ExcludedFormat),
                "format {fmt} must be excluded"
            );
        }

        // Small (< 2048px) textures keep full quality.
        let tex_1k = desc_2d(1024, 1024, 1, 11, 98, 0);
        assert_eq!(decide(&tex_1k, false, false, 0), MipCapDecision::Skip(SkipReason::BelowSizeThreshold));

        // Already dropped by VODKA texture_drop / pressure (requested_first > 0): never double-drop!
        let bc7_2k = desc_2d(2048, 2048, 1, 12, 98, 0);
        assert_eq!(decide(&bc7_2k, false, false, 1), MipCapDecision::Skip(SkipReason::AlreadyCapped));

        // CPU-read or shifted textures never capped.
        assert_eq!(decide(&bc7_2k, true, false, 0), MipCapDecision::Skip(SkipReason::CpuReadOrShifted));
        assert_eq!(decide(&bc7_2k, false, true, 0), MipCapDecision::Skip(SkipReason::CpuReadOrShifted));
    }
}
