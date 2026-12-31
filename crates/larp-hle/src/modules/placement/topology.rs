// VODKA Continued, 2026-12-29. Shared from Normal's placement.rs (Antigravity base ce75e9b6).
//! Translate the game's fourteen processor bits to physical cores in a single processor group.

/// Processors the console gives a title, numbered from 0.
pub(super) const CONSOLE_PROCESSORS: usize = 14;

/// Why the host has no core for each console processor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoCores {
    /// The host would not describe its cores.
    NotTold,
    /// Its processors are in more than one group: a thread's mask names
    /// processors of one group only.
    Groups,
    /// It has this many cores of its fastest kind, fewer than the console
    /// has processors.
    Few(usize),
}

/// The host's description of itself by `relation`
/// (`GetLogicalProcessorInformationEx`): of each entry, its bytes.
pub(super) fn described(
    relation: u32,
    describe: impl Fn(u32, *mut u8, *mut u32) -> i32,
) -> Option<Vec<Vec<u8>>> {
    let mut len = 0u32;
    describe(relation, std::ptr::null_mut(), &mut len);
    // (In 8-byte words: the entries hold 8-byte masks.)
    let mut words = vec![0u64; (len as usize).div_ceil(8)];
    if len == 0 || describe(relation, words.as_mut_ptr().cast(), &mut len) == 0 {
        return None;
    }
    if len as usize > words.len() * 8 {
        return None;
    }
    let bytes: Vec<u8> = words
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .take(len as usize)
        .collect();
    let mut entries = Vec::new();
    let mut at = 0;
    while at + 8 <= bytes.len() {
        let size = word(&bytes, at + 4, 4) as usize;
        if size < 8 || at + size > bytes.len() {
            return None;
        }
        if word(&bytes, at, 4) as u32 == relation {
            entries.push(bytes[at..at + size].to_vec());
        }
        at += size;
    }
    Some(entries)
}

/// The `n` bytes of `bytes` at `at` as a number.
pub(super) fn word(bytes: &[u8], at: usize, n: usize) -> u64 {
    bytes[at..at + n]
        .iter()
        .rev()
        .fold(0u64, |v, &b| v << 8 | u64::from(b))
}

/// The host's cores: of each, its efficiency class and its processors.
pub(super) fn classed_cores(entries: Vec<Vec<u8>>) -> Result<Vec<(u8, u64)>, NoCores> {
    /// A `SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX` of a core with one group:
    /// relationship and size, flags, efficiency class, 20 reserved bytes,
    /// the group count at 30, the group's mask at 32 and its number at 40.
    const ENTRY: usize = 48;
    let mut found = Vec::new();
    for entry in entries {
        if entry.len() < ENTRY {
            return Err(NoCores::NotTold);
        }
        if word(&entry, 30, 2) != 1 || word(&entry, 40, 2) != 0 {
            return Err(NoCores::Groups);
        }
        found.push((entry[9], word(&entry, 32, 8)));
    }
    Ok(found)
}

pub(super) fn host_cores(found: &[(u8, u64)]) -> Result<[u64; CONSOLE_PROCESSORS], NoCores> {
    // On a host with two kinds of core, the faster kind (the higher class).
    let fastest = found
        .iter()
        .map(|core| core.0)
        .max()
        .ok_or(NoCores::NotTold)?;
    let mut masks: Vec<u64> = found
        .iter()
        .filter(|core| core.0 == fastest && core.1 != 0)
        .map(|core| core.1)
        .collect();
    masks.sort_unstable_by_key(|mask| mask.trailing_zeros());
    if masks.len() < CONSOLE_PROCESSORS {
        return Err(NoCores::Few(masks.len()));
    }
    Ok(std::array::from_fn(|k| masks[k]))
}

/// How to handle an explicit console affinity request.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Placed {
    /// A mask of console processors: these host processors.
    Host(u64),
    /// A mask of console processors on a host with no core for each: the
    /// thread is not placed.
    Dropped,
    /// Not console processors (no processor, or one past the console's:
    /// the title's mask of "all", which it makes from the host's own
    /// count): to the host as it is.
    AsItIs,
}

pub(super) fn placed(
    mask: u64,
    cores: impl FnOnce() -> Option<[u64; CONSOLE_PROCESSORS]>,
) -> Placed {
    if mask == 0 || mask >> CONSOLE_PROCESSORS != 0 {
        return Placed::AsItIs;
    }
    match cores() {
        Some(cores) => Placed::Host(
            (0..CONSOLE_PROCESSORS)
                .filter(|k| mask >> k & 1 == 1)
                .fold(0, |host, k| host | cores[k]),
        ),
        None => Placed::Dropped,
    }
}

// Normal and Native use the same rules for explicit audio core choices.
// Adapted from skuzadev (db5079b1) and skuza-oss (66400015).
/// The processors under the largest L3 cache(s), restricted to the fastest core class.
///
/// On symmetric multi-CCD CPUs, equally sized L3 domains would otherwise be
/// unioned and disable `fast` placement. Pick the lowest-numbered domain only
/// when it can provide all console processors; otherwise preserve the union.
pub(super) fn largest_cache_mask(caches: &[(u64, u64)], fast: u64) -> u64 {
    let largest = caches
        .iter()
        .filter(|(_, mask)| *mask & fast != 0)
        .map(|(size, _)| *size)
        .max();
    let Some(largest) = largest else {
        return 0;
    };
    let mut masks: Vec<u64> = caches
        .iter()
        .filter(|(size, mask)| *size == largest && *mask & fast != 0)
        .map(|(_, mask)| *mask & fast)
        .collect();
    masks.sort_unstable();
    masks.dedup();
    masks.sort_unstable_by_key(|mask| mask.trailing_zeros());
    if masks.len() > 1
        && let Some(mask) = masks
            .iter()
            .copied()
            .find(|mask| mask.count_ones() >= CONSOLE_PROCESSORS as u32)
    {
        return mask;
    }
    masks.into_iter().fold(0, |all, mask| all | mask)
}

pub(super) fn fastest_mask(cores: &[(u8, u64)]) -> Option<u64> {
    let fastest = cores.iter().map(|core| core.0).max()?;
    Some(
        cores
            .iter()
            .filter(|core| core.0 == fastest)
            .fold(0, |all, core| all | core.1),
    )
}

/// The host's better cores, as a mask of their processors: of its cores of
/// the fastest class, those under the largest third-level cache where cache
/// sizes differ, or one sufficiently large domain when equal-sized L3 caches
/// span multiple CCDs; otherwise all of that class. `None` where the host
/// does not describe its cores or has several processor groups.
pub(super) fn better(
    cores: &[(u8, u64)],
    descriptions: Option<Vec<Vec<u8>>>,
) -> Option<(u64, u64)> {
    /// A cache's entry: its level at 8, its size at 12, its processors'
    /// mask at 40 and their group at 48.
    const ENTRY: usize = 56;
    let fast = fastest_mask(cores)?;
    // (size, the processors under it) of each third-level cache over them.
    let caches: Vec<(u64, u64)> = descriptions
        .unwrap_or_default()
        .iter()
        .filter(|entry| entry.len() >= ENTRY && entry[8] == 3 && word(entry, 48, 2) == 0)
        .map(|entry| (word(entry, 12, 4), word(entry, 40, 8)))
        .filter(|cache| cache.1 & fast != 0)
        .collect();
    let under = largest_cache_mask(&caches, fast);
    let preferred = if under & fast != 0 {
        under & fast
    } else {
        fast
    };
    // A second equal-class cache domain is not an efficiency core.
    Some((preferred, fast))
}

/// The thread placement requested by `LARP_CORES`.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Fast,
    Primary,
    Title,
    Free,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Placement {
    pub(super) bound: Option<usize>,
    pub(super) primary: Option<usize>,
    pub(super) physical: usize,
}

pub(super) fn select_cores(
    cores: &[(u8, u64)],
    allowed: u64,
    preferred: u64,
    fast: u64,
    mode: Mode,
) -> Placement {
    // A process may have only the second sibling, or only a different L3 domain.
    let mut frame = preferred & allowed;
    if frame == 0 {
        frame = fast & allowed;
    }
    if frame == 0 {
        frame = allowed;
    }
    let primary = cores.iter().fold(0, |all, &(_, siblings)| {
        let available = siblings & frame;
        all | (available & available.wrapping_neg())
    });
    let restrict = |mask: u64| (mask != 0 && mask != allowed).then_some(mask as usize);
    let bound = match mode {
        Mode::Fast => restrict(frame),
        Mode::Primary => restrict(primary).or_else(|| restrict(frame)),
        Mode::Title | Mode::Free => None,
    };
    Placement {
        bound,
        primary: restrict(primary),
        physical: primary.count_ones() as usize,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum AudioCores {
    Fast,
    Primary,
    All,
}

impl AudioCores {
    pub(super) fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("primary") => Self::Primary,
            Some("all") => Self::All,
            _ => Self::Fast,
        }
    }

    pub(super) fn get() -> Self {
        static POLICY: std::sync::OnceLock<AudioCores> = std::sync::OnceLock::new();
        *POLICY.get_or_init(|| Self::parse(std::env::var("LARP_AUDIO_CORES").ok().as_deref()))
    }

    pub(super) fn mask(self, selected: Placement) -> Option<usize> {
        match self {
            Self::Fast => selected.bound,
            Self::Primary => selected.primary.or(selected.bound),
            Self::All => None,
        }
    }

    pub(super) fn overrides_title(self, mode: Mode) -> bool {
        self == Self::Primary && mode != Mode::Title
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_bits_use_whole_fast_cores_in_processor_order() {
        let mut pairs: Vec<_> = (0..14).rev().map(|i| (4, 3u64 << (i * 2 + 2))).collect();
        pairs.push((0, 3));
        let cores = host_cores(&pairs).unwrap();
        for mask in 1..1u64 << CONSOLE_PROCESSORS {
            let mut expected = 0;
            for i in 0..14 {
                if mask & (1 << i) != 0 {
                    expected |= 3 << (i * 2 + 2);
                }
            }
            assert_eq!(placed(mask, || Some(cores)), Placed::Host(expected));
        }
        assert_eq!(host_cores(&pairs[1..]), Err(NoCores::Few(13)));
        assert_eq!(placed(1, || None), Placed::Dropped);
        for all in [0, 1 << 14, u64::MAX] {
            assert_eq!(placed(all, || panic!()), Placed::AsItIs);
        }
    }

    #[test]
    fn short_records_and_more_than_one_group_cannot_supply_a_console_map() {
        assert_eq!(classed_cores(vec![vec![0; 47]]), Err(NoCores::NotTold));
        let mut core = vec![0; 48];
        core[9] = 3;
        core[30] = 1;
        core[32] = 12;
        assert_eq!(classed_cores(vec![core.clone()]), Ok(vec![(3, 12)]));
        core[40] = 1;
        assert_eq!(classed_cores(vec![core.clone()]), Err(NoCores::Groups));
        core[40] = 0;
        core[30] = 2;
        assert_eq!(classed_cores(vec![core]), Err(NoCores::Groups));
    }
}
