//! Checksummed AOT storage for Layer A (`aot_dxil`) and Layer B (`aot_pso`),
//! DXBC/DXIL container signature verification, and silent fallback on partial
//! or corrupted packs.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::keys::{AotMode, LayerAKey, LayerBKey, pso_pack_dirname};
use crate::policy::Rdna2Policy;

pub const DXIL_PACK_MAGIC: &[u8; 8] = b"ANYXDX01";
pub const PSO_PACK_MAGIC: &[u8; 8] = b"ANYXPS01";
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DxilSourceKind {
    Translated,
    Replaced,
}

impl DxilSourceKind {
    fn to_u8(self) -> u8 {
        match self {
            Self::Translated => 0,
            Self::Replaced => 1,
        }
    }

    fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Translated),
            1 => Some(Self::Replaced),
            _ => None,
        }
    }
}

/// Lightweight binding metadata stored alongside each Layer A DXIL artifact so
/// a runtime hook can verify compatibility without re-running `larp-shader`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DxilArtifactMeta {
    pub shader_hash: String,
    pub stage: String,
    pub quad_masked: bool,
    pub source_kind: DxilSourceKind,
    pub replace_shader_sha256: Option<String>,
    pub user_data_dwords: u32,
    pub root_dwords: u32,
    pub root_cbvs: Vec<u8>,
    pub root_srvs: Vec<u8>,
    pub root_uavs: Vec<u8>,
    pub static_sampler_count: usize,
    pub dxil_size_bytes: usize,
    pub dxil_header_digest_hex: String,
    /// Optional serialized `HostShader` bindings (excluding `dxil` bytes)
    /// produced by `host_shader_codec::encode_bindings` so `ANYX_AOT_DIR`
    /// hits bypass `larp_shader::emit::translate()` completely.
    #[serde(default)]
    pub host_shader_wire: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct LoadedDxil {
    pub key: LayerAKey,
    pub dxil: Vec<u8>,
    pub meta: DxilArtifactMeta,
}

impl LoadedDxil {
    /// Reconstructs a full `larp_shader::emit::HostShader` if binding metadata
    /// is present and valid; returns `None` cleanly for silent fallback.
    pub fn into_host_shader(self) -> Option<larp_shader::emit::HostShader> {
        let wire = self.meta.host_shader_wire.as_deref()?;
        crate::host_shader_codec::decode_bindings(wire, self.dxil)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerAManifestEntry {
    pub layer_a_key: String,
    pub shader_hash: String,
    pub stage: String,
    pub quad_masked: bool,
    pub source_kind: DxilSourceKind,
    pub replace_shader_sha256: Option<String>,
    pub rel_file: String,
    pub dxil_bytes: usize,
    pub pack_blake3: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerAManifest {
    pub schema_version: u32,
    pub upstream_version: String,
    pub translator_sources_digest: String,
    pub policy_fingerprint: String,
    pub policy: Rdna2Policy,
    pub shader_pack_sha256: String,
    pub shader_pack_matches_v090: bool,
    pub entries: BTreeMap<String, LayerAManifestEntry>,
    pub failed_shaders: Vec<FailedShaderEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedShaderEntry {
    pub shader_hash: String,
    pub stage: String,
    pub quad_masked: bool,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerBEntry {
    pub layer_b_key: String,
    pub pipeline_key: String,
    pub stage_layer_a_keys: Vec<(String, String)>,
    pub is_compute: bool,
    pub is_drawn: bool,
    pub needs_quad_mask: bool,
    pub state_hash: String,
    /// Optional driver blob filename inside the Layer B pack (populated once
    /// D3D12 PSO compilation attaches `GetCachedBlob()` or `ID3D12PipelineLibrary` data).
    pub cached_blob_rel: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerBManifest {
    pub schema_version: u32,
    pub mode: AotMode,
    pub vendor_id: u32,
    pub device_id: u32,
    pub adapter_name: String,
    pub driver_version: String,
    pub policy_fingerprint: String,
    pub translator_sources_digest: String,
    pub shader_pack_sha256: String,
    pub pack_index_blake3: String,
    pub total_pipelines_indexed: usize,
    pub ready_pipelines: usize,
    /// Optional packed AMD D3D12 PSO blob store (`blobs.anyxpso`) metadata.
    #[serde(default)]
    pub blobs_pack_file: Option<String>,
    #[serde(default)]
    pub blobs_pack_entries: usize,
    #[serde(default)]
    pub blobs_pack_payload_blake3: Option<String>,
    pub entries: BTreeMap<String, LayerBEntry>,
}

/// Validates a DXBC/DXIL container as D3D12 expects:
/// 1. Starts with `"DXBC"` magic and has at least a 32-byte header.
/// 2. Declared container size at bytes `24..28` matches `bytes.len()`.
/// 3. Header digest at bytes `4..20` is non-zero AND matches
///    `larp_shader::emit::container_digest(bytes)`.
pub fn validate_dxil_container(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() < 32 {
        return Err(format!("DXIL container too short ({} bytes)", bytes.len()));
    }
    if &bytes[0..4] != b"DXBC" {
        return Err("missing DXBC magic header".to_owned());
    }
    let declared_len = u32::from_le_bytes(bytes[24..28].try_into().unwrap()) as usize;
    if declared_len != bytes.len() {
        return Err(format!(
            "DXBC length mismatch (header={declared_len}, actual={})",
            bytes.len()
        ));
    }
    let header_digest: [u8; 16] = bytes[4..20].try_into().unwrap();
    if header_digest == [0u8; 16] {
        return Err("unsigned DXIL container (all-zero header digest)".to_owned());
    }
    let expected = larp_shader::emit::container_digest(bytes);
    if header_digest != expected {
        return Err(format!(
            "invalid DXIL container digest (header={}, computed={})",
            hex_lower(&header_digest),
            hex_lower(&expected)
        ));
    }
    Ok(hex_lower(&header_digest))
}

/// Read/write store rooted strictly inside an AnyX output directory (`--out`).
#[derive(Debug, Clone)]
pub struct AotStore {
    root: PathBuf,
}

impl AotStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn dxil_dir(&self) -> PathBuf {
        self.root.join("aot_dxil")
    }

    pub fn dxil_manifest_path(&self) -> PathBuf {
        self.dxil_dir().join("manifest-dxil.json")
    }

    pub fn dxil_entry_rel(key: &LayerAKey) -> String {
        format!("{}/{}.dxilpack", key.shard_prefix(), key.as_str())
    }

    pub fn dxil_entry_path(&self, key: &LayerAKey) -> PathBuf {
        self.dxil_dir()
            .join(key.shard_prefix())
            .join(format!("{}.dxilpack", key.as_str()))
    }

    pub fn pso_pack_dir(
        &self,
        vendor_id: u32,
        device_id: u32,
        driver_version: &str,
        mode: AotMode,
    ) -> PathBuf {
        self.root
            .join("aot_pso")
            .join(pso_pack_dirname(vendor_id, device_id, driver_version, mode))
    }

    /// Writes a checksummed Layer A `.dxilpack` file and returns `(rel_path, blake3_hex)`.
    pub fn write_dxil(
        &self,
        key: &LayerAKey,
        dxil: &[u8],
        meta: &DxilArtifactMeta,
    ) -> Result<(String, String)> {
        validate_dxil_container(dxil)
            .map_err(|e| anyhow::anyhow!("refusing to write invalid DXIL {}: {e}", key.as_str()))?;

        let meta_json = serde_json::to_vec(meta)?;
        let mut payload_hasher = blake3::Hasher::new();
        payload_hasher.update(dxil);
        payload_hasher.update(&meta_json);
        let payload_hash = payload_hasher.finalize();

        let mut buf = Vec::with_capacity(8 + 1 + 1 + 2 + 4 + 4 + 32 + dxil.len() + meta_json.len());
        buf.extend_from_slice(DXIL_PACK_MAGIC);
        buf.push(stage_to_u8(&meta.stage));
        buf.push(meta.source_kind.to_u8());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&(dxil.len() as u32).to_le_bytes());
        buf.extend_from_slice(&(meta_json.len() as u32).to_le_bytes());
        buf.extend_from_slice(payload_hash.as_bytes());
        buf.extend_from_slice(dxil);
        buf.extend_from_slice(&meta_json);

        let pack_blake3 = blake3::hash(&buf).to_hex().to_string();
        let path = self.dxil_entry_path(key);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, &buf)
            .with_context(|| format!("writing Layer A pack {}", path.display()))?;
        Ok((Self::dxil_entry_rel(key), pack_blake3))
    }

    /// Attempts to load and verify a Layer A DXIL entry.
    /// Returns `None` cleanly on ANY miss, truncation, bad magic, checksum error,
    /// or invalid DXIL container — guaranteeing silent runtime fallback.
    pub fn try_load_dxil(&self, key: &LayerAKey) -> Option<LoadedDxil> {
        let bytes = fs::read(self.dxil_entry_path(key)).ok()?;
        let header_len = 8 + 1 + 1 + 2 + 4 + 4 + 32;
        if bytes.len() < header_len || &bytes[0..8] != DXIL_PACK_MAGIC {
            return None;
        }
        let _stage_u8 = bytes[8];
        let source_kind = DxilSourceKind::from_u8(bytes[9])?;
        let dxil_len = u32::from_le_bytes(bytes[12..16].try_into().ok()?) as usize;
        let meta_len = u32::from_le_bytes(bytes[16..20].try_into().ok()?) as usize;
        let expected_hash: [u8; 32] = bytes[20..52].try_into().ok()?;
        if bytes.len() != header_len.checked_add(dxil_len)?.checked_add(meta_len)? {
            return None;
        }
        let dxil = &bytes[header_len..header_len + dxil_len];
        let meta_bytes = &bytes[header_len + dxil_len..];

        let mut h = blake3::Hasher::new();
        h.update(dxil);
        h.update(meta_bytes);
        if h.finalize().as_bytes() != &expected_hash {
            return None;
        }
        if validate_dxil_container(dxil).is_err() {
            return None;
        }
        let meta: DxilArtifactMeta = serde_json::from_slice(meta_bytes).ok()?;
        if meta.source_kind != source_kind {
            return None;
        }
        Some(LoadedDxil {
            key: key.clone(),
            dxil: dxil.to_vec(),
            meta,
        })
    }

    pub fn write_layer_a_manifest(&self, manifest: &LayerAManifest) -> Result<PathBuf> {
        fs::create_dir_all(self.dxil_dir())?;
        let path = self.dxil_manifest_path();
        let json = serde_json::to_string_pretty(manifest)?;
        fs::write(&path, json)?;
        Ok(path)
    }

    pub fn read_layer_a_manifest(&self) -> Result<LayerAManifest> {
        let path = self.dxil_manifest_path();
        let data = fs::read_to_string(&path)
            .with_context(|| format!("reading Layer A manifest {}", path.display()))?;
        let manifest: LayerAManifest = serde_json::from_str(&data)?;
        ensure!(
            manifest.schema_version == MANIFEST_SCHEMA_VERSION,
            "unsupported Layer A manifest schema version {}",
            manifest.schema_version
        );
        Ok(manifest)
    }

    /// Writes a versioned Layer B PSO pack (`pack.anyxpso` + `manifest-pso.json`)
    /// strictly inside `aot_pso/pso-<vendor>_<device>-drv_<driver>-<mode>/`.
    pub fn write_layer_b_pack(&self, mut manifest: LayerBManifest) -> Result<PathBuf> {
        let pack_dir = self.pso_pack_dir(
            manifest.vendor_id,
            manifest.device_id,
            &manifest.driver_version,
            manifest.mode,
        );
        fs::create_dir_all(&pack_dir)?;

        let index_json = serde_json::to_vec(&manifest.entries)?;
        let index_hash = blake3::hash(&index_json);
        manifest.pack_index_blake3 = index_hash.to_hex().to_string();

        let mut pack_bytes = Vec::with_capacity(8 + 4 + 32 + index_json.len());
        pack_bytes.extend_from_slice(PSO_PACK_MAGIC);
        pack_bytes.extend_from_slice(&(manifest.entries.len() as u32).to_le_bytes());
        pack_bytes.extend_from_slice(index_hash.as_bytes());
        pack_bytes.extend_from_slice(&index_json);
        fs::write(pack_dir.join("pack.anyxpso"), &pack_bytes)?;

        let manifest_path = pack_dir.join("manifest-pso.json");
        fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?)?;
        Ok(manifest_path)
    }

    /// Loads a Layer B manifest matching the exact GPU, driver version, and mode.
    /// Returns `None` cleanly on any driver/device/mode mismatch or corrupt pack.
    pub fn try_load_layer_b_manifest(
        &self,
        vendor_id: u32,
        device_id: u32,
        driver_version: &str,
        mode: AotMode,
    ) -> Option<LayerBManifest> {
        let pack_dir = self.pso_pack_dir(vendor_id, device_id, driver_version, mode);
        let manifest_path = pack_dir.join("manifest-pso.json");
        let pack_path = pack_dir.join("pack.anyxpso");
        let manifest: LayerBManifest =
            serde_json::from_str(&fs::read_to_string(manifest_path).ok()?).ok()?;
        if manifest.schema_version != MANIFEST_SCHEMA_VERSION
            || manifest.vendor_id != vendor_id
            || manifest.device_id != device_id
            || manifest.driver_version != driver_version
            || manifest.mode != mode
        {
            return None;
        }
        let pack_bytes = fs::read(pack_path).ok()?;
        if pack_bytes.len() < 44 || &pack_bytes[0..8] != PSO_PACK_MAGIC {
            return None;
        }
        let count = u32::from_le_bytes(pack_bytes[8..12].try_into().ok()?) as usize;
        let stored_hash: [u8; 32] = pack_bytes[12..44].try_into().ok()?;
        let computed = blake3::hash(&pack_bytes[44..]);
        if computed.as_bytes() != &stored_hash
            || computed.to_hex().as_str() != manifest.pack_index_blake3
            || count != manifest.entries.len()
        {
            return None;
        }
        Some(manifest)
    }

    /// Enumerates all Layer B pack directories under `aot_pso/`.
    pub fn list_layer_b_packs(&self) -> Result<Vec<PathBuf>> {
        let dir = self.root.join("aot_pso");
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut packs = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() && path.join("manifest-pso.json").is_file() {
                packs.push(path);
            }
        }
        packs.sort();
        Ok(packs)
    }

    /// Looks up a Layer B entry by key, returning `None` cleanly on any miss.
    pub fn lookup_layer_b_entry<'a>(
        manifest: &'a LayerBManifest,
        key: &LayerBKey,
    ) -> Option<&'a LayerBEntry> {
        manifest.entries.get(key.as_str())
    }
}

fn stage_to_u8(stage: &str) -> u8 {
    match stage {
        "vertex" => 0,
        "pixel" => 1,
        "domain" => 2,
        "hull" => 3,
        "geometry" => 4,
        "compute" => 5,
        "amplification" => 6,
        "mesh" => 7,
        _ => 255,
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{LayerAInput, LayerBInput};
    use crate::policy::{AMD_VENDOR_ID, DEFAULT_AMD_DRIVER_VERSION, RX_6600_XT_DEVICE_ID};
    use crate::replace::ShaderReplacePack;

    fn make_signed_dummy_dxbc(payload: &[u8]) -> Vec<u8> {
        let total = 32 + payload.len();
        let mut out = vec![0u8; total];
        out[0..4].copy_from_slice(b"DXBC");
        out[20..24].copy_from_slice(&1u32.to_le_bytes());
        out[24..28].copy_from_slice(&(total as u32).to_le_bytes());
        out[28..32].copy_from_slice(&0u32.to_le_bytes());
        out[32..].copy_from_slice(payload);
        let digest = larp_shader::emit::container_digest(&out);
        out[4..20].copy_from_slice(&digest);
        out
    }

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "anyx-common-test-{label}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn driver_version_bump_invalidates_layer_b_only() {
        let policy = Rdna2Policy::rx_6600_xt();
        let fp = policy.policy_fingerprint();
        let a_in = LayerAInput {
            shader_hash: "aabbccdd11223344".to_owned(),
            stage: "pixel".to_owned(),
            quad_masked: false,
            translator_sources_digest: policy.translator_sources_digest.clone(),
            policy_fingerprint: fp,
            replace_shader_sha256: None,
        };
        let a1 = LayerAKey::derive(&a_in);
        let a2 = LayerAKey::derive(&a_in);
        assert_eq!(a1, a2, "Layer A must be driver-independent");

        let b_old = LayerBKey::derive(&LayerBInput {
            pipeline_key: "0123456789abcdef0123456789abcdef".to_owned(),
            stage_layer_a_keys: vec![("pixel".to_owned(), a1.as_str().to_owned())],
            mode: AotMode::Drawn,
            vendor_id: AMD_VENDOR_ID,
            device_id: RX_6600_XT_DEVICE_ID,
            driver_version: DEFAULT_AMD_DRIVER_VERSION.to_owned(),
            state_hash: "state1".to_owned(),
        });
        let b_new = LayerBKey::derive(&LayerBInput {
            pipeline_key: "0123456789abcdef0123456789abcdef".to_owned(),
            stage_layer_a_keys: vec![("pixel".to_owned(), a2.as_str().to_owned())],
            mode: AotMode::Drawn,
            vendor_id: AMD_VENDOR_ID,
            device_id: RX_6600_XT_DEVICE_ID,
            driver_version: "32.0.22000.10001".to_owned(),
            state_hash: "state1".to_owned(),
        });
        assert_ne!(b_old, b_new, "driver bump must invalidate Layer B");
    }

    #[test]
    fn shader_replace_edit_invalidates_only_affected_shader() {
        let dir = temp_dir("replace-edit");
        let s1 = dir.join("1111111111111111.compute.dxil");
        let s2 = dir.join("2222222222222222.compute.dxil");
        fs::write(&s1, b"shader-one-v1").unwrap();
        fs::write(&s2, b"shader-two-v1").unwrap();

        let pack_v1 = ShaderReplacePack::load(&dir).unwrap();
        let policy = Rdna2Policy::rx_6600_xt();
        let fp = policy.policy_fingerprint();

        let key1_v1 = LayerAKey::derive(&LayerAInput {
            shader_hash: "1111111111111111".to_owned(),
            stage: "compute".to_owned(),
            quad_masked: false,
            translator_sources_digest: policy.translator_sources_digest.clone(),
            policy_fingerprint: fp.clone(),
            replace_shader_sha256: pack_v1
                .digest_for("1111111111111111", "compute")
                .map(str::to_owned),
        });
        let key2_v1 = LayerAKey::derive(&LayerAInput {
            shader_hash: "2222222222222222".to_owned(),
            stage: "compute".to_owned(),
            quad_masked: false,
            translator_sources_digest: policy.translator_sources_digest.clone(),
            policy_fingerprint: fp.clone(),
            replace_shader_sha256: pack_v1
                .digest_for("2222222222222222", "compute")
                .map(str::to_owned),
        });

        // Edit ONLY shader 1 in shader-replace/.
        fs::write(&s1, b"shader-one-v2-edited").unwrap();
        let pack_v2 = ShaderReplacePack::load(&dir).unwrap();
        assert_ne!(pack_v1.pack_sha256, pack_v2.pack_sha256);

        let key1_v2 = LayerAKey::derive(&LayerAInput {
            shader_hash: "1111111111111111".to_owned(),
            stage: "compute".to_owned(),
            quad_masked: false,
            translator_sources_digest: policy.translator_sources_digest.clone(),
            policy_fingerprint: fp.clone(),
            replace_shader_sha256: pack_v2
                .digest_for("1111111111111111", "compute")
                .map(str::to_owned),
        });
        let key2_v2 = LayerAKey::derive(&LayerAInput {
            shader_hash: "2222222222222222".to_owned(),
            stage: "compute".to_owned(),
            quad_masked: false,
            translator_sources_digest: policy.translator_sources_digest.clone(),
            policy_fingerprint: fp,
            replace_shader_sha256: pack_v2
                .digest_for("2222222222222222", "compute")
                .map(str::to_owned),
        });

        assert_ne!(key1_v1, key1_v2, "edited shader must be invalidated");
        assert_eq!(key2_v1, key2_v2, "untouched shader must keep its Layer A key");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn drawn_vs_full_mode_separates_layer_b_while_sharing_layer_a() {
        let a_key = LayerAKey("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned());
        let b_drawn = LayerBKey::derive(&LayerBInput {
            pipeline_key: "fedcba9876543210fedcba9876543210".to_owned(),
            stage_layer_a_keys: vec![("mesh".to_owned(), a_key.as_str().to_owned())],
            mode: AotMode::Drawn,
            vendor_id: AMD_VENDOR_ID,
            device_id: RX_6600_XT_DEVICE_ID,
            driver_version: DEFAULT_AMD_DRIVER_VERSION.to_owned(),
            state_hash: "s".to_owned(),
        });
        let b_full = LayerBKey::derive(&LayerBInput {
            pipeline_key: "fedcba9876543210fedcba9876543210".to_owned(),
            stage_layer_a_keys: vec![("mesh".to_owned(), a_key.as_str().to_owned())],
            mode: AotMode::Full,
            vendor_id: AMD_VENDOR_ID,
            device_id: RX_6600_XT_DEVICE_ID,
            driver_version: DEFAULT_AMD_DRIVER_VERSION.to_owned(),
            state_hash: "s".to_owned(),
        });
        assert_ne!(b_drawn, b_full);
        assert_ne!(
            pso_pack_dirname(AMD_VENDOR_ID, RX_6600_XT_DEVICE_ID, DEFAULT_AMD_DRIVER_VERSION, AotMode::Drawn),
            pso_pack_dirname(AMD_VENDOR_ID, RX_6600_XT_DEVICE_ID, DEFAULT_AMD_DRIVER_VERSION, AotMode::Full),
        );
    }

    #[test]
    fn partial_or_corrupt_pack_falls_back_silently() {
        let dir = temp_dir("fallback");
        let store = AotStore::new(&dir);
        let key = LayerAKey("1234567890abcdef1234567890abcdef".to_owned());
        assert!(store.try_load_dxil(&key).is_none());

        let dxil = make_signed_dummy_dxbc(b"valid-dxil-body");
        let digest = validate_dxil_container(&dxil).unwrap();
        let meta = DxilArtifactMeta {
            shader_hash: "1234567890abcdef".to_owned(),
            stage: "compute".to_owned(),
            quad_masked: false,
            source_kind: DxilSourceKind::Translated,
            replace_shader_sha256: None,
            user_data_dwords: 4,
            root_dwords: 8,
            root_cbvs: vec![],
            root_srvs: vec![],
            root_uavs: vec![],
            static_sampler_count: 0,
            dxil_size_bytes: dxil.len(),
            dxil_header_digest_hex: digest,
            host_shader_wire: None,
        };
        store.write_dxil(&key, &dxil, &meta).unwrap();
        let loaded = store.try_load_dxil(&key).expect("valid pack must load");
        assert_eq!(loaded.dxil, dxil);

        // Corrupt a single byte in the stored file and verify silent fallback (`None`).
        let entry_path = store.dxil_entry_path(&key);
        let mut raw = fs::read(&entry_path).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xff;
        fs::write(&entry_path, &raw).unwrap();
        assert!(
            store.try_load_dxil(&key).is_none(),
            "corrupt pack must return None for silent fallback"
        );

        // Truncate the file (simulating a partial pack) and verify silent fallback.
        fs::write(&entry_path, &raw[..16]).unwrap();
        assert!(
            store.try_load_dxil(&key).is_none(),
            "truncated pack must return None for silent fallback"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rdna2_policy_sets_expected_v090_flags() {
        let policy = Rdna2Policy::rx_6600_xt();
        assert!(policy.amd);
        assert!(policy.rdna2);
        assert!(!policy.nvidia);
        assert!(!policy.rx_9000);
        assert_eq!(policy.max_wave, 64);
        assert!(policy.join_edges, "RDNA #164 join_edges must stay enabled on native AMD");
        assert!(policy.kill_exclusions.is_empty(), "RDNA 2 keeps kill_exclusions empty");
        assert!(!policy.policy_fingerprint().is_empty());
    }
}
