//! Environment-variable feature flags for GPU CPU-overhead optimizations.
//! Every optimization defaults to ON; set `<FLAG>` to an off word of
//! `larp_core::switch` to disable it for A/B testing without rebuilding.

use std::sync::OnceLock;

/// Read and log once inside the caller's process-wide initializer.
pub(crate) fn env_default_on(var: &str, label: &str) -> bool {
    let on = crate::enabled_by_default(var);
    tracing::info!(on, "perf: {label} ({var})");
    on
}

#[inline]
pub(crate) fn env_bool(cell: &OnceLock<bool>, var: &str, label: &str) -> bool {
    *cell.get_or_init(|| env_default_on(var, label))
}

/// Texture events' upload arenas (`crate::texevents`): one thread makes the
/// next arena while the others wait for it, arenas made and not needed are
/// kept as spares, and the next is made in the background while the current
/// one is in use (`LARP_UPLOAD_ARENA_SHARED`, default on). Off: every
/// thread short of room makes an arena of its own and all but one are let go.
#[inline]
pub(crate) fn upload_arena_shared() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_UPLOAD_ARENA_SHARED", "shared texture upload arenas")
}

/// Heaps of placed buffers (`crate::heaps`): one thread at a time makes a
/// heap of a kind and the others short of room wait for it; upload heaps are
/// made ahead in the background when their room runs low
/// (`LARP_HEAP_GROW_ONE`, default on).
#[inline]
pub(crate) fn heap_grow_one() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "LARP_HEAP_GROW_ONE",
        "one heap creation per kind at a time, upload heaps ahead",
    )
}

/// Read-only title textures committed not resident and made resident by the
/// paging queue, the host queues waiting for it (`crate::residency`,
/// `LARP_ASYNC_RESIDENT`, default on).
#[inline]
pub(crate) fn async_resident() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_ASYNC_RESIDENT", "asynchronous residency of new read-only textures")
}

/// Refill spares in the background once a quarter of the arena is used.
#[inline]
pub(crate) fn upload_arena_ahead() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_UPLOAD_ARENA_AHEAD", "background texture upload arena refill")
}

/// Retain bounded upload capacity across bursts, subject to memory pressure.
#[inline]
pub(crate) fn upload_heap_retain() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_UPLOAD_HEAP_RETAIN", "bounded upload heap reserve")
}

/// Exercise the real cached switches in fresh processes. Remove inherited
/// overrides, then disable one switch at a time to catch crossed wires.
#[cfg(test)]
pub(crate) fn check_default_on<const N: usize>(test: &str, names: [&str; N], read: impl FnOnce() -> [bool; N]) {
    for name in names {
        for value in [None, Some("0"), Some("off"), Some("false"), Some("no"), Some(" OFF ")] {
            if !crate::descriptor::stage::run_isolated_with(test, |cmd| {
                for key in names {
                    cmd.env_remove(key);
                }
                if let Some(value) = value {
                    cmd.env(name, value);
                }
            }) {
                // In the child every switch is either unset or explicitly off.
                assert_eq!(read(), names.map(|key| std::env::var_os(key).is_none()), "{names:?}");
                return;
            }
        }
    }
}
