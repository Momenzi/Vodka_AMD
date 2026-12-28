//! Issue #2806: the shadow-mask atlas of the constant-cost local shadows is
//! written and read as `round(63 sqrt(v)) << 2 | min(class, 3)` by every
//! program of it, so that the tiled lighting's byte / 255 reads the
//! visibility. The translated writers' rules store the value above the class,
//! and no replacement of the atlas keeps the console's `class << 6 | value`.
//!
//! Here, not in `src/`: `emit/by_hash.rs` is among `larp_shader::sources`, and
//! a test added to it would change the key of every kept translation. The rules
//! are read from the text of `emit/by_hash/code.rs`, whose table is the
//! crate's own.

use std::path::Path;

/// The words of every rule of `code.rs` whose `fnv` is `fnv`, in table order.
fn rule_words(fnv: &str) -> Vec<u32> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/emit/by_hash/code.rs");
    let text = std::fs::read_to_string(path).unwrap();
    let mut words = Vec::new();
    for rule in text.split("Code {").skip(1) {
        if !rule.contains(&format!("fnv: {fnv},")) {
            continue;
        }
        let list = rule.split("words: &[").nth(1).unwrap();
        // Up to the list's `]`, past the comments (which name registers as `s[36:37]`).
        for line in list.lines().map(|l| l.split("//").next().unwrap().trim()) {
            let (line, end) = match line.split_once(']') {
                Some((line, _)) => (line, true),
                None => (line, false),
            };
            for word in line.split(',').map(str::trim).filter(|w| !w.is_empty()) {
                let hex = word.trim_start_matches("0x").replace('_', "");
                words.push(u32::from_str_radix(&hex, 16).unwrap());
            }
            if end {
                break;
            }
        }
    }
    assert!(!words.is_empty(), "no rule with fnv {fnv}");
    words
}

/// `words` in SP3 syntax.
fn text(words: &[u32]) -> Vec<String> {
    let mut bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    bytes.extend(0xBF81_0000u32.to_le_bytes()); // s_endpgm, so the decoder ends there
    let insts = larp_shader::gfx10::decode(&bytes).unwrap();
    insts[..insts.len() - 1]
        .iter()
        .map(|i| i.text(false))
        .collect()
}

#[test]
fn translated_writers_keep_the_visibility_in_the_high_bits() {
    // e6ac855a4cddb16d (ScreenSpaceOnlyCheckerboard) shifts the value it
    // stores with class 0 and puts the value above the class in the one it
    // encodes.
    assert_eq!(
        text(&rule_words("0x342a_9848_c7dc_1377")),
        [
            "s_and_b32 s39, s80, exec_lo",
            "s_mov_b32 s36, exec_lo",
            "v_fma_f32 v9, lit(0x427c0000), v9, 0.5",
            "v_cvt_u32_f32 v5, v9",
            "v_lshlrev_b32 v5, 2, v5",
            "v_lshl_or_b32 v6, v6, 2, v7",
        ]
    );
    // The Checkerboard rule merges two `s_and_b32`: the title's words it
    // replaces decode as s0 = s80 & exec_lo, s36 = exec_lo, s39 = exec_lo & s0,
    // so s39 (and SCC, s39 != 0) is s80 & exec_lo, what the merged one computes.
    assert_eq!(
        text(&[0x8700_7E50, 0xBEA4_037E, 0x8727_007E]),
        [
            "s_and_b32 s0, s80, exec_lo",
            "s_mov_b32 s36, exec_lo",
            "s_and_b32 s39, exec_lo, s0",
        ]
    );
    // eb9a057a81d18c42 (ScreenSpaceOnlyFullRes) shifts the value it stores
    // with class 0, with the exec save it drops read from the one it keeps.
    assert_eq!(
        text(&rule_words("0x40c3_10aa_bce1_82f4")),
        [
            "s_mov_b64 s[36:37], exec",
            "v_fma_f32 v5, lit(0x427c0000), v5, 0.5",
            "v_cvt_u32_f32 v5, v5",
            "v_lshlrev_b32 v5, 2, v5",
            "s_mov_b64 exec, s[36:37]",
        ]
    );
}

#[test]
fn replacements_keep_the_visibility_in_the_high_bits() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
    if !dir.is_dir() {
        // vodka-rdna keeps no replacement shader sources (they come from VODKA's release).
        return;
    }
    for hash in [
        "96ccb14ef981fd85",
        "0e64f14fae060d04",
        "002e93a6cc2aa355",
        "07c93bfb77fecebb",
        "dbdbf36298727135",
        "b1eb5db361c10621",
        "c07823591d4c66c0",
    ] {
        let text = std::fs::read_to_string(dir.join(format!("{hash}.compute.hlsl"))).unwrap();
        let code: Vec<&str> = text
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect();
        let stores = code.iter().filter(|l| l.contains("mad(63.0f")).count();
        let ours = code
            .iter()
            .filter(|l| l.contains("mad(63.0f") && l.contains("<< 2u) |"))
            .count();
        assert!(
            stores > 0 && stores == ours,
            "{hash}: {ours} of {stores} stores ours"
        );
        let class_at_6 = code.iter().any(|l| l.contains(">> 6u) & 3u"));
        assert!(!class_at_6, "{hash} reads the class at bit 6");
    }
}

/// Full has one table entry for 64 pixels. Two individually constant
/// halves (top dark, bottom lit) must request a varying atlas tile.
#[test]
fn full_shadow_tile_combines_both_waves_before_allocating() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
    if !dir.is_dir() {
        return; // vodka-rdna uses the release pack.
    }
    let src = std::fs::read_to_string(dir.join("07c93bfb77fecebb.compute.hlsl")).unwrap();
    assert!(src.contains("[WaveSize(32)]") && src.contains("[numthreads(64, 1, 1)]"));
    assert!(src.contains("shadow_tile_any(_150 >> 5u, _13667 == 4294967295u)"));
    assert!(src.contains("return (shadowVotes[0] | shadowVotes[1]) != 0u;"));
    assert_eq!(src.matches("heap_rwtex2d_float(_13697)").count(), 1);
    assert!(src.contains("uint tileFlags = (_315 & 16u) | (_13684 ? 2u : 0u);"));
    assert!(src.contains("tileFlags |= 1u;"));
    assert!(src.contains("heap_rwtex2d_float(_13697)[uint2(_274, _275)] = asfloat(tileFlags);"));
    let (_, after_write) = src.split_once("shadowHalves[halfIndex] = part;").unwrap();
    let (sync, reduction) = after_write
        .split_once("ShadowTileStats a = shadowHalves[0], b = shadowHalves[1]")
        .unwrap();
    assert!(sync.contains("GroupMemoryBarrierWithGroupSync();"));
    for field in ["visibilityRange", "classRange"] {
        assert!(reduction.contains(&format!("min(a.{field}.x, b.{field}.x)")));
        assert!(reduction.contains(&format!("max(a.{field}.y, b.{field}.y)")));
        assert!(reduction.contains(&format!("tile.{field}.x == tile.{field}.y")));
    }
    assert!(reduction.contains("tile.moments = a.moments + b.moments;"));
    assert!(reduction.contains("tile.nearest = min(a.nearest, b.nearest);"));
    let (_, decision) = reduction
        .split_once("shadow_tile_stats(_150 >> 5u, _14790, _14767, _14769, distanceRatio)")
        .unwrap();
    let (stats, _) = decision.split_once("if (_14804 ? (_14818 || _14946) : _14946)").unwrap();
    assert!(stats.contains("float _14820 = tile.moments.x;"));
    assert!(stats.contains("float _14821 = tile.moments.y;"));
    assert!(!stats.contains("WaveActiveSum("));
}

/// DXC can sink a second ballot into each arm of the allocating branch, losing
/// the leader's bit from the other lanes' prefix counts (larpcity/larp #3958).
#[test]
fn local_shadow_allocations_reuse_the_ballot_that_reserved_the_slots() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
    if !dir.is_dir() {
        return; // vodka-rdna uses the release pack.
    }
    // (predicate, ballot before the atomic, mask used for the prefix) for
    // the atlas allocation and then for the 12-byte denoiser records.
    for (hash, sites) in [
        ("002e93a6cc2aa355", [(17684, 17685, 17706), (17749, 17750, 17769)]),
        ("0e64f14fae060d04", [(19378, 19379, 19400), (19446, 19447, 19466)]),
        ("96ccb14ef981fd85", [(22448, 22449, 22470), (22516, 22517, 22536)]),
        ("dbdbf36298727135", [(33430, 33431, 33460), (33514, 33515, 33546)]),
    ] {
        let text = std::fs::read_to_string(dir.join(format!("{hash}.compute.hlsl"))).unwrap();
        for (predicate, mask, prefix) in sites {
            let ballot = format!("WaveActiveBallot(_{predicate})");
            assert_eq!(text.matches(&ballot).count(), 1, "{hash}: {ballot}");
            let take = format!("uint4 _{mask} = {ballot};");
            let reuse = format!("uint4 _{prefix} = _{mask};");
            let branch = text
                .split_once(&take)
                .and_then(|(_, tail)| tail.split_once(&reuse))
                .unwrap_or_else(|| panic!("{hash}: expected {take} before {reuse}"))
                .0;
            assert!(branch.contains(".InterlockedAdd("), "{hash}: {ballot}");
        }
    }
}

#[test]
fn shadow_candidates_keep_shifted_vector_loads_and_validate_rays_before_tracing() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
    if !dir.is_dir() {
        return;
    }
    let text = std::fs::read_to_string(dir.join("trace_shadow_rays.hlsli")).unwrap();
    for (load, count) in [
        ("records.Load2(shadow_rays_shift_off(records_shift,", 1),
        ("records.Load4(shadow_rays_shift_off(records_shift,", 1),
        ("palette.Load3(shadow_rays_shift_off(palette_shift,", 2),
        ("buf_11832.Load2(shift_11832)", 1),
        ("buf_11832.Load2(shadow_rays_shift_off(shift_11832,", 1),
        ("buf_11938.Load2(shadow_rays_shift_off(shift_11938,", 6),
    ] {
        assert_eq!(text.matches(load).count(), count, "{load}");
    }
    for slot in ["_11832", "_11938"] {
        assert!(text.contains(&format!("ResourceDescriptorHeap[NonUniformResourceIndex({slot})]")));
    }
    let (before, _) = text.split_once("q.TraceRayInline(").unwrap();
    let (_, guard) = before.split_once("float t0 = max(tmin, 0.0f);").unwrap();
    assert!(guard.contains("!(t0 < tmax) || isnan(tmin) || any(isnan(origin)) || any(isnan(direction))"));
    assert!(guard.contains("return h;"));
    assert!(guard.contains("RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES"));
    assert!(guard.contains("RayDesc ray = { origin, t0, direction, tmax };"));
}

#[test]
fn local_shadow_tiles_read_the_entry_from_their_own_writer() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
    if !dir.is_dir() {
        return;
    }
    let helper = std::fs::read_to_string(dir.join("trace_shadow_rays.hlsli")).unwrap();
    assert!(helper.contains("WaveActiveBallot(true).x & (1u << leader)"));
    assert!(helper.contains("WaveReadLaneAt(entry, live ? leader : WaveGetLaneIndex())"));
    assert!(helper.contains("return live ? value : 0u;"));

    // Reconstruct the existing writer predicates from the lane swizzles.
    // Quarter interleaves its two tiles in rows 0,2 and 1,3. Eighth has
    // four independent rows. Each must read its own slot even if an earlier
    // row got a constant visibility instead of an allocation.
    for (hash, tiles, source, value, old) in [
        ("002e93a6cc2aa355", 1, "0u", "_17861", "_79[512u]"),
        ("dbdbf36298727135", 1, "0u", "_33649", "_77[512u]"),
        ("0e64f14fae060d04", 2, "_261 << 3u", "_19544", "_91[_19578]"),
        ("96ccb14ef981fd85", 4, "_237 << 3u", "_22614", "_92[_22651]"),
    ] {
        let text = std::fs::read_to_string(dir.join(format!("{hash}.compute.hlsl"))).unwrap();
        assert!(text.contains("[WaveSize(32)]") && text.contains("[numthreads(32, 1, 1)]"));
        let (_, tail) = text.split_once(&format!("tile_entry = {value};")).unwrap();
        let call = format!("uint atlas_entry = shadow_rays_tile_entry(tile_entry, {source});");
        let (_, stores) = tail.split_once(&call).unwrap();
        assert!(stores.contains("255u < atlas_entry") && stores.contains("4294967040u + atlas_entry"));
        assert!(!text.contains(old), "{hash}");

        let mut writers = vec![vec![]; tiles];
        for lane in 0..32 {
            let x = lane % 8;
            let y = lane / 8;
            let col = (((y << 2) & 4) | (x & 1)) + ((x >> 1) & 2);
            let row = (x >> 1) & 1;
            let (tile, writes) = match tiles {
                1 => (0, ((lane / 4) << 2) + (lane % 4) == 0),
                2 => (col >> 2, ((col & 3) | (((y & 2) | row) << 2)) == 0),
                _ => ((col >> 2) + (y & 2), ((col & 3) | (row << 2)) == 0),
            };
            if writes {
                writers[tile].push(lane);
            }
        }
        for (tile, lanes) in writers.iter().enumerate() {
            assert_eq!(lanes, &[tile << 3], "{hash} tile {tile}");
        }
    }
}

/// `lit_byte` of `shadow_atlas_byte.hlsli`.
fn lit_byte(p: u32) -> u32 {
    const ONE: u32 = 63 * 63;
    let (q, k) = (p >> 2 & 63, p & 3);
    let n = q * q * 255;
    match k {
        0 => 4 * ((n + ONE) / (4 * ONE)).min(63) + 1,
        1 if n >= 7 * ONE => 8 * ((n + ONE) / (8 * ONE)).min(31) + 3,
        _ if q == 63 => 255,
        _ => 2 * ((n + ONE) / (2 * ONE)),
    }
}

/// `packed_byte` of `shadow_atlas_byte.hlsli`.
fn packed_byte(b: u32) -> u32 {
    let young = b & 1 != 0 && b != 255;
    let k = match b {
        _ if !young => 3,
        _ if b & 3 == 1 => 0,
        _ => 1,
    };
    let q = match b {
        1 => 0,
        _ if young && b >= 247 => 63,
        _ => (63.0 * (b as f32 / 255.0).sqrt() + 0.5) as u32,
    };
    q << 2 | k
}

/// The lighting reads byte / 255: it gets the visibility itself, and a settled dark pixel is 0 as a
/// tile without an atlas place is. The history keeps the value and the class.
#[test]
fn the_lighting_byte_is_linear_and_keeps_the_history() {
    let (lit, back) = ([0.008, 0.016, 0.004, 0.004], [0.014, 0.032, 0.007, 0.007]);
    let visibility = |p: u32| ((p >> 2) as f32 / 63.0).powi(2);
    for p in 0..256u32 {
        let (k, v, b) = ((p & 3) as usize, visibility(p), lit_byte(p));
        assert!(b < 256 && (b as f32 / 255.0 - v).abs() < lit[k], "{p}: {b}");
        let again = packed_byte(b);
        assert!((visibility(again) - v).abs() < back[k], "{p}: {again}");
        // The tracers count class 2 as 3. A nearly dark class 1 has no byte of its own.
        let class = match k {
            0 => 0,
            1 if v * 255.0 >= 7.0 => 1,
            _ => 3,
        };
        assert_eq!(again & 3, class, "{p}");
    }
    assert_eq!([0, 1, 2, 3].map(lit_byte), [1, 0, 0, 0]);
    assert_eq!([252, 253, 254, 255].map(lit_byte), [253, 251, 255, 255]);
}

/// One program left on the packed byte would light the tiles of the others wrong.
#[test]
fn replacements_give_the_lighting_its_own_byte() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
    if !dir.is_dir() {
        return; // vodka-rdna uses the release pack.
    }
    // (program, stores in the lighting's atlas, reads of the history)
    for (hash, stores, reads) in [
        ("96ccb14ef981fd85", 4, 8),
        ("0e64f14fae060d04", 4, 4),
        ("002e93a6cc2aa355", 2, 2),
        ("dbdbf36298727135", 2, 2),
        ("07c93bfb77fecebb", 1, 1),
        ("b1eb5db361c10621", 2, 0),
        ("c07823591d4c66c0", 2, 0),
    ] {
        let text = std::fs::read_to_string(dir.join(format!("{hash}.compute.hlsl"))).unwrap();
        let count = |word: &str| {
            text.lines().filter(|l| !l.trim_start().starts_with("//")).filter(|l| l.contains(word)).count()
        };
        assert_eq!((count("lit_byte("), count("packed_byte(")), (stores, reads), "{hash}");
    }
}
