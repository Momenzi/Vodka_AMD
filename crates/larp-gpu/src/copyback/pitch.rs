/// Computes adjusted `(row_pitch, slice_pitch)` for a title `LinearLayout`
/// reading directly from owned rows whose D3D12 `RowPitch`
/// exceeds the unpadded row width.
pub fn linear_layout_pitches(
    orig_pitch: u32,
    orig_rows: u32,
    block_pitch: u32,
    block_rows: u32,
) -> Option<(u32, u32)> {
    if block_pitch > orig_pitch && block_rows == orig_rows && block_rows > 0 {
        Some((block_pitch, block_pitch.checked_mul(block_rows)?))
    } else {
        None
    }
}
