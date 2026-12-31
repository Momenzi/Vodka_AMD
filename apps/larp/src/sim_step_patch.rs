//! Optional in-memory simulation-step cap patch (`LARP_SIM_STEP_CAP_MS`).
//!
//! The title's Xbox Series build `1.0.2.1` clamps its frame simulation step to
//! `1/15 s` (`66.67 ms`). Below 15 FPS the game world falls behind real time
//! (slow motion). Setting `LARP_SIM_STEP_CAP_MS=150` raises that clamp to
//! `150 ms` (clamped to `66.67..=250.0 ms`).
//!
//! Why this redirects the clamp loads instead of overwriting `.rdata+0x06159EC0`:
//! Scanning `.text` of build `1.0.2.1` shows 64 RIP-relative references to the
//! linker-pooled `1/15` (`0.06666667f`) constant at `0x06159EC0`, 62 of which
//! are unrelated `1/15` scale/normalization constants. Only two `vmovss` loads
//! (`0x02226045` and `0x02226833`, both immediately followed by the shared
//! guard `[0x07453CC0]` and `vminss`) feed the simulation-step clamp.
//!
//! Safety:
//! - Disabled when `LARP_SIM_STEP_CAP_MS` is unset, `0`, or `off`.
//! - Gated on the verified `1.0.2.1` executable BLAKE3 hash and image size
//!   `0x0B06D000`, matching neighbouring installs in `apps/larp/src/run.rs`.
//! - Verifies exact stock bytes at both clamp `vmovss` sites, the stock
//!   `1/15 s` value at `0x06159EC0`, and that the 4-byte aligned zero-padding
//!   slot at `.rdata` tail (`0x067E1DF0`, 0 xrefs in `.text`) is all zero
//!   before writing via `larp_loader::patch`.
//! - Never modifies `0x06159EC0`, leaving all other 62 `1/15` readers untouched.

/// Executable BLAKE3 for the verified 1.0.2.1 layout.
const IMAGE: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
const EXPECTED_IMAGE_SIZE: usize = 0x0B06_D000;

/// Linker-pooled `1.0f32 / 15.0f32` (`0.06666667`) constant in `.rdata` (read-only check; never modified).
const SHARED_CAP_RVA: usize = 0x0615_9EC0;
const STOCK_CAP_BYTES: [u8; 4] = [0x89, 0x88, 0x88, 0x3D];

/// Unused 4-byte aligned zero-padding slot inside `.rdata` tail (`0x067E1C0C..0x067E1DFF`, 0 xrefs).
const PRIVATE_CAP_SLOT_RVA: usize = 0x067E_1DF0;

/// First simulation-step clamp load: `vmovss xmm3, dword ptr [rip + 0x03F33E73]` (`[0x06159EC0]`).
const CLAMP_LOAD_1_RVA: usize = 0x0222_6045;
const CLAMP_LOAD_1_STOCK: [u8; 8] = [0xC5, 0xFA, 0x10, 0x1D, 0x73, 0x3E, 0xF3, 0x03];

/// Second simulation-step clamp load: `vmovss xmm0, dword ptr [rip + 0x03F33685]` (`[0x06159EC0]`).
const CLAMP_LOAD_2_RVA: usize = 0x0222_6833;
const CLAMP_LOAD_2_STOCK: [u8; 8] = [0xC5, 0xFA, 0x10, 0x05, 0x85, 0x36, 0xF3, 0x03];

const MIN_CAP_MS: f32 = 66.666_67;
const MAX_CAP_MS: f32 = 250.0;

const fn disp32_to_private_slot(instr_rva: usize, instr_len: usize) -> [u8; 4] {
    let next_rip = instr_rva + instr_len;
    let delta = (PRIVATE_CAP_SLOT_RVA as i64) - (next_rip as i64);
    (delta as i32).to_le_bytes()
}

const CLAMP_LOAD_1_NEW_DISP: [u8; 4] = disp32_to_private_slot(CLAMP_LOAD_1_RVA, 8);
const CLAMP_LOAD_2_NEW_DISP: [u8; 4] = disp32_to_private_slot(CLAMP_LOAD_2_RVA, 8);

/// Parses `LARP_SIM_STEP_CAP_MS`. Returns `None` when unset, `0`, `off`, or invalid.
/// Numeric values are clamped to `66.67..=250.0` ms.
pub fn parse_cap_ms(raw: Option<&str>) -> Option<f32> {
    let text = raw?.trim();
    if text.is_empty() || matches!(text.to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no") {
        return None;
    }
    let val = text.parse::<f32>().ok()?;
    if !val.is_finite() || val <= 0.0 {
        return None;
    }
    Some(val.clamp(MIN_CAP_MS, MAX_CAP_MS))
}

/// Checks build hash, image size, both simulation-step clamp loads, the stock
/// `1/15 s` constant, and the zero-initialized `.rdata` tail slot before patching.
///
/// # Safety
/// `[base, base + image_size)` must be the mapped title image before title code executes.
pub unsafe fn verify_build(hash: &str, base: usize, image_size: usize) -> Result<f32, &'static str> {
    if hash != IMAGE {
        return Err("executable hash does not match the verified Xbox Series build 1.0.2.1");
    }
    if image_size != EXPECTED_IMAGE_SIZE {
        return Err("image size does not match Xbox Series build 1.0.2.1 (0x0B06D000)");
    }
    let read = |rva: usize, len: usize| -> Result<&[u8], &'static str> {
        let end = rva.checked_add(len).ok_or("RVA overflow")?;
        if end > image_size {
            return Err("offset outside mapped image");
        }
        let ptr = base.checked_add(rva).ok_or("base address overflow")?;
        // SAFETY: range verified inside `[base, base + image_size)`.
        Ok(unsafe { std::slice::from_raw_parts(ptr as *const u8, len) })
    };
    if read(CLAMP_LOAD_1_RVA, 8)? != CLAMP_LOAD_1_STOCK {
        return Err("first simulation-step clamp load bytes do not match stock 1.0.2.1");
    }
    if read(CLAMP_LOAD_2_RVA, 8)? != CLAMP_LOAD_2_STOCK {
        return Err("second simulation-step clamp load bytes do not match stock 1.0.2.1");
    }
    if read(SHARED_CAP_RVA, 4)? != STOCK_CAP_BYTES {
        return Err("shared 1/15 s constant at 0x06159EC0 does not match stock 1.0.2.1");
    }
    if read(PRIVATE_CAP_SLOT_RVA, 4)? != [0u8; 4] {
        return Err(".rdata tail slot at 0x067E1DF0 is not zero-initialized");
    }
    Ok(f32::from_le_bytes(STOCK_CAP_BYTES))
}

/// Applies `LARP_SIM_STEP_CAP_MS` if set and all build checks pass.
///
/// # Safety
/// `[base, base + image_size)` must be the mapped, idle title image.
pub unsafe fn install_from_env(hash: &str, base: usize, image_size: usize) {
    let raw = std::env::var("LARP_SIM_STEP_CAP_MS").ok();
    let Some(target_ms) = parse_cap_ms(raw.as_deref()) else {
        return;
    };
    // SAFETY: delegated to caller.
    let old_sec = match unsafe { verify_build(hash, base, image_size) } {
        Ok(v) => v,
        Err(why) => {
            tracing::warn!(reason = why, "sim-step patch skipped; memory left untouched");
            return;
        }
    };
    let new_sec = target_ms / 1000.0;
    let new_bytes = new_sec.to_le_bytes();
    if new_bytes == STOCK_CAP_BYTES {
        tracing::info!(
            cap_ms = format_args!("{:.2}", target_ms),
            "sim-step patch matches stock 66.67 ms cap; skipping write"
        );
        return;
    }
    let (Some(slot_addr), Some(disp1_addr), Some(disp2_addr)) = (
        base.checked_add(PRIVATE_CAP_SLOT_RVA),
        base.checked_add(CLAMP_LOAD_1_RVA + 4),
        base.checked_add(CLAMP_LOAD_2_RVA + 4),
    ) else {
        tracing::warn!("sim-step patch skipped; base address overflow");
        return;
    };

    // SAFETY: image is mapped and idle; `larp_loader::patch` verifies old bytes
    // and handles `VirtualProtect` + `FlushInstructionCache`.
    if let Err(error) = unsafe { larp_loader::patch(slot_addr, &[0u8; 4], &new_bytes) } {
        tracing::warn!(%error, "sim-step patch failed writing private cap slot; memory left untouched");
        return;
    }
    if let Err(error) = unsafe { larp_loader::patch(disp1_addr, &CLAMP_LOAD_1_STOCK[4..8], &CLAMP_LOAD_1_NEW_DISP) } {
        let _ = unsafe { larp_loader::patch(slot_addr, &new_bytes, &[0u8; 4]) };
        tracing::warn!(%error, "sim-step patch failed redirecting clamp site 1; rolled back");
        return;
    }
    if let Err(error) = unsafe { larp_loader::patch(disp2_addr, &CLAMP_LOAD_2_STOCK[4..8], &CLAMP_LOAD_2_NEW_DISP) } {
        let _ = unsafe { larp_loader::patch(disp1_addr, &CLAMP_LOAD_1_NEW_DISP, &CLAMP_LOAD_1_STOCK[4..8]) };
        let _ = unsafe { larp_loader::patch(slot_addr, &new_bytes, &[0u8; 4]) };
        tracing::warn!(%error, "sim-step patch failed redirecting clamp site 2; rolled back");
        return;
    }

    tracing::info!(
        old_ms = format_args!("{:.2}", old_sec * 1000.0),
        new_ms = format_args!("{:.2}", target_ms),
        slot_rva = format_args!("0x{:08X}", PRIVATE_CAP_SLOT_RVA),
        "sim-step patch applied surgically (LARP_SIM_STEP_CAP_MS; shared 1/15 constant untouched)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_parsing_and_clamping() {
        assert_eq!(parse_cap_ms(None), None);
        assert_eq!(parse_cap_ms(Some("")), None);
        assert_eq!(parse_cap_ms(Some("   ")), None);
        assert_eq!(parse_cap_ms(Some("0")), None);
        assert_eq!(parse_cap_ms(Some("0.0")), None);
        assert_eq!(parse_cap_ms(Some("-0.0")), None);
        assert_eq!(parse_cap_ms(Some("off")), None);
        assert_eq!(parse_cap_ms(Some("OFF")), None);
        assert_eq!(parse_cap_ms(Some("False")), None);
        assert_eq!(parse_cap_ms(Some("NO")), None);
        assert_eq!(parse_cap_ms(Some("invalid")), None);
        assert_eq!(parse_cap_ms(Some("NaN")), None);
        assert_eq!(parse_cap_ms(Some("inf")), None);
        assert_eq!(parse_cap_ms(Some("-inf")), None);
        assert_eq!(parse_cap_ms(Some("-5")), None);
        assert_eq!(parse_cap_ms(Some("1")), Some(MIN_CAP_MS));
        assert_eq!(parse_cap_ms(Some("30")), Some(MIN_CAP_MS));
        assert_eq!(parse_cap_ms(Some("66.66")), Some(MIN_CAP_MS));
        assert_eq!(parse_cap_ms(Some("100.5")), Some(100.5));
        assert_eq!(parse_cap_ms(Some("150")), Some(150.0));
        assert_eq!(parse_cap_ms(Some(" 150 ")), Some(150.0));
        assert_eq!(parse_cap_ms(Some("250")), Some(MAX_CAP_MS));
        assert_eq!(parse_cap_ms(Some("500")), Some(MAX_CAP_MS));
        assert_eq!(parse_cap_ms(Some("1e10")), Some(MAX_CAP_MS));
    }

    #[test]
    fn displacement_math_targets_stock_and_private_slots() {
        let stock_disp1 = i32::from_le_bytes(CLAMP_LOAD_1_STOCK[4..8].try_into().unwrap());
        let stock_disp2 = i32::from_le_bytes(CLAMP_LOAD_2_STOCK[4..8].try_into().unwrap());
        assert_eq!((CLAMP_LOAD_1_RVA as i64) + 8 + (stock_disp1 as i64), SHARED_CAP_RVA as i64);
        assert_eq!((CLAMP_LOAD_2_RVA as i64) + 8 + (stock_disp2 as i64), SHARED_CAP_RVA as i64);

        let new_disp1 = i32::from_le_bytes(CLAMP_LOAD_1_NEW_DISP);
        let new_disp2 = i32::from_le_bytes(CLAMP_LOAD_2_NEW_DISP);
        assert_eq!((CLAMP_LOAD_1_RVA as i64) + 8 + (new_disp1 as i64), PRIVATE_CAP_SLOT_RVA as i64);
        assert_eq!((CLAMP_LOAD_2_RVA as i64) + 8 + (new_disp2 as i64), PRIVATE_CAP_SLOT_RVA as i64);
        assert_eq!(PRIVATE_CAP_SLOT_RVA % 4, 0);
        assert_eq!(f32::from_le_bytes(STOCK_CAP_BYTES), 1.0f32 / 15.0f32);
    }

    #[test]
    fn verify_build_rejects_wrong_hash_size_and_overflow() {
        let dummy = [0u8; 16];
        let wrong_hash = unsafe { verify_build(&IMAGE[1..], dummy.as_ptr() as usize, EXPECTED_IMAGE_SIZE) }.unwrap_err();
        assert!(wrong_hash.contains("hash"));

        let wrong_size = unsafe { verify_build(IMAGE, dummy.as_ptr() as usize, dummy.len()) }.unwrap_err();
        assert!(wrong_size.contains("0x0B06D000"));

        let overflow = unsafe { verify_build(IMAGE, usize::MAX - 8, EXPECTED_IMAGE_SIZE) }.unwrap_err();
        assert!(overflow.contains("overflow"));
    }
}
