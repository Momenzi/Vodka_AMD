//! AMD RDNA 2 (RX 6600 XT) host policy, `larp-shader` initialization, and
//! read-only Windows DXGI / D3D12 adapter probing.

use larp_shader::emit::{self, TranslatorFacts};
use serde::{Deserialize, Serialize};

pub const AMD_VENDOR_ID: u32 = 0x1002;
pub const RX_6600_XT_DEVICE_ID: u32 = 0x73ff;
pub const DEFAULT_AMD_DRIVER_VERSION: &str = "32.0.21045.35002";
/// Matches `larp-gpu::descriptor::host::title_end(PORTABLE_VIEWS)` for AMD
/// 1,000,000-slot portable descriptor heaps (`vendor.rs` / `shader_cache.rs`).
pub const PORTABLE_VIEW_HEAP_LIMIT: u32 = 999_999;
pub const PORTABLE_VIEW_TITLE_LIMIT: u32 = 606_782;

/// Live hardware / driver identity probed via DXGI (or supplied via CLI flags).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostAdapterInfo {
    pub vendor_id: u32,
    pub device_id: u32,
    pub adapter_name: String,
    pub driver_version: String,
    pub dedicated_vram_mb: u64,
}

impl HostAdapterInfo {
    pub fn rx_6600_xt_default() -> Self {
        Self {
            vendor_id: AMD_VENDOR_ID,
            device_id: RX_6600_XT_DEVICE_ID,
            adapter_name: "AMD Radeon RX 6600 XT".to_owned(),
            driver_version: DEFAULT_AMD_DRIVER_VERSION.to_owned(),
            dedicated_vram_mb: 8176,
        }
    }
}

/// Deterministic RDNA 2 translation policy matching `Vodka_AMD v0.9.0-amd.1`
/// (`vendor::HostPolicy` + `larp-shader::emit`).
///
/// Notice that `driver_version` is intentionally excluded from this policy so
/// Layer A (`aot_dxil`) stays driver-independent across AMD Adrenalin updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rdna2Policy {
    pub profile_name: String,
    pub vendor_id: u32,
    pub device_id_class: String,
    pub max_wave: u32,
    pub amd: bool,
    pub rdna2: bool,
    pub rx_9000: bool,
    pub nvidia: bool,
    pub wine: bool,
    /// `VGLALALA/vodka-rdna #164`: native AMD keeps `join_edges = true`.
    pub join_edges: bool,
    pub loop_exit: bool,
    pub uniform_first_lane: bool,
    pub promoted_cbv_shift: bool,
    /// Native RDNA 2 keeps `kill_exclusions` empty (glass prepass is skipped on
    /// RDNA 2 rather than disabling kills globally).
    pub kill_exclusions: Vec<u64>,
    pub view_heap_limit: u32,
    pub view_title_limit: u32,
    pub shader_opt_mask: u32,
    pub f16_native: String,
    pub bvh_fences: bool,
    pub coherent_views: bool,
    pub heap_first_lane: bool,
    pub promote_bindings: bool,
    pub root_budget_guard: bool,
    pub translator_sources_digest: String,
    pub translator_settings_hash: String,
}

impl Rdna2Policy {
    /// Constructs the exact `Vodka_AMD v0.9.0-amd.1` RDNA 2 policy for RX 6600 XT
    /// (`0x1002:0x73ff`, Wave64 with Wave32 fallback, native Windows AMD).
    pub fn rx_6600_xt() -> Self {
        Self::for_device(AMD_VENDOR_ID, RX_6600_XT_DEVICE_ID)
    }

    pub fn for_device(vendor_id: u32, device_id: u32) -> Self {
        let amd = vendor_id == AMD_VENDOR_ID;
        let rdna2 = amd && emit::rdna2_device(device_id);
        let rx_9000 = amd && matches!(device_id, 0x7550 | 0x7590);
        let device_id_class = if rdna2 {
            "amd-rdna2".to_owned()
        } else if rx_9000 {
            "amd-rdna4".to_owned()
        } else if amd {
            "amd-other".to_owned()
        } else {
            format!("vendor-{vendor_id:04x}")
        };
        let mut policy = Self {
            profile_name: if rdna2 { "amd-rdna2".to_owned() } else { device_id_class.clone() },
            vendor_id,
            device_id_class,
            max_wave: if amd { 64 } else { 32 },
            amd,
            rdna2,
            rx_9000,
            nvidia: vendor_id == 0x10de,
            wine: false,
            join_edges: amd,
            loop_exit: false,
            uniform_first_lane: false,
            promoted_cbv_shift: false,
            kill_exclusions: if amd && !rdna2 {
                vec![0xc5d4_ff74_b695_d1f2]
            } else {
                Vec::new()
            },
            view_heap_limit: PORTABLE_VIEW_HEAP_LIMIT,
            view_title_limit: PORTABLE_VIEW_TITLE_LIMIT,
            shader_opt_mask: 0,
            f16_native: String::new(),
            bvh_fences: true,
            coherent_views: false,
            heap_first_lane: false,
            promote_bindings: false,
            root_budget_guard: false,
            translator_sources_digest: emit::key::SOURCES_DIGEST.to_owned(),
            translator_settings_hash: String::new(),
        };
        policy.apply_to_larp_shader(device_id);
        policy.refresh_from_larp_shader();
        policy
    }

    /// Read-only snapshot of the live runtime's already-configured `larp-shader`
    /// state. NEVER mutates global `larp-shader` settings or bumps
    /// `settings_generation()`, preserving exact DXIL & PSO cache key parity
    /// with `Vodka_AMD v0.9.0-amd.1`.
    pub fn snapshot_live(vendor_id: u32, device_id: u32) -> Self {
        let amd = vendor_id == AMD_VENDOR_ID;
        let rdna2 = amd && emit::rdna2_device(device_id);
        let rx_9000 = amd && matches!(device_id, 0x7550 | 0x7590);
        let device_id_class = if rdna2 {
            "amd-rdna2".to_owned()
        } else if rx_9000 {
            "amd-rdna4".to_owned()
        } else if amd {
            "amd-other".to_owned()
        } else {
            format!("vendor-{vendor_id:04x}")
        };
        let live = emit::effective_settings();
        let mut policy = Self {
            profile_name: if rdna2 { "amd-rdna2".to_owned() } else { device_id_class.clone() },
            vendor_id,
            device_id_class,
            max_wave: live.max_wave,
            amd: live.amd,
            rdna2: live.rdna2,
            rx_9000: live.rx9000,
            nvidia: live.nvidia,
            wine: live.facts.wine,
            join_edges: live.facts.join_edges,
            loop_exit: live.facts.loop_exit,
            uniform_first_lane: live.facts.uniform_first_lane,
            promoted_cbv_shift: live.facts.promoted_cbv_shift,
            kill_exclusions: live.facts.kill_exclusions.to_vec(),
            view_heap_limit: live.view_heap,
            view_title_limit: live.view_title,
            shader_opt_mask: live.shader_opt,
            f16_native: format!("{:?}", emit::f16_native_setting()),
            bvh_fences: live.bvh_fences,
            coherent_views: live.coherent_views,
            heap_first_lane: live.heap_first_lane,
            promote_bindings: live.promote_bindings,
            root_budget_guard: live.root_budget_guard,
            translator_sources_digest: emit::key::SOURCES_DIGEST.to_owned(),
            translator_settings_hash: blake3::hash(&live.encode()).to_hex().to_string(),
        };
        if policy.view_heap_limit == 0 {
            policy.view_heap_limit = PORTABLE_VIEW_HEAP_LIMIT;
        }
        if policy.view_title_limit == 0 {
            policy.view_title_limit = PORTABLE_VIEW_TITLE_LIMIT;
        }
        policy
    }

    /// Publishes this policy into the process-global `larp-shader` state before
    /// any offline translation runs.
    pub fn apply_to_larp_shader(&self, device_id: u32) {
        emit::set_host_nvidia(self.nvidia);
        emit::set_host_amd(self.amd);
        emit::set_host_rdna2(self.rdna2);
        emit::set_host_rx_9000(self.vendor_id, device_id);
        emit::set_host_max_wave(self.max_wave);
        emit::set_view_heap_limit(self.view_heap_limit);
        emit::set_view_title_limit(self.view_title_limit);
        let kill_exclusions: &'static [u64] = if self.amd && !self.rdna2 {
            &[0xc5d4_ff74_b695_d1f2]
        } else {
            &[]
        };
        emit::set_translator_facts(TranslatorFacts {
            wine: self.wine,
            rdna3: false,
            join_edges: self.join_edges,
            loop_exit: self.loop_exit,
            uniform_first_lane: self.uniform_first_lane,
            kill_exclusions,
            promoted_cbv_shift: self.promoted_cbv_shift,
        });
    }

    /// Snapshots effective `larp-shader` knobs after [`Self::apply_to_larp_shader`].
    pub fn refresh_from_larp_shader(&mut self) {
        self.shader_opt_mask = emit::shader_opt();
        self.f16_native = format!("{:?}", emit::f16_native_setting());
        self.bvh_fences = emit::bvh_fences_enabled();
        self.coherent_views = emit::coherent_views_enabled();
        self.heap_first_lane = emit::heap_first_lane_enabled();
        self.promote_bindings = emit::promote_bindings_enabled();
        self.root_budget_guard = emit::root_budget_guard();
        self.translator_sources_digest = emit::key::SOURCES_DIGEST.to_owned();
        let settings = emit::effective_settings();
        self.translator_settings_hash = blake3::hash(&settings.encode()).to_hex().to_string();
    }

    /// Driver-independent BLAKE3 fingerprint used in Layer A (`aot_dxil`) keys.
    pub fn policy_fingerprint(&self) -> String {
        let mut h = blake3::Hasher::new();
        h.update(b"anyx-rdna2-policy-v1\0");
        h.update(self.profile_name.as_bytes());
        h.update(&self.vendor_id.to_le_bytes());
        h.update(self.device_id_class.as_bytes());
        h.update(&self.max_wave.to_le_bytes());
        h.update(&[
            u8::from(self.amd),
            u8::from(self.rdna2),
            u8::from(self.rx_9000),
            u8::from(self.nvidia),
            u8::from(self.wine),
            u8::from(self.join_edges),
            u8::from(self.loop_exit),
            u8::from(self.uniform_first_lane),
            u8::from(self.promoted_cbv_shift),
            u8::from(self.bvh_fences),
            u8::from(self.coherent_views),
            u8::from(self.heap_first_lane),
            u8::from(self.promote_bindings),
            u8::from(self.root_budget_guard),
        ]);
        for &k in &self.kill_exclusions {
            h.update(&k.to_le_bytes());
        }
        h.update(&self.view_heap_limit.to_le_bytes());
        h.update(&self.view_title_limit.to_le_bytes());
        h.update(&self.shader_opt_mask.to_le_bytes());
        h.update(self.f16_native.as_bytes());
        h.update(b"\0");
        h.update(self.translator_sources_digest.as_bytes());
        h.update(b"\0");
        h.update(self.translator_settings_hash.as_bytes());
        h.finalize().to_hex()[..32].to_owned()
    }
}

/// Formats a packed 64-bit Windows UMD version (`LARGE_INTEGER`) into `a.b.c.d`.
pub fn format_umd_version(raw: i64) -> String {
    let v = raw as u64;
    let a = (v >> 48) & 0xffff;
    let b = (v >> 32) & 0xffff;
    let c = (v >> 16) & 0xffff;
    let d = v & 0xffff;
    format!("{a}.{b}.{c}.{d}")
}

#[cfg(windows)]
fn is_hardware_adapter(desc: &windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC1) -> bool {
    use windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_FLAG_SOFTWARE;
    (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) == 0 && (desc.VendorId, desc.DeviceId) != (0x1414, 0x8c)
}

/// Selects the highest-performance hardware DXGI adapter (matching
/// `larp-gpu::host::select_device`), so dual-GPU Intel+AMD systems probe the
/// discrete GPU automatically instead of display-order adapter 0.
#[cfg(windows)]
fn select_high_performance_adapter() -> Option<(
    windows::Win32::Graphics::Dxgi::IDXGIAdapter1,
    windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC1,
)> {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IDXGIAdapter1, IDXGIFactory1, IDXGIFactory6,
    };
    use windows::core::Interface;

    // SAFETY: read-only DXGI adapter enumeration.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let preferred = factory.cast::<IDXGIFactory6>().ok();
        if let Some(factory6) = preferred.as_ref() {
            for index in 0.. {
                let Ok(adapter) = factory6.EnumAdapterByGpuPreference::<IDXGIAdapter1>(
                    index,
                    DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                ) else {
                    break;
                };
                if let Ok(desc) = adapter.GetDesc1() && is_hardware_adapter(&desc) {
                    return Some((adapter, desc));
                }
            }
        }
        let mut candidates = Vec::new();
        for index in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(index) else {
                break;
            };
            if let Ok(desc) = adapter.GetDesc1() && is_hardware_adapter(&desc) {
                candidates.push((adapter, desc));
            }
        }
        candidates.sort_by_key(|(_, desc)| std::cmp::Reverse(desc.DedicatedVideoMemory));
        candidates.into_iter().next()
    }
}

/// Read-only probe of the high-performance hardware DXGI adapter (vendor,
/// device, name, VRAM, and exact 4-part Windows UMD driver version such as
/// `32.0.21045.35002`).
#[cfg(windows)]
pub fn probe_host_adapter() -> Option<HostAdapterInfo> {
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    use windows::core::Interface;

    // SAFETY: read-only DXGI adapter property query.
    unsafe {
        let (adapter, desc) = select_high_performance_adapter()?;
        let nul = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let adapter_name = String::from_utf16_lossy(&desc.Description[..nul]).trim().to_owned();
        let driver_version = adapter
            .CheckInterfaceSupport(&IDXGIDevice::IID)
            .ok()
            .map(format_umd_version)
            .unwrap_or_else(|| DEFAULT_AMD_DRIVER_VERSION.to_owned());
        Some(HostAdapterInfo {
            vendor_id: desc.VendorId,
            device_id: desc.DeviceId,
            adapter_name,
            driver_version,
            dedicated_vram_mb: (desc.DedicatedVideoMemory as u64) >> 20,
        })
    }
}

#[cfg(not(windows))]
pub fn probe_host_adapter() -> Option<HostAdapterInfo> {
    None
}

/// Queries D3D12 format support on the high-performance hardware adapter for
/// the 3 console render target formats that `larp-gpu::resource::target_format`
/// may substitute (`B5G5R5A1=86`, `B4G4R4A4=115`, `R9G9B9E5=67`), so
/// `drawn-pipelines.txt` keys match the runtime byte-for-byte.
#[cfg(windows)]
pub fn probe_refused_target_formats() -> [bool; 3] {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12CreateDevice, D3D12_FEATURE_DATA_FORMAT_SUPPORT, D3D12_FEATURE_FORMAT_SUPPORT,
        D3D12_FORMAT_SUPPORT1_RENDER_TARGET, D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW,
        ID3D12Device,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;

    const FORMATS: [u32; 3] = [86, 115, 67];
    // SAFETY: read-only D3D12 feature query on the selected hardware adapter.
    unsafe {
        let selected = select_high_performance_adapter().map(|(adapter, _)| adapter);
        let mut device: Option<ID3D12Device> = None;
        let created = match selected.as_ref() {
            Some(adapter) => D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_12_0, &mut device),
            None => D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device),
        };
        if created.is_err() {
            return [false; 3];
        }
        let Some(device) = device else {
            return [false; 3];
        };
        let both = D3D12_FORMAT_SUPPORT1_RENDER_TARGET.0
            | D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW.0;
        FORMATS.map(|f| {
            let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT {
                Format: DXGI_FORMAT(f as i32),
                ..Default::default()
            };
            let ok = device
                .CheckFeatureSupport(
                    D3D12_FEATURE_FORMAT_SUPPORT,
                    (&raw mut support).cast(),
                    std::mem::size_of_val(&support) as u32,
                )
                .is_ok();
            !(ok && (support.Support1.0 & both) == both)
        })
    }
}

#[cfg(not(windows))]
pub fn probe_refused_target_formats() -> [bool; 3] {
    [false; 3]
}
