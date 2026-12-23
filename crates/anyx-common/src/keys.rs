//! Two-layer AOT keying for AnyX:
//! - **Layer A (`aot_dxil`)**: Driver-independent Xbox -> DXIL translation key.
//!   Keyed by shader hash + stage + quad-mask flag + `larp-shader` translation
//!   digest + `Rdna2Policy` fingerprint + per-shader `shader-replace` digest.
//!   AMD Adrenalin driver updates NEVER invalidate Layer A.
//! - **Layer B (`aot_pso`)**: Driver/device/mode-specific PSO pack key.
//!   Keyed by pipeline key + ordered stage Layer A keys + `AotMode` (`drawn` vs
//!   `full`) + GPU VendorId/DeviceId + `amdxc64.dll` driver version + graphics
//!   state hash.

use std::fmt;

use serde::{Deserialize, Serialize};

/// AOT pre-compilation scope.
/// - `Drawn` (default for 8 GB GPUs): mirrors `PreloadNoDepthMode::Drawn`,
///   targeting compute + depth-only + actually-drawn graphics pipelines (~8.7k–10.1k)
///   so resident VRAM stays well within 8 GB RX 6600 XT limits.
/// - `Full`: all recorded pipelines in `created-pipelines.bin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AotMode {
    Drawn,
    Full,
}

impl AotMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Drawn => "drawn",
            Self::Full => "full",
        }
    }
}

impl fmt::Display for AotMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Driver-independent inputs for Layer A (`aot_dxil`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerAInput {
    pub shader_hash: String,
    pub stage: String,
    pub quad_masked: bool,
    pub translator_sources_digest: String,
    pub policy_fingerprint: String,
    /// Per-shader replacement digest (`None` when using translated output).
    /// Using the per-shader digest instead of the global pack digest guarantees
    /// that editing one file in `shader-replace/` invalidates ONLY the affected
    /// shader in Layer A.
    pub replace_shader_sha256: Option<String>,
}

/// Content-addressed Layer A key (32 lowercase hex characters).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LayerAKey(pub String);

impl LayerAKey {
    pub fn derive(input: &LayerAInput) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(b"anyx-layer-a-v1\0");
        h.update(input.shader_hash.as_bytes());
        h.update(b"\0");
        h.update(input.stage.as_bytes());
        h.update(b"\0");
        h.update(&[u8::from(input.quad_masked)]);
        h.update(input.translator_sources_digest.as_bytes());
        h.update(b"\0");
        h.update(input.policy_fingerprint.as_bytes());
        h.update(b"\0");
        match &input.replace_shader_sha256 {
            Some(digest) => {
                h.update(b"replace:");
                h.update(digest.as_bytes());
            }
            None => {
                h.update(b"translate");
            }
        }
        Self(h.finalize().to_hex()[..32].to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn shard_prefix(&self) -> &str {
        &self.0[..2]
    }
}

/// Driver-, GPU-, and mode-dependent inputs for Layer B (`aot_pso`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerBInput {
    pub pipeline_key: String,
    pub stage_layer_a_keys: Vec<(String, String)>,
    pub mode: AotMode,
    pub vendor_id: u32,
    pub device_id: u32,
    pub driver_version: String,
    pub state_hash: String,
}

/// Content-addressed Layer B key (32 lowercase hex characters).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LayerBKey(pub String);

impl LayerBKey {
    pub fn derive(input: &LayerBInput) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(b"anyx-layer-b-v1\0");
        h.update(input.pipeline_key.as_bytes());
        h.update(b"\0");
        for (stage, a_key) in &input.stage_layer_a_keys {
            h.update(stage.as_bytes());
            h.update(b"=");
            h.update(a_key.as_bytes());
            h.update(b";");
        }
        h.update(b"\0");
        h.update(input.mode.as_str().as_bytes());
        h.update(b"\0");
        h.update(&input.vendor_id.to_le_bytes());
        h.update(&input.device_id.to_le_bytes());
        h.update(input.driver_version.as_bytes());
        h.update(b"\0");
        h.update(input.state_hash.as_bytes());
        Self(h.finalize().to_hex()[..32].to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Computes the Layer B pack directory name isolating GPU + driver + mode.
pub fn pso_pack_dirname(
    vendor_id: u32,
    device_id: u32,
    driver_version: &str,
    mode: AotMode,
) -> String {
    let clean_drv: String = driver_version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!(
        "pso-{vendor_id:04x}_{device_id:04x}-drv_{clean_drv}-{}",
        mode.as_str()
    )
}
