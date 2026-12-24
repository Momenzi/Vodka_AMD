//! Pure-CPU surgical recompilation of hot Xbox title functions in native Rust.
//!
//! Ported from the clean-room pure-CPU subsystems of
//! `freaky-larp-group/freaky-larp` (`crates/larp-recomp`, GPL-3.0), omitting
//! GPU-coupled `tables`, `ring`, `render`, and `mem` modules so `VODKA`
//! v0.8.1's descriptor, constant-upload, and heap internals stay untouched.
//!
//! Controlled by `LARP_RECOMP` (or alias `VICTORY_RECOMP`):
//! - Unset / `0` / `off`: **disabled** (default)
//! - `1` / `on` / `all` / `true`: enables all 8 pure-CPU subsystems
//! - Comma-separated list: `sync`, `lookup`, `alloc`, `lod`, `spatial`, `core_rt` (`core`), `jobs`, `stream_gc` (`stream`)
//!
//! Per-subsystem overrides (`LARP_RECOMP_<NAME>` or `VICTORY_RECOMP_<NAME>`):
//! `SYNC`, `LOOKUP`, `ALLOC`, `LOD`, `SPATIAL`, `CORE_RT` (or `CORE`), `JOBS`, `STREAM_GC` (or `STREAM`).
//!
//! Every target verifies its exact expected prologue bytes before installing a
//! zero-clobber tail-jump detour. Mismatched builds are left completely untouched.

#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod alloc;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod core_rt;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod jobs;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod lod;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod lookup;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod spatial;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod stream_gc;
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod sync;

/// Placeholder kept for compatibility with the ported `sync.rs` module.
pub struct RecompStats;

/// Placeholder static referenced by `sync.rs`.
pub static STATS: RecompStats = RecompStats;

/// Outcome of verifying or replacing a single title function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecompStatus {
    /// Prologue matched and tail-jump detour installed (or verified).
    Done,
    /// Bytes at the target RVA did not match (different title build).
    Differs,
    /// Target outside the mapped image, out of `rel32` reach, or `VirtualProtect` failed.
    Failed(&'static str),
}

/// Which pure-CPU surgical recompilation subsystems are enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Config {
    pub sync: bool,
    pub lookup: bool,
    pub alloc: bool,
    pub lod: bool,
    pub spatial: bool,
    pub core_rt: bool,
    pub jobs: bool,
    pub stream_gc: bool,
}

impl Config {
    /// Returns `true` if any subsystem is enabled.
    pub fn any(self) -> bool {
        self.sync
            || self.lookup
            || self.alloc
            || self.lod
            || self.spatial
            || self.core_rt
            || self.jobs
            || self.stream_gc
    }

    /// Parses master and per-subsystem flag strings. Default is all `false` when unset.
    #[allow(clippy::too_many_arguments)]
    pub fn parse(
        master: Option<&str>,
        sync_env: Option<&str>,
        lookup_env: Option<&str>,
        alloc_env: Option<&str>,
        lod_env: Option<&str>,
        spatial_env: Option<&str>,
        core_env: Option<&str>,
        jobs_env: Option<&str>,
        stream_env: Option<&str>,
    ) -> Self {
        let mut cfg = Self::default();
        if let Some(spec) = master {
            for part in spec
                .split([',', ';', ' '])
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                match part.to_ascii_lowercase().as_str() {
                    "1" | "on" | "all" | "true" => {
                        cfg.sync = true;
                        cfg.lookup = true;
                        cfg.alloc = true;
                        cfg.lod = true;
                        cfg.spatial = true;
                        cfg.core_rt = true;
                        cfg.jobs = true;
                        cfg.stream_gc = true;
                    }
                    "0" | "off" | "false" | "none" => {
                        cfg = Self::default();
                    }
                    "sync" | "locks" => cfg.sync = true,
                    "lookup" | "hash" => cfg.lookup = true,
                    "alloc" | "lcm" => cfg.alloc = true,
                    "lod" => cfg.lod = true,
                    "spatial" | "cull" => cfg.spatial = true,
                    "core" | "core_rt" => cfg.core_rt = true,
                    "jobs" => cfg.jobs = true,
                    "stream" | "stream_gc" => cfg.stream_gc = true,
                    _ => {}
                }
            }
        }
        if let Some(v) = sync_env.and_then(parse_bool) {
            cfg.sync = v;
        }
        if let Some(v) = lookup_env.and_then(parse_bool) {
            cfg.lookup = v;
        }
        if let Some(v) = alloc_env.and_then(parse_bool) {
            cfg.alloc = v;
        }
        if let Some(v) = lod_env.and_then(parse_bool) {
            cfg.lod = v;
        }
        if let Some(v) = spatial_env.and_then(parse_bool) {
            cfg.spatial = v;
        }
        if let Some(v) = core_env.and_then(parse_bool) {
            cfg.core_rt = v;
        }
        if let Some(v) = jobs_env.and_then(parse_bool) {
            cfg.jobs = v;
        }
        if let Some(v) = stream_env.and_then(parse_bool) {
            cfg.stream_gc = v;
        }
        cfg
    }

    /// Reads `LARP_RECOMP` (or `VICTORY_RECOMP`) and per-subsystem overrides.
    /// Defaults to OFF when unset.
    pub fn from_env() -> Self {
        let get_first = |keys: &[&str]| keys.iter().find_map(|k| std::env::var(k).ok());
        Self::parse(
            get_first(&["LARP_RECOMP", "VICTORY_RECOMP"]).as_deref(),
            get_first(&["LARP_RECOMP_SYNC", "VICTORY_RECOMP_SYNC"]).as_deref(),
            get_first(&["LARP_RECOMP_LOOKUP", "VICTORY_RECOMP_LOOKUP"]).as_deref(),
            get_first(&["LARP_RECOMP_ALLOC", "VICTORY_RECOMP_ALLOC"]).as_deref(),
            get_first(&["LARP_RECOMP_LOD", "VICTORY_RECOMP_LOD"]).as_deref(),
            get_first(&["LARP_RECOMP_SPATIAL", "VICTORY_RECOMP_SPATIAL"]).as_deref(),
            get_first(&[
                "LARP_RECOMP_CORE_RT",
                "LARP_RECOMP_CORE",
                "VICTORY_RECOMP_CORE_RT",
                "VICTORY_RECOMP_CORE",
            ])
            .as_deref(),
            get_first(&["LARP_RECOMP_JOBS", "VICTORY_RECOMP_JOBS"]).as_deref(),
            get_first(&[
                "LARP_RECOMP_STREAM_GC",
                "LARP_RECOMP_STREAM",
                "VICTORY_RECOMP_STREAM_GC",
                "VICTORY_RECOMP_STREAM",
            ])
            .as_deref(),
        )
    }
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

/// Summary of how many functions each pure-CPU subsystem replaced.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Applied {
    pub sync_replaced: usize,
    pub lookup_replaced: usize,
    pub alloc_replaced: usize,
    pub lod_replaced: usize,
    pub spatial_replaced: usize,
    pub core_rt_replaced: usize,
    pub jobs_replaced: usize,
    pub stream_gc_replaced: usize,
}

impl Applied {
    pub fn total(self) -> usize {
        self.sync_replaced
            + self.lookup_replaced
            + self.alloc_replaced
            + self.lod_replaced
            + self.spatial_replaced
            + self.core_rt_replaced
            + self.jobs_replaced
            + self.stream_gc_replaced
    }
}

/// A title function target verified by prologue bytes before detouring.
pub struct FunctionTarget {
    pub name: &'static str,
    pub offset: usize,
    pub prologue: &'static [u8],
    pub replacement: usize,
}

/// Builds a 14-byte zero-clobber absolute tail jump (`jmp qword ptr [rip + 0]`).
pub fn tail_jump_stub(target: usize) -> [u8; 14] {
    let mut out = [0u8; 14];
    out[..6].copy_from_slice(&[0xff, 0x25, 0x00, 0x00, 0x00, 0x00]);
    out[6..14].copy_from_slice(&(target as u64).to_le_bytes());
    out
}

const STUBS_LEN: usize = 64 * 1024;
const TLS_LOAD_LEN: usize = 9;

fn is_tls_load(c: &[u8]) -> bool {
    if c.len() < TLS_LOAD_LEN {
        return false;
    }
    let rex = c[1];
    let reg = usize::from((c[3] >> 3) & 7) | if rex & 4 != 0 { 8 } else { 0 };
    c[0] == 0x65
        && (rex == 0x48 || rex == 0x4c)
        && c[2] == 0x8b
        && (c[3] & 0xc7) == 0x04
        && c[4] == 0x25
        && c[5..9] == [0x58, 0, 0, 0]
        && reg != 4
}

fn is_redirected_tls_load(c: &[u8]) -> bool {
    c.len() >= TLS_LOAD_LEN && c[0] == 0xe8 && c[5..9] == [0x0f, 0x1f, 0x40, 0x00]
}

fn same_code(live: &[u8], expected: &[u8]) -> bool {
    if live.len() != expected.len() {
        return false;
    }
    let mut i = 0;
    while i < expected.len() {
        if is_tls_load(&expected[i..])
            && (live[i..i + TLS_LOAD_LEN] == expected[i..i + TLS_LOAD_LEN]
                || is_redirected_tls_load(&live[i..]))
        {
            i += TLS_LOAD_LEN;
        } else if live[i] == expected[i] {
            i += 1;
        } else {
            return false;
        }
    }
    true
}

#[cfg(windows)]
fn encode_jmp_rel32(from: usize, to: usize) -> Option<[u8; 5]> {
    let next_ip = from.checked_add(5)?;
    let disp = (to as i128) - (next_ip as i128);
    let rel = i32::try_from(disp).ok()?;
    let mut out = [0xe9, 0, 0, 0, 0];
    out[1..5].copy_from_slice(&rel.to_le_bytes());
    Some(out)
}

#[cfg(windows)]
fn near_exec(near_addr: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc,
    };
    let step: usize = 64 * 1024;
    let base = near_addr & !(step - 1);
    let max_dist: usize = 0x7000_0000;
    for d in (step..=max_dist).step_by(step) {
        for cand in [base.checked_sub(d), base.checked_add(d)]
            .into_iter()
            .flatten()
        {
            if cand < 0x1_0000 {
                continue;
            }
            // SAFETY: requesting a fresh RWX page stub region near the image.
            let p = unsafe {
                VirtualAlloc(
                    cand as *const _,
                    STUBS_LEN,
                    MEM_RESERVE | MEM_COMMIT,
                    PAGE_EXECUTE_READWRITE,
                )
            };
            if !p.is_null() {
                return Some(p as usize);
            }
        }
    }
    None
}

#[cfg(windows)]
unsafe fn write_code_bytes(at: usize, bytes: &[u8]) -> Result<(), &'static str> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut old: u32 = 0;
    // SAFETY: caller guarantees `[at, at + bytes.len())` is mapped and idle.
    if unsafe { VirtualProtect(at as *const _, bytes.len(), PAGE_EXECUTE_READWRITE, &mut old) } == 0
    {
        return Err("VirtualProtect failed");
    }
    // SAFETY: page is writable before title threads start.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
        let _ = FlushInstructionCache(GetCurrentProcess(), at as *const _, bytes.len());
        let _ = VirtualProtect(at as *const _, bytes.len(), old, &mut old);
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) struct DetourPool {
    base: usize,
    used: usize,
}

#[cfg(windows)]
impl DetourPool {
    pub(crate) fn new(near_addr: usize) -> Option<Self> {
        Some(Self {
            base: near_exec(near_addr)?,
            used: 0,
        })
    }

    pub(crate) fn emit_tail_jump(&mut self, replacement: usize) -> Option<usize> {
        let stub = tail_jump_stub(replacement);
        let align_len = stub.len().next_multiple_of(16);
        if self.used + align_len > STUBS_LEN {
            return None;
        }
        let addr = self.base + self.used;
        // SAFETY: exclusively owned RWX stub buffer.
        unsafe {
            std::ptr::copy_nonoverlapping(stub.as_ptr(), addr as *mut u8, stub.len());
        }
        self.used += align_len;
        Some(addr)
    }
}

/// Verifies `target.prologue` at `base + target.offset` without modifying memory.
///
/// # Safety
/// The image of `size` bytes at `base` must be mapped and readable.
pub unsafe fn verify_target(base: usize, size: usize, target: &FunctionTarget) -> RecompStatus {
    if target.prologue.len() < 5 {
        return RecompStatus::Failed("prologue signature shorter than 5-byte jump");
    }
    if target
        .offset
        .checked_add(target.prologue.len())
        .is_none_or(|end| end > size)
    {
        return RecompStatus::Failed("target prologue extends past mapped image");
    }
    // SAFETY: range verified inside `[base, base + size)`.
    let live = unsafe {
        std::slice::from_raw_parts((base + target.offset) as *const u8, target.prologue.len())
    };
    if same_code(live, target.prologue) {
        RecompStatus::Done
    } else {
        RecompStatus::Differs
    }
}

#[cfg(windows)]
pub(crate) unsafe fn install_detour(
    base: usize,
    size: usize,
    pool: &mut DetourPool,
    target: &FunctionTarget,
) -> RecompStatus {
    // SAFETY: delegated to caller.
    let verified = unsafe { verify_target(base, size, target) };
    if verified != RecompStatus::Done {
        return verified;
    }
    let at = base + target.offset;
    let Some(stub_addr) = pool.emit_tail_jump(target.replacement) else {
        return RecompStatus::Failed("no room in detour pool");
    };
    let Some(jump) = encode_jmp_rel32(at, stub_addr) else {
        return RecompStatus::Failed("detour stub out of rel32 reach");
    };
    // SAFETY: verified >= 5 bytes inside mapped idle image.
    match unsafe { write_code_bytes(at, &jump) } {
        Ok(()) => RecompStatus::Done,
        Err(why) => RecompStatus::Failed(why),
    }
}

/// Executable BLAKE3 for the verified 1.0.2.1 layout.
pub const IMAGE_HASH: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// Reads `LARP_RECOMP` / `VICTORY_RECOMP` and installs enabled pure-CPU
/// subsystems into the mapped idle title image when `hash` matches build 1.0.2.1.
///
/// # Safety
/// `[base, base + size)` must be the mapped title image before any title thread executes.
#[cfg(windows)]
pub unsafe fn install_from_env(hash: &str, base: usize, size: usize) -> Applied {
    let cfg = Config::from_env();
    if !cfg.any() {
        tracing::info!("larp-recomp: disabled (set LARP_RECOMP=1 to enable pure-CPU detours)");
        return Applied::default();
    }
    if hash != IMAGE_HASH {
        tracing::warn!("larp-recomp: executable hash does not match verified 1.0.2.1; skipped");
        return Applied::default();
    }
    // SAFETY: delegated to caller.
    unsafe { apply_with_config(base, size, cfg) }
}

/// Applies the requested pure-CPU recompilation subsystems.
///
/// # Safety
/// `[base, base + size)` must be the mapped title image before any title thread executes.
#[cfg(windows)]
pub unsafe fn apply_with_config(base: usize, size: usize, cfg: Config) -> Applied {
    if !cfg.any() {
        tracing::info!("larp-recomp: disabled (set LARP_RECOMP=1 to enable pure-CPU detours)");
        return Applied::default();
    }
    let Some(mut pool) = DetourPool::new(base) else {
        tracing::warn!("larp-recomp: failed to allocate executable stub pool near title image");
        return Applied::default();
    };
    sync::init_base(base);
    alloc::init_base(base);
    let mut applied = Applied::default();
    if cfg.sync {
        applied.sync_replaced = unsafe { sync::apply(base, size, &mut pool) };
    }
    if cfg.lookup {
        applied.lookup_replaced = unsafe { lookup::apply(base, size, &mut pool) };
    }
    if cfg.alloc {
        applied.alloc_replaced = unsafe { alloc::apply(base, size, &mut pool) };
    }
    if cfg.lod {
        applied.lod_replaced = unsafe { lod::apply(base, size, &mut pool) };
    }
    if cfg.spatial {
        applied.spatial_replaced = unsafe { spatial::apply(base, size, &mut pool) };
    }
    if cfg.core_rt {
        applied.core_rt_replaced = unsafe { core_rt::apply(base, size, &mut pool) };
    }
    if cfg.jobs {
        applied.jobs_replaced = unsafe { jobs::apply(base, size, &mut pool) };
    }
    if cfg.stream_gc {
        applied.stream_gc_replaced = unsafe { stream_gc::apply(base, size, &mut pool) };
    }
    tracing::info!(
        total = applied.total(),
        sync = applied.sync_replaced,
        lookup = applied.lookup_replaced,
        alloc = applied.alloc_replaced,
        lod = applied.lod_replaced,
        spatial = applied.spatial_replaced,
        core_rt = applied.core_rt_replaced,
        jobs = applied.jobs_replaced,
        stream_gc = applied.stream_gc_replaced,
        "larp-recomp: pure-CPU surgical recompilation summary"
    );
    applied
}

#[cfg(not(windows))]
pub unsafe fn install_from_env(_hash: &str, _base: usize, _size: usize) -> Applied {
    Applied::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_off() {
        assert_eq!(
            Config::parse(None, None, None, None, None, None, None, None, None),
            Config::default()
        );
        assert!(!Config::default().any());
    }

    #[test]
    fn config_master_one_enables_all_pure_cpu_subsystems() {
        let cfg = Config::parse(Some("1"), None, None, None, None, None, None, None, None);
        assert!(cfg.sync);
        assert!(cfg.lookup);
        assert!(cfg.alloc);
        assert!(cfg.lod);
        assert!(cfg.spatial);
        assert!(cfg.core_rt);
        assert!(cfg.jobs);
        assert!(cfg.stream_gc);
        assert!(cfg.any());
    }

    #[test]
    fn config_master_zero_and_per_subsystem_overrides() {
        let cfg = Config::parse(
            Some("1"),
            Some("0"),
            None,
            Some("off"),
            None,
            None,
            Some("false"),
            None,
            Some("no"),
        );
        assert!(!cfg.sync);
        assert!(cfg.lookup);
        assert!(!cfg.alloc);
        assert!(cfg.lod);
        assert!(cfg.spatial);
        assert!(!cfg.core_rt);
        assert!(cfg.jobs);
        assert!(!cfg.stream_gc);

        let list = Config::parse(
            Some("sync,spatial,jobs"),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        assert!(list.sync && list.spatial && list.jobs);
        assert!(!list.lookup && !list.alloc && !list.lod && !list.core_rt && !list.stream_gc);
    }

    #[test]
    fn verify_target_handles_match_mismatch_and_bounds() {
        let buf = [0x48u8, 0x89, 0x5C, 0x24, 0x08, 0x90, 0x90, 0x90];
        let ok = FunctionTarget {
            name: "test_ok",
            offset: 0,
            prologue: &[0x48, 0x89, 0x5C, 0x24, 0x08],
            replacement: 0,
        };
        let bad = FunctionTarget {
            name: "test_bad",
            offset: 0,
            prologue: &[0x48, 0x89, 0x5C, 0x24, 0x10],
            replacement: 0,
        };
        let oob = FunctionTarget {
            name: "test_oob",
            offset: 5,
            prologue: &[0x90, 0x90, 0x90, 0x90, 0x90],
            replacement: 0,
        };
        let short = FunctionTarget {
            name: "test_short",
            offset: 0,
            prologue: &[0x90, 0x90, 0x90, 0x90],
            replacement: 0,
        };
        unsafe {
            assert_eq!(verify_target(buf.as_ptr() as usize, buf.len(), &ok), RecompStatus::Done);
            assert_eq!(verify_target(buf.as_ptr() as usize, buf.len(), &bad), RecompStatus::Differs);
            assert!(matches!(
                verify_target(buf.as_ptr() as usize, buf.len(), &oob),
                RecompStatus::Failed(_)
            ));
            assert!(matches!(
                verify_target(buf.as_ptr() as usize, buf.len(), &short),
                RecompStatus::Failed(_)
            ));
        }
    }

    #[test]
    fn config_edge_cases_invalid_and_separators() {
        let empty = Config::parse(Some("   "), None, None, None, None, None, None, None, None);
        assert!(!empty.any());

        let unknown = Config::parse(Some("bogus,unknown"), None, None, None, None, None, None, None, None);
        assert!(!unknown.any());

        let reset = Config::parse(Some("all,0"), None, None, None, None, None, None, None, None);
        assert!(!reset.any());

        let mixed = Config::parse(
            Some("0;SYNC core STREAM"),
            None,
            None,
            None,
            None,
            None,
            None,
            Some("invalid"),
            None,
        );
        assert!(mixed.sync && mixed.core_rt && mixed.stream_gc);
        assert!(!mixed.lookup && !mixed.alloc && !mixed.lod && !mixed.spatial && !mixed.jobs);

        let override_on = Config::parse(Some("off"), Some("YES"), None, None, None, None, None, None, None);
        assert!(override_on.sync);
        assert!(!override_on.lookup);
    }

    #[test]
    fn same_code_accepts_redirected_tls_load() {
        let expected = [0x65u8, 0x48, 0x8b, 0x04, 0x25, 0x58, 0x00, 0x00, 0x00, 0x48, 0x89];
        let redirected = [0xe8u8, 0x12, 0x34, 0x56, 0x78, 0x0f, 0x1f, 0x40, 0x00, 0x48, 0x89];
        let mismatched = [0xe8u8, 0x12, 0x34, 0x56, 0x78, 0x0f, 0x1f, 0x40, 0x00, 0x90, 0x89];
        assert!(same_code(&expected, &expected));
        assert!(same_code(&redirected, &expected));
        assert!(!same_code(&mismatched, &expected));
    }

    #[test]
    fn tail_jump_stub_encodes_rip_relative_indirect_jump() {
        let stub = tail_jump_stub(0x1122_3344_5566_7788);
        assert_eq!(&stub[..6], &[0xff, 0x25, 0x00, 0x00, 0x00, 0x00]);
        assert_eq!(u64::from_le_bytes(stub[6..14].try_into().unwrap()), 0x1122_3344_5566_7788);
    }

    #[cfg(windows)]
    #[test]
    fn encode_jmp_rel32_handles_bounds_and_overflow() {
        assert_eq!(encode_jmp_rel32(0x1000, 0x1005), Some([0xe9, 0, 0, 0, 0]));
        assert_eq!(encode_jmp_rel32(usize::MAX, 0x1000), None);
        assert_eq!(encode_jmp_rel32(0x1000, 0x1000 + 0x9000_0000), None);
    }
}
