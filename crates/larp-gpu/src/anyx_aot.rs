//! Opt-in `RUNTIME_ONLY` Phase 1 + Layer B AOT loader (`ANYX_AOT_DIR`) for
//! `G:\AnyX\test_runtime\anyx-vodka.exe`.
//!
//! - **Layer A (`aot_dxil/`)**: Driver-independent signed SM 6.6 DXIL + full
//!   `HostShader` bindings.
//! - **Layer B (`aot_pso/.../blobs.anyxpso`)**: Packed AMD D3D12 cached PSO
//!   reference tokens (`GetCachedBlob`), strictly gated on exact live
//!   `(vendor_id, device_id, amdxc64.dll UMD version)` match, with an automatic
//!   session circuit breaker after 16 consecutive driver rejections (e.g. if
//!   `%LocalAppData%\AMD\DxCache` was cleared). Any mismatch or circuit-breaker
//!   trip disables Layer B cleanly while keeping Layer A DXIL 100% active.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use anyx_common::keys::{AotMode, LayerAKey};
use anyx_common::policy::{HostAdapterInfo, Rdna2Policy, probe_host_adapter};
use anyx_common::pso_blobs::{PSO_BLOBS_FILENAME, PsoBlobPackReader, parse_hex_16};
use anyx_common::store::{AotStore, DxilSourceKind};
use larp_shader::emit::{self, HostShader};

pub const ENV_ANYX_AOT_DIR: &str = "ANYX_AOT_DIR";

/// Conservative empirical averages used only for summary telemetry.
const EST_TRANSLATE_US_PER_SHADER: u64 = 12_000;
const EST_PSO_COMPILE_US_PER_PIPELINE: u64 = 15_000;

/// Consecutive D3D12 driver rejections before tripping the Layer B circuit breaker.
pub const CONSECUTIVE_REJECT_THRESHOLD: u64 = 16;

struct IndexedEntry {
    key: LayerAKey,
    replaced: bool,
}

struct PsoBlobLayer {
    reader: PsoBlobPackReader,
    hits: AtomicU64,
    skipped: AtomicU64,
    misses: AtomicU64,
    driver_rejected: AtomicU64,
    consecutive_rejected: AtomicU64,
    load_us: AtomicU64,
    disabled: AtomicBool,
    logged_bucket: AtomicU64,
    /// Individual keys rejected by D3D12 this session so subsequent lookups
    /// fall straight through to local disk.
    rejected_keys: RwLock<HashSet<[u8; 16]>>,
}

impl PsoBlobLayer {
    fn new(reader: PsoBlobPackReader) -> Self {
        Self {
            reader,
            hits: AtomicU64::new(0),
            skipped: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            driver_rejected: AtomicU64::new(0),
            consecutive_rejected: AtomicU64::new(0),
            load_us: AtomicU64::new(0),
            disabled: AtomicBool::new(false),
            logged_bucket: AtomicU64::new(0),
            rejected_keys: RwLock::new(HashSet::new()),
        }
    }

    fn is_disabled(&self) -> bool {
        self.disabled.load(Ordering::Acquire)
    }

    fn is_key_rejected(&self, key: &[u8; 16]) -> bool {
        self.rejected_keys
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(key)
    }

    fn record_accepted(&self, elapsed_us: u64) {
        self.consecutive_rejected.store(0, Ordering::Relaxed);
        self.load_us.fetch_add(elapsed_us, Ordering::Relaxed);
        self.hits.fetch_add(1, Ordering::Relaxed);
        self.maybe_log_summary();
    }

    /// Records a driver rejection for a Layer B blob. Returns `true` on the
    /// exact call that trips the session circuit breaker.
    fn record_rejected(&self, name: &str) -> bool {
        if let Some(key) = parse_hex_16(name) {
            self.rejected_keys
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key);
        }
        self.driver_rejected.fetch_add(1, Ordering::Relaxed);
        let streak = self.consecutive_rejected.fetch_add(1, Ordering::AcqRel) + 1;
        let tripped = streak > CONSECUTIVE_REJECT_THRESHOLD
            && !self.disabled.swap(true, Ordering::AcqRel);
        self.maybe_log_summary();
        tripped
    }

    fn maybe_log_summary(&self) {
        let hits = self.hits.load(Ordering::Relaxed);
        let skipped = self.skipped.load(Ordering::Relaxed);
        let misses = self.misses.load(Ordering::Relaxed);
        let rejected = self.driver_rejected.load(Ordering::Relaxed);
        let total = hits + misses + rejected;
        let bucket = if total == 1 {
            1
        } else if total == 64 {
            2
        } else if total == 256 {
            3
        } else if total >= 1000 && total.is_multiple_of(1000) {
            3 + (total / 1000)
        } else {
            return;
        };
        let prev = self.logged_bucket.swap(bucket, Ordering::Relaxed);
        if prev >= bucket {
            return;
        }
        let load_us = self.load_us.load(Ordering::Relaxed);
        let saved_us = hits
            .saturating_mul(EST_PSO_COMPILE_US_PER_PIPELINE)
            .saturating_sub(load_us);
        tracing::info!(
            hits,
            skipped_via_aot = skipped,
            misses,
            driver_rejected = rejected,
            disabled = self.is_disabled(),
            ms_saved = format_args!("{:.1}", saved_us as f64 / 1000.0),
            "anyx-aot: pso-blob summary"
        );
    }
}

struct AotState {
    store: AotStore,
    /// Map `(shader_hash_16hex, quad_masked)` -> Layer A key.
    index: HashMap<(String, bool), IndexedEntry>,
    hits: AtomicU64,
    misses: AtomicU64,
    replaced: AtomicU64,
    load_us: AtomicU64,
    logged_bucket: AtomicU64,
    /// Optional Layer B packed PSO blobs (disabled independently of Layer A on
    /// driver/device mismatch or circuit breaker trip).
    layer_b: Option<PsoBlobLayer>,
}

static STATE: OnceLock<Option<AotState>> = OnceLock::new();

fn open_matching_layer_b(
    store: &AotStore,
    adapter: &HostAdapterInfo,
) -> Option<PsoBlobPackReader> {
    // Prefer an exact pack directory match (full first, then drawn).
    for mode in [AotMode::Full, AotMode::Drawn] {
        let candidate = store
            .pso_pack_dir(
                adapter.vendor_id,
                adapter.device_id,
                &adapter.driver_version,
                mode,
            )
            .join(PSO_BLOBS_FILENAME);
        if candidate.is_file() {
            match PsoBlobPackReader::open(&candidate, false) {
                Ok(reader)
                    if reader.matches_hardware(
                        adapter.vendor_id,
                        adapter.device_id,
                        &adapter.driver_version,
                    ) =>
                {
                    tracing::info!(
                        path = %candidate.display(),
                        blobs = reader.len(),
                        vendor = format_args!("{:#06x}", adapter.vendor_id),
                        device = format_args!("{:#06x}", adapter.device_id),
                        driver = %adapter.driver_version,
                        "anyx-aot: loaded Layer B packed PSO blobs (blobs.anyxpso)"
                    );
                    return Some(reader);
                }
                Ok(reader) => {
                    let h = reader.header();
                    tracing::info!(
                        pack_vendor = format_args!("{:#06x}", h.vendor_id),
                        pack_device = format_args!("{:#06x}", h.device_id),
                        pack_driver = %h.driver_version,
                        live_vendor = format_args!("{:#06x}", adapter.vendor_id),
                        live_device = format_args!("{:#06x}", adapter.device_id),
                        live_driver = %adapter.driver_version,
                        "anyx-aot: Layer B blobs.anyxpso disabled (hardware/driver header mismatch); Layer A DXIL remains active"
                    );
                    return None;
                }
                Err(e) => {
                    tracing::warn!(
                        path = %candidate.display(),
                        error = %e,
                        "anyx-aot: Layer B blobs.anyxpso unreadable or corrupt; disabling Layer B (Layer A DXIL remains active)"
                    );
                    return None;
                }
            }
        }
    }

    // Check if packs exist for another driver/device so we log an exact reason.
    if let Ok(packs) = store.list_layer_b_packs() {
        for pack_dir in packs {
            let p = pack_dir.join(PSO_BLOBS_FILENAME);
            if p.is_file() {
                if let Ok(reader) = PsoBlobPackReader::open(&p, false) {
                    let h = reader.header();
                    tracing::info!(
                        pack_vendor = format_args!("{:#06x}", h.vendor_id),
                        pack_device = format_args!("{:#06x}", h.device_id),
                        pack_driver = %h.driver_version,
                        live_vendor = format_args!("{:#06x}", adapter.vendor_id),
                        live_device = format_args!("{:#06x}", adapter.device_id),
                        live_driver = %adapter.driver_version,
                        "anyx-aot: Layer B blobs.anyxpso disabled (driver/device mismatch); Layer A DXIL remains active"
                    );
                    return None;
                }
            }
        }
    }
    None
}

fn load_state_from_dir(dir: &Path, adapter: &HostAdapterInfo) -> Option<AotState> {
    if !dir.is_dir() {
        tracing::warn!(dir = %dir.display(), "anyx-aot: ANYX_AOT_DIR does not exist; falling back to normal translation");
        return None;
    }
    let store = AotStore::new(dir.to_path_buf());
    let layer_b = open_matching_layer_b(&store, adapter).map(PsoBlobLayer::new);

    let mut index = HashMap::new();
    match store.read_layer_a_manifest() {
        Ok(manifest) => {
            // Read-only snapshot of live larp-shader state (NEVER mutate
            // process-global translator settings from the runtime AOT loader).
            let live_policy = Rdna2Policy::snapshot_live(adapter.vendor_id, adapter.device_id);
            let live_fp = live_policy.policy_fingerprint();
            if manifest.translator_sources_digest != emit::key::SOURCES_DIGEST
                || manifest.policy_fingerprint != live_fp
            {
                tracing::warn!(
                    manifest_policy = %manifest.policy_fingerprint,
                    live_policy = %live_fp,
                    "anyx-aot: Layer A policy or translator digest mismatch; falling back silently to normal translation"
                );
            } else {
                index.reserve(manifest.entries.len());
                for (key_str, entry) in &manifest.entries {
                    index.insert(
                        (entry.shader_hash.clone(), entry.quad_masked),
                        IndexedEntry {
                            key: LayerAKey(key_str.clone()),
                            replaced: entry.source_kind == DxilSourceKind::Replaced,
                        },
                    );
                }
                tracing::info!(
                    dir = %dir.display(),
                    indexed = index.len(),
                    policy = %live_fp,
                    layer_b_blobs = layer_b.as_ref().map_or(0, |b| b.reader.len()),
                    "anyx-aot: loaded read-only Layer A DXIL manifest (ANYX_AOT_DIR)"
                );
            }
        }
        Err(e) => {
            tracing::warn!(dir = %dir.display(), error = %e, "anyx-aot: unreadable Layer A manifest; Layer A disabled");
        }
    }

    if index.is_empty() && layer_b.is_none() {
        return None;
    }

    Some(AotState {
        store,
        index,
        hits: AtomicU64::new(0),
        misses: AtomicU64::new(0),
        replaced: AtomicU64::new(0),
        load_us: AtomicU64::new(0),
        logged_bucket: AtomicU64::new(0),
        layer_b,
    })
}

fn state() -> Option<&'static AotState> {
    STATE
        .get_or_init(|| {
            let raw = std::env::var_os(ENV_ANYX_AOT_DIR)?;
            let dir = PathBuf::from(raw);
            let adapter = probe_host_adapter().unwrap_or_else(HostAdapterInfo::rx_6600_xt_default);
            load_state_from_dir(&dir, &adapter)
        })
        .as_ref()
}

/// Attempts to serve a pre-translated `HostShader` from Layer A (`ANYX_AOT_DIR`).
/// Returns `None` silently on any miss, corrupt pack, or missing binding metadata.
pub(crate) fn try_load(container: &[u8], quad_masked: bool) -> Option<HostShader> {
    let st = state()?;
    if st.index.is_empty() {
        return None;
    }
    let hash = blake3::hash(container).to_hex()[..16].to_owned();
    let Some(indexed) = st.index.get(&(hash, quad_masked)) else {
        st.misses.fetch_add(1, Ordering::Relaxed);
        maybe_log_dxil_summary(st);
        return None;
    };

    let t0 = Instant::now();
    let loaded = st.store.try_load_dxil(&indexed.key);
    let host_shader = loaded.and_then(|l| l.into_host_shader());
    match host_shader {
        Some(shader) => {
            let elapsed_us = t0.elapsed().as_micros() as u64;
            st.load_us.fetch_add(elapsed_us, Ordering::Relaxed);
            st.hits.fetch_add(1, Ordering::Relaxed);
            if indexed.replaced {
                st.replaced.fetch_add(1, Ordering::Relaxed);
            }
            maybe_log_dxil_summary(st);
            Some(shader)
        }
        None => {
            st.misses.fetch_add(1, Ordering::Relaxed);
            maybe_log_dxil_summary(st);
            None
        }
    }
}

/// Lock-free O(log N) existence check in Layer B `blobs.anyxpso`.
/// Returns `false` when Layer B is absent, mismatched, key-rejected, or circuit-broken.
pub(crate) fn has_pso_blob(name: &str) -> bool {
    let Some(lb) = state().and_then(|s| s.layer_b.as_ref()) else {
        return false;
    };
    if lb.is_disabled() {
        return false;
    }
    let Some(key) = parse_hex_16(name) else {
        return false;
    };
    !lb.is_key_rejected(&key) && lb.reader.contains_key(&key)
}

/// Existence check used by startup warm-skip (`pipeline::blobs::on_disk`).
/// Counts skipped startup pipelines satisfied directly by Layer B in RAM.
pub(crate) fn has_pso_blob_for_skip(name: &str) -> bool {
    let Some(lb) = state().and_then(|s| s.layer_b.as_ref()) else {
        return false;
    };
    if lb.is_disabled() {
        return false;
    }
    let Some(key) = parse_hex_16(name) else {
        return false;
    };
    if !lb.is_key_rejected(&key) && lb.reader.contains_key(&key) {
        lb.skipped.fetch_add(1, Ordering::Relaxed);
        return true;
    }
    false
}

/// Lock-free O(log N) lookup of a packed AMD D3D12 cached PSO blob in Layer B.
/// Returns `None` silently when absent, disabled, key-rejected, or unreadable.
pub(crate) fn try_load_pso_blob(name: &str) -> Option<Vec<u8>> {
    let lb = state()?.layer_b.as_ref()?;
    if lb.is_disabled() {
        return None;
    }
    let key = parse_hex_16(name)?;
    if lb.is_key_rejected(&key) {
        return None;
    }
    match lb.reader.get_key(&key) {
        Some(blob) => Some(blob),
        None => {
            lb.misses.fetch_add(1, Ordering::Relaxed);
            lb.maybe_log_summary();
            None
        }
    }
}

/// Called by `pipeline::blobs` when D3D12 accepts a Layer B cached blob.
pub(crate) fn record_pso_blob_accepted(elapsed_us: u64) {
    if let Some(lb) = state().and_then(|s| s.layer_b.as_ref()) {
        lb.record_accepted(elapsed_us);
    }
}

/// Called by `pipeline::blobs` when D3D12 rejects a Layer B cached blob.
/// Trips the session circuit breaker after [`CONSECUTIVE_REJECT_THRESHOLD`]
/// consecutive rejections without affecting Layer A DXIL.
pub(crate) fn record_pso_blob_rejected(name: &str, error: &windows::core::Error) {
    if let Some(lb) = state().and_then(|s| s.layer_b.as_ref()) {
        if lb.record_rejected(name) {
            tracing::info!(
                error = %error,
                threshold = CONSECUTIVE_REJECT_THRESHOLD,
                "anyx-aot: pso-blob circuit breaker tripped after consecutive driver rejections (AMD DxCache may have been cleared); disabling Layer B for this session and continuing via Layer A"
            );
        }
    }
}

fn maybe_log_dxil_summary(st: &AotState) {
    let hits = st.hits.load(Ordering::Relaxed);
    let misses = st.misses.load(Ordering::Relaxed);
    let total = hits + misses;
    let bucket = if total == 1 {
        1
    } else if total == 64 {
        2
    } else if total == 256 {
        3
    } else if total >= 500 && total.is_multiple_of(500) {
        3 + (total / 500)
    } else {
        return;
    };
    let prev = st.logged_bucket.swap(bucket, Ordering::Relaxed);
    if prev >= bucket {
        return;
    }
    let replaced = st.replaced.load(Ordering::Relaxed);
    let load_us = st.load_us.load(Ordering::Relaxed);
    let saved_us = hits
        .saturating_mul(EST_TRANSLATE_US_PER_SHADER)
        .saturating_sub(load_us);
    tracing::info!(
        hits,
        misses,
        replaced,
        ms_saved = format_args!("{:.1}", saved_us as f64 / 1000.0),
        "anyx-aot: dxil summary"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyx_common::policy::{AMD_VENDOR_ID, DEFAULT_AMD_DRIVER_VERSION, RX_6600_XT_DEVICE_ID};
    use anyx_common::pso_blobs::{PsoBlobPackBuilder, parse_hex_16};
    use anyx_common::store::{LayerAManifest, LayerAManifestEntry, MANIFEST_SCHEMA_VERSION};
    use std::collections::BTreeMap;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "anyx-aot-gpu-test-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn driver_or_device_mismatch_disables_layer_b_while_keeping_layer_a_active() {
        let dir = temp_dir("drv-mismatch");
        let store = AotStore::new(&dir);
        let policy = Rdna2Policy::for_device(AMD_VENDOR_ID, RX_6600_XT_DEVICE_ID);
        let fp = policy.policy_fingerprint();

        let mut entries = BTreeMap::new();
        entries.insert(
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
            LayerAManifestEntry {
                layer_a_key: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                shader_hash: "1122334455667788".to_owned(),
                stage: "pixel".to_owned(),
                quad_masked: false,
                source_kind: DxilSourceKind::Translated,
                replace_shader_sha256: None,
                rel_file: "aa/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.dxilpack".to_owned(),
                dxil_bytes: 64,
                pack_blake3: "00".to_owned(),
            },
        );
        store
            .write_layer_a_manifest(&LayerAManifest {
                schema_version: MANIFEST_SCHEMA_VERSION,
                upstream_version: "test".to_owned(),
                translator_sources_digest: emit::key::SOURCES_DIGEST.to_owned(),
                policy_fingerprint: fp.clone(),
                policy,
                shader_pack_sha256: "00".to_owned(),
                shader_pack_matches_v090: true,
                entries,
                failed_shaders: Vec::new(),
            })
            .unwrap();

        // Write a Layer B blobs.anyxpso for driver 32.0.21045.35002.
        let pso_dir = store.pso_pack_dir(
            AMD_VENDOR_ID,
            RX_6600_XT_DEVICE_ID,
            DEFAULT_AMD_DRIVER_VERSION,
            AotMode::Drawn,
        );
        let blobs_path = pso_dir.join(PSO_BLOBS_FILENAME);
        let mut builder = PsoBlobPackBuilder::create(
            &blobs_path,
            AMD_VENDOR_ID,
            RX_6600_XT_DEVICE_ID,
            DEFAULT_AMD_DRIVER_VERSION,
            fp,
            "drawn",
        )
        .unwrap();
        builder
            .push(
                parse_hex_16("0123456789abcdef0123456789abcdef").unwrap(),
                &[0x77u8; 954],
            )
            .unwrap();
        builder.finish().unwrap();

        // Matching GPU + driver loads BOTH Layer A and Layer B without mutating
        // process-global larp-shader settings.
        let gen_before = emit::settings_generation();
        let title_limit_before = emit::view_title_limit();
        let matching_adapter = HostAdapterInfo::rx_6600_xt_default();
        let st_match = load_state_from_dir(&dir, &matching_adapter).unwrap();
        assert_eq!(
            emit::settings_generation(),
            gen_before,
            "runtime AOT loader must never mutate global larp-shader settings"
        );
        assert_eq!(emit::view_title_limit(), title_limit_before);
        assert_eq!(st_match.index.len(), 1);
        assert!(st_match.layer_b.is_some());

        // Driver bump disables Layer B ONLY while keeping Layer A active.
        let bumped_driver = HostAdapterInfo {
            driver_version: "32.0.22000.10001".to_owned(),
            ..matching_adapter.clone()
        };
        let st_bumped = load_state_from_dir(&dir, &bumped_driver).unwrap();
        assert_eq!(st_bumped.index.len(), 1, "Layer A must stay active across driver update");
        assert!(st_bumped.layer_b.is_none(), "Layer B must disable on driver mismatch");

        // Different GPU DeviceID (still RDNA 2 class) disables Layer B ONLY.
        let other_gpu = HostAdapterInfo {
            device_id: 0x73df,
            ..matching_adapter
        };
        let st_other_gpu = load_state_from_dir(&dir, &other_gpu).unwrap();
        assert_eq!(st_other_gpu.index.len(), 1);
        assert!(st_other_gpu.layer_b.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn consecutive_driver_rejections_trip_circuit_breaker_at_threshold() {
        let dir = temp_dir("breaker");
        let blobs_path = dir.join(PSO_BLOBS_FILENAME);
        let mut builder = PsoBlobPackBuilder::create(
            &blobs_path,
            AMD_VENDOR_ID,
            RX_6600_XT_DEVICE_ID,
            DEFAULT_AMD_DRIVER_VERSION,
            "policy",
            "drawn",
        )
        .unwrap();
        builder
            .push(
                parse_hex_16("abcdef0123456789abcdef0123456789").unwrap(),
                &[0x33u8; 954],
            )
            .unwrap();
        builder.finish().unwrap();

        let key_hex = "abcdef0123456789abcdef0123456789";
        let layer = PsoBlobLayer::new(PsoBlobPackReader::open(&blobs_path, true).unwrap());
        // 10 rejections followed by 1 accept resets the streak.
        for _ in 0..10 {
            assert!(!layer.record_rejected("00000000000000000000000000000001"));
            assert!(!layer.is_disabled());
        }
        layer.record_accepted(120);
        assert!(!layer.is_disabled());

        // 16 consecutive rejections do not trip yet; the 17th (> 16) trips cleanly once.
        for _ in 0..CONSECUTIVE_REJECT_THRESHOLD {
            assert!(!layer.record_rejected(key_hex));
            assert!(!layer.is_disabled());
        }
        assert!(
            layer.record_rejected(key_hex),
            "17th consecutive rejection must trip circuit breaker"
        );
        assert!(layer.is_disabled());
        assert!(layer.is_key_rejected(&parse_hex_16(key_hex).unwrap()));
        // Subsequent rejections do not re-trigger the one-shot trip log.
        assert!(!layer.record_rejected(key_hex));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
