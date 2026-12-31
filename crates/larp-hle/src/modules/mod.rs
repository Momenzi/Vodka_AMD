// VODKA Continued, 2026-12-28. Keep the Normal device enumerator separate from the shared mixer.
//! Implementations, one module per area of the console API.
//!
//! Adding an API: write an `extern "system"` function named exactly like
//! the import, then list it with `hle_export!` in the module's `module()`.
//! Run `larp census` over your titles to see what is still missing.
//!
//! Planned areas (driven by census results, not by completeness):
//! `file` (package paths), `thread` (TLS callbacks for title threads),
//! `xaudio2`, `xstore` stubs.

pub mod apu;
pub mod audio;
pub mod d3d12x;
pub mod display;
pub mod dsp;
pub mod dstorage;
pub mod files;
pub mod gameinput;
pub mod kernel;
pub mod lifecycle;
pub mod media;
pub mod net;
pub mod placement;
pub mod spatial;
mod spatial_core;
mod spatial_host;
pub mod speech;
pub mod storage;
pub mod waits;
pub mod xasync;
pub mod xg;
pub mod xgame;
pub mod xgameruntime;
pub mod xgamesave;
pub mod xgameui;
pub mod xmem;
pub mod xnetworking;
pub mod xpackage;
pub mod xstore;
pub mod xsystem;
pub mod xuser;

use crate::HleModule;
use crate::runtime::{self, title as service_title};
use kernel::GetUserDefaultLocaleName as package_language;
use larp_gpu::capture::photo::capture_png;

fn display_info(_: u32) -> Result<Option<[f32; 3]>, ()> {
    Ok(larp_gpu::hdr::title_display_info())
}

fn package_folder() -> Option<std::path::PathBuf> {
    let exe = runtime::main_image().and_then(runtime::image_path)?;
    Some(exe.parent()?.to_owned())
}

/// The store ids of add-ons the user owns on their console account
/// (`LARP_OWNED`: ids separated by commas, as the store names them, such as
/// `9PN4LLBR8RCH`, the Ultimate Edition Upgrade). Not set: none, as before.
/// Only durables named here get a valid licence; nothing is granted by
/// pattern or to every id asked.
fn owned_ids() -> &'static [String] {
    static OWNED: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    OWNED.get_or_init(|| {
        let ids: Vec<String> = std::env::var("LARP_OWNED")
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .collect();
        tracing::info!(owned = ?ids, "store: add-ons the user owns (LARP_OWNED)");
        ids
    })
}

pub(crate) fn all() -> Vec<HleModule> {
    vec![
        kernel::module(),
        xgameruntime::module(),
        gameinput::module(),
        d3d12x::module(),
        audio::module(),
        dsp::module(),
        xg::module(),
        apu::module(),
        media::module(),
        dstorage::module(),
        files::module(),
        lifecycle::module(),
        net::module(),
        placement::module(),
        spatial_host::module(),
        waits::module(),
        xmem::module(),
        xsystem::module(),
    ]
}
