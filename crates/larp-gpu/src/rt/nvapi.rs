//! Native NVAPI shader-extension op98 RT triangle-vertex fetch and extended
//! `ALLOW_DATA_ACCESS_EX` bottom-level acceleration structure builds.
//!
//! Adapted from sh4rron/vcrr 72e89aa6d0 (GPL-3.0).
//!
//! Qualifies native Windows GPUs lazily once via a 1-triangle 0-ULP compute
//! self-test so ray-query replacement shaders read object-space triangle
//! vertices directly from hardware RT structures (`u127, space99`) and the
//! 512 MiB BLAS triangle-position copy pool can be elided.

use std::ffi::c_void;
use std::marker::PhantomData;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use larp_shader::{Container, FourCC};
use windows::Win32::Foundation::{CloseHandle, E_FAIL, HANDLE};
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32G32B32_FLOAT, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::{Interface, PCSTR, w};

pub(crate) const NVAPI_EXTN_REGISTER: u32 = 127;
pub(crate) const NVAPI_EXTN_SPACE: u32 = 99;
pub(crate) const NVAPI_BUILD_FLAG_ALLOW_DATA_ACCESS_EX: u32 = 0x200;
pub(crate) const NV_EXTN_OP_RT_COMMITTED_TRIANGLE_OBJECT_POSITIONS: u32 = 98;

/// Function IDs from `nvapi_interface.h`.
const ID_INITIALIZE: u32 = 0x0150_E828;
const ID_SET_EXTN_SLOT_SPACE_LOCAL: u32 = 0x43d8_67c0;
const ID_IS_OP_SUPPORTED: u32 = 0x3dfa_cec8;
const ID_GET_RTAS_PREBUILD_EX: u32 = 0x8d02_5b77;
const ID_BUILD_RTAS_EX: u32 = 0xe24e_ad45;

type QueryInterfaceFn = unsafe extern "C" fn(u32) -> *mut c_void;
type InitializeFn = unsafe extern "C" fn() -> i32;
type IsOpSupportedFn = unsafe extern "C" fn(*mut c_void, u32, *mut u8) -> i32;
type SetSlotSpaceFn = unsafe extern "C" fn(*mut c_void, u32, u32) -> i32;
type GetPrebuildExFn = unsafe extern "C" fn(*mut c_void, *mut NvGetPrebuildExParams) -> i32;
type BuildRtasExFn = unsafe extern "C" fn(*mut c_void, *const NvBuildRtasExParams) -> i32;

struct NvCore {
    query_interface: QueryInterfaceFn,
}

struct RtApi {
    local: SetSlotSpaceFn,
    op_supported: Option<IsOpSupportedFn>,
    prebuild: GetPrebuildExFn,
    build: BuildRtasExFn,
}

fn parse_env_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

pub(crate) fn native_rt_requested() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let asked = std::env::var("LARP_RT_NVAPI_NATIVE")
            .ok()
            .and_then(|v| parse_env_bool(&v));
        let on = asked.unwrap_or(!crate::vendor::runs_under_wine()) && !crate::full_pt::enabled();
        tracing::info!(on, "host ray tracing: native NVAPI op98 triangle-vertex fetch (LARP_RT_NVAPI_NATIVE)");
        on
    })
}

pub(crate) fn elide_copies_requested() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("LARP_RT_NVAPI_ELIDE_COPIES")
            .ok()
            .and_then(|v| parse_env_bool(&v))
            .unwrap_or(true);
        tracing::info!(on, "host ray tracing: elide BLAS position copies under NVAPI op98 (LARP_RT_NVAPI_ELIDE_COPIES)");
        on
    })
}

fn core() -> Option<&'static NvCore> {
    static CORE: OnceLock<Option<NvCore>> = OnceLock::new();
    CORE.get_or_init(|| {
        // SAFETY: `LoadLibraryExW` with `LOAD_LIBRARY_SEARCH_SYSTEM32` and a static wide literal;
        // `GetProcAddress` with a NUL-terminated ASCII literal.
        unsafe {
            let dll = LoadLibraryExW(w!("nvapi64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let qi_raw = GetProcAddress(dll, PCSTR::from_raw(c"nvapi_QueryInterface".as_ptr().cast()))?;
            let query_interface =
                std::mem::transmute::<unsafe extern "system" fn() -> isize, QueryInterfaceFn>(qi_raw);
            let init_raw = query_interface(ID_INITIALIZE);
            if init_raw.is_null() {
                return None;
            }
            let init = std::mem::transmute::<*mut c_void, InitializeFn>(init_raw);
            if init() != 0 {
                tracing::warn!("NvAPI_Initialize failed");
                return None;
            }
            Some(NvCore { query_interface })
        }
    })
    .as_ref()
}

fn query_interface(id: u32) -> Option<*const c_void> {
    let c = core()?;
    // SAFETY: `nvapi_QueryInterface` returns a static entry point or null.
    let p = unsafe { (c.query_interface)(id) };
    (!p.is_null()).then_some(p.cast_const())
}

fn rt_api() -> Option<&'static RtApi> {
    static RT: OnceLock<Option<RtApi>> = OnceLock::new();
    RT.get_or_init(|| {
        // SAFETY: each ID names the published NVAPI D3D12 RT signature.
        unsafe {
            Some(RtApi {
                local: std::mem::transmute::<*const c_void, SetSlotSpaceFn>(query_interface(
                    ID_SET_EXTN_SLOT_SPACE_LOCAL,
                )?),
                op_supported: query_interface(ID_IS_OP_SUPPORTED)
                    .map(|p| std::mem::transmute::<*const c_void, IsOpSupportedFn>(p)),
                prebuild: std::mem::transmute::<*const c_void, GetPrebuildExFn>(query_interface(
                    ID_GET_RTAS_PREBUILD_EX,
                )?),
                build: std::mem::transmute::<*const c_void, BuildRtasExFn>(query_interface(ID_BUILD_RTAS_EX)?),
            })
        }
    })
    .as_ref()
}

#[repr(C)]
#[derive(Clone, Copy)]
union NvGeometryDescExData {
    triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC,
    aabbs: D3D12_RAYTRACING_GEOMETRY_AABBS_DESC,
    raw: [u8; 240],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NvGeometryDescEx {
    geom_type: u32,
    flags: u32,
    data: NvGeometryDescExData,
}

const _: () = assert!(size_of::<NvGeometryDescEx>() == 248);

#[repr(C)]
#[derive(Clone, Copy)]
struct NvBuildRtasInputsEx {
    ty: i32,
    flags: u32,
    num_descs: u32,
    descs_layout: i32,
    geometry_desc_stride_in_bytes: u32,
    descs_or_instances: u64,
}

#[repr(C)]
struct NvGetPrebuildExParams {
    version: u32,
    p_desc: *const NvBuildRtasInputsEx,
    p_info: *mut D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO,
}

const NV_GET_PREBUILD_EX_VER1: u32 = (size_of::<NvGetPrebuildExParams>() as u32) | (1 << 16);
const _: () = assert!(size_of::<NvBuildRtasInputsEx>() == 32);
const _: () = assert!(size_of::<NvGetPrebuildExParams>() == 24);
const _: () = assert!(NV_GET_PREBUILD_EX_VER1 == 0x0001_0018);

#[repr(C)]
#[derive(Clone, Copy)]
struct NvBuildRtasDescEx {
    dest: u64,
    inputs: NvBuildRtasInputsEx,
    source: u64,
    scratch: u64,
}

const _: () = assert!(size_of::<NvBuildRtasDescEx>() == 56);

#[repr(C)]
struct NvBuildRtasExParams {
    version: u32,
    p_desc: *const NvBuildRtasDescEx,
    num_postbuild_info_descs: u32,
    p_postbuild_info_descs: *const D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC,
}

const NV_BUILD_RTAS_EX_VER1: u32 = (size_of::<NvBuildRtasExParams>() as u32) | (1 << 16);
const _: () = assert!(size_of::<NvBuildRtasExParams>() == 32);
const _: () = assert!(NV_BUILD_RTAS_EX_VER1 == 0x0001_0020);

#[repr(C)]
#[derive(Clone, Copy)]
struct RtInstanceDesc {
    transform: [[f32; 4]; 3],
    id_and_mask: u32,
    contrib_and_flags: u32,
    accel: u64,
}

pub(crate) struct ExtnSlotGuard<'a> {
    device: &'a ID3D12Device,
    local: SetSlotSpaceFn,
    _thread: PhantomData<std::rc::Rc<()>>,
}

impl Drop for ExtnSlotGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: resets the thread-local NVAPI extension slot registration on the live device.
        unsafe { (self.local)(self.device.as_raw(), u32::MAX, 0) };
    }
}

pub(crate) fn enter_extn_slot_space(
    device: &ID3D12Device,
    reg: u32,
    space: u32,
) -> windows::core::Result<ExtnSlotGuard<'_>> {
    let local = rt_api().ok_or(E_FAIL)?.local;
    // SAFETY: caller holds `device` live across PSO creation on the current thread.
    if unsafe { local(device.as_raw(), reg, space) } != 0 {
        return Err(E_FAIL.into());
    }
    Ok(ExtnSlotGuard { device, local, _thread: PhantomData })
}

fn convert_geometry_desc(g: &D3D12_RAYTRACING_GEOMETRY_DESC) -> NvGeometryDescEx {
    let mut entry = NvGeometryDescEx {
        geom_type: g.Type.0 as u32,
        flags: g.Flags.0 as u32,
        data: NvGeometryDescExData { raw: [0; 240] },
    };
    if g.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES {
        // SAFETY: checked `Type == TRIANGLES`.
        entry.data.triangles = unsafe { g.Anonymous.Triangles };
    } else if g.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS {
        // SAFETY: checked `Type == PROCEDURAL_PRIMITIVE_AABBS`.
        entry.data.aabbs = unsafe { g.Anonymous.AABBs };
    }
    entry
}

fn with_nv_geometries<R>(geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC], f: impl FnOnce(&[NvGeometryDescEx]) -> R) -> R {
    if geometries.len() <= 4 {
        let mut stack = [NvGeometryDescEx {
            geom_type: 0,
            flags: 0,
            data: NvGeometryDescExData { raw: [0; 240] },
        }; 4];
        for (dst, src) in stack.iter_mut().zip(geometries) {
            *dst = convert_geometry_desc(src);
        }
        f(&stack[..geometries.len()])
    } else {
        let heap: Vec<NvGeometryDescEx> = geometries.iter().map(convert_geometry_desc).collect();
        f(&heap)
    }
}

pub(crate) fn prebuild_blas_ex(
    device: &ID3D12Device5,
    flags: u32,
    geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC],
    info: &mut D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO,
) -> bool {
    if geometries.is_empty() || geometries.iter().any(|g| g.Type != D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES) {
        return false;
    }
    let Some(prebuild_ex) = rt_api().map(|nv| nv.prebuild) else {
        return false;
    };
    with_nv_geometries(geometries, |nv_geoms| {
        let nv_inputs = NvBuildRtasInputsEx {
            ty: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL.0,
            flags: flags | NVAPI_BUILD_FLAG_ALLOW_DATA_ACCESS_EX,
            num_descs: nv_geoms.len() as u32,
            descs_layout: D3D12_ELEMENTS_LAYOUT_ARRAY.0,
            geometry_desc_stride_in_bytes: size_of::<NvGeometryDescEx>() as u32,
            descs_or_instances: nv_geoms.as_ptr() as u64,
        };
        let mut params = NvGetPrebuildExParams {
            version: NV_GET_PREBUILD_EX_VER1,
            p_desc: &raw const nv_inputs,
            p_info: info as *mut _,
        };
        // SAFETY: `device` is a live `ID3D12Device5`; all referenced structs outlive the call.
        unsafe { prebuild_ex(device.as_raw(), &raw mut params) == 0 }
    })
}

pub(crate) fn build_blas_ex(
    list: &ID3D12GraphicsCommandList4,
    desc: &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC,
    postbuild: Option<&D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC>,
) -> bool {
    let Some(build_ex) = rt_api().map(|nv| nv.build) else {
        return false;
    };
    if desc.Inputs.Type != D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL {
        return false;
    }
    let count = desc.Inputs.NumDescs as usize;
    let invoke = |nv_geoms: &[NvGeometryDescEx]| -> bool {
        if nv_geoms.is_empty()
            || nv_geoms
                .iter()
                .any(|g| g.geom_type != D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES.0 as u32)
        {
            return false;
        }
        let nv_inputs = NvBuildRtasInputsEx {
            ty: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL.0,
            flags: (desc.Inputs.Flags.0 as u32) | NVAPI_BUILD_FLAG_ALLOW_DATA_ACCESS_EX,
            num_descs: nv_geoms.len() as u32,
            descs_layout: D3D12_ELEMENTS_LAYOUT_ARRAY.0,
            geometry_desc_stride_in_bytes: size_of::<NvGeometryDescEx>() as u32,
            descs_or_instances: nv_geoms.as_ptr() as u64,
        };
        let desc_ex = NvBuildRtasDescEx {
            dest: desc.DestAccelerationStructureData,
            inputs: nv_inputs,
            source: desc.SourceAccelerationStructureData,
            scratch: desc.ScratchAccelerationStructureData,
        };
        let (num_post, p_post) = match postbuild {
            Some(p) => (1u32, p as *const _),
            None => (0u32, null()),
        };
        let params = NvBuildRtasExParams {
            version: NV_BUILD_RTAS_EX_VER1,
            p_desc: &raw const desc_ex,
            num_postbuild_info_descs: num_post,
            p_postbuild_info_descs: p_post,
        };
        // SAFETY: `list` is an open `ID3D12GraphicsCommandList4`; all structs outlive the call.
        unsafe { build_ex(list.as_raw(), &raw const params) == 0 }
    };
    if count == 0 {
        return false;
    }
    if desc.Inputs.DescsLayout == D3D12_ELEMENTS_LAYOUT_ARRAY {
        // SAFETY: `desc.Inputs` is a valid bottom-level ARRAY description of `count` elements.
        let ptr = unsafe { desc.Inputs.Anonymous.pGeometryDescs };
        if ptr.is_null() {
            return false;
        }
        // SAFETY: caller guarantees `pGeometryDescs` points to `count` initialized geometry descs.
        let geoms = unsafe { std::slice::from_raw_parts(ptr, count) };
        with_nv_geometries(geoms, invoke)
    } else if desc.Inputs.DescsLayout == D3D12_ELEMENTS_LAYOUT_ARRAY_OF_POINTERS {
        // SAFETY: `desc.Inputs` is a valid bottom-level ARRAY_OF_POINTERS description.
        let ptrs = unsafe { desc.Inputs.Anonymous.ppGeometryDescs };
        if ptrs.is_null() {
            return false;
        }
        // SAFETY: caller guarantees `ppGeometryDescs` points to `count` valid geometry pointers.
        let slice = unsafe { std::slice::from_raw_parts(ptrs, count) };
        let mut heap = Vec::with_capacity(count);
        for &p in slice {
            if p.is_null() {
                return false;
            }
            // SAFETY: non-null entry in `ppGeometryDescs`.
            heap.push(convert_geometry_desc(unsafe { &*p }));
        }
        invoke(&heap)
    } else {
        false
    }
}

/// Checks whether a DXIL container's `PSV0` resource table binds the NVAPI
/// shader-extension UAV (`u127, space99`).
pub(crate) fn dxil_uses_nvapi_extn(dxil: &[u8]) -> bool {
    dxil_uses_extn_slot(dxil, NVAPI_EXTN_REGISTER, NVAPI_EXTN_SPACE)
}

/// Builds a temporary validation root signature directly from a compute DXIL
/// container's `PSV0` resource bindings (including `u127, space99`) for offline
/// `CreateComputePipelineState` validation.
pub(crate) fn offline_validation_root_signature(
    device: &ID3D12Device,
    dxil: &[u8],
) -> windows::core::Result<ID3D12RootSignature> {
    let c = Container::parse(dxil).map_err(|_| windows::core::Error::from_hresult(E_FAIL))?;
    let psv = c
        .part(FourCC::PSV0)
        .ok_or_else(|| windows::core::Error::from_hresult(E_FAIL))?
        .data;
    let word = |at: usize| -> windows::core::Result<u32> {
        let bytes = psv
            .get(at..at + 4)
            .ok_or_else(|| windows::core::Error::from_hresult(E_FAIL))?;
        Ok(u32::from_le_bytes(bytes.try_into().expect("4 bytes")))
    };
    let info = word(0)? as usize;
    let count = word(4 + info)? as usize;
    let stride = if count == 0 { 24 } else { word(8 + info)? as usize };
    if count > 0 && stride < 16 {
        return Err(E_FAIL.into());
    }

    let mut params: Vec<D3D12_ROOT_PARAMETER1> = Vec::new();
    let mut ranges: Vec<Box<D3D12_DESCRIPTOR_RANGE1>> = Vec::new();
    for i in 0..count {
        let at = 12 + info + i * stride;
        let kind = word(at)?;
        let space = word(at + 4)?;
        let lower = word(at + 8)?;
        let upper = word(at + 12)?;
        if upper < lower || upper - lower >= 256 {
            return Err(E_FAIL.into());
        }
        let num = upper - lower + 1;
        match kind {
            1 => {
                ranges.push(Box::new(D3D12_DESCRIPTOR_RANGE1 {
                    RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER,
                    NumDescriptors: num,
                    BaseShaderRegister: lower,
                    RegisterSpace: space,
                    Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE,
                    OffsetInDescriptorsFromTableStart: 0,
                }));
                let range: *const D3D12_DESCRIPTOR_RANGE1 = &**ranges.last().expect("pushed");
                params.push(D3D12_ROOT_PARAMETER1 {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                            NumDescriptorRanges: 1,
                            pDescriptorRanges: range,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                });
            }
            2 => {
                for r in lower..=upper {
                    params.push(D3D12_ROOT_PARAMETER1 {
                        ParameterType: D3D12_ROOT_PARAMETER_TYPE_CBV,
                        Anonymous: D3D12_ROOT_PARAMETER1_0 {
                            Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                                ShaderRegister: r,
                                RegisterSpace: space,
                                Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
                            },
                        },
                        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                    });
                }
            }
            4 => {
                for r in lower..=upper {
                    params.push(D3D12_ROOT_PARAMETER1 {
                        ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
                        Anonymous: D3D12_ROOT_PARAMETER1_0 {
                            Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                                ShaderRegister: r,
                                RegisterSpace: space,
                                Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE,
                            },
                        },
                        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                    });
                }
            }
            3 | 5 => {
                ranges.push(Box::new(D3D12_DESCRIPTOR_RANGE1 {
                    RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                    NumDescriptors: num,
                    BaseShaderRegister: lower,
                    RegisterSpace: space,
                    Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE,
                    OffsetInDescriptorsFromTableStart: 0,
                }));
                let range: *const D3D12_DESCRIPTOR_RANGE1 = &**ranges.last().expect("pushed");
                params.push(D3D12_ROOT_PARAMETER1 {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                            NumDescriptorRanges: 1,
                            pDescriptorRanges: range,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                });
            }
            6..=9 => {
                ranges.push(Box::new(D3D12_DESCRIPTOR_RANGE1 {
                    RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
                    NumDescriptors: num,
                    BaseShaderRegister: lower,
                    RegisterSpace: space,
                    Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE,
                    OffsetInDescriptorsFromTableStart: 0,
                }));
                let range: *const D3D12_DESCRIPTOR_RANGE1 = &**ranges.last().expect("pushed");
                params.push(D3D12_ROOT_PARAMETER1 {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                    Anonymous: D3D12_ROOT_PARAMETER1_0 {
                        DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                            NumDescriptorRanges: 1,
                            pDescriptorRanges: range,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                });
            }
            _ => return Err(E_FAIL.into()),
        }
    }

    let ver = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: params.len() as u32,
                pParameters: if params.is_empty() { null() } else { params.as_ptr() },
                NumStaticSamplers: 0,
                pStaticSamplers: null(),
                Flags: D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
                    | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED,
            },
        },
    };
    // SAFETY: all referenced root parameters and descriptor ranges outlive serialization.
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        D3D12SerializeVersionedRootSignature(&ver, &mut blob, None)?;
        let blob = blob.ok_or_else(|| windows::core::Error::from_hresult(E_FAIL))?;
        let rs_bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, rs_bytes)
    }
}

fn dxil_uses_extn_slot(dxil: &[u8], reg: u32, space: u32) -> bool {
    let Ok(c) = Container::parse(dxil) else {
        return false;
    };
    let Some(psv) = c.part(FourCC::PSV0).map(|p| p.data) else {
        return false;
    };
    let word = |at: usize| -> Option<u32> {
        let bytes = psv.get(at..at + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    };
    let Some(info) = word(0).map(|w| w as usize) else {
        return false;
    };
    let Some(count) = word(4 + info).map(|w| w as usize) else {
        return false;
    };
    if count == 0 {
        return false;
    }
    let Some(stride) = word(8 + info).map(|w| w as usize) else {
        return false;
    };
    if stride < 16 {
        return false;
    }
    for i in 0..count {
        let at = 12 + info + i * stride;
        let (Some(kind), Some(b_space), Some(lower), Some(upper)) =
            (word(at), word(at + 4), word(at + 8), word(at + 12))
        else {
            return false;
        };
        if matches!(kind, 6..=9) && b_space == space && lower <= reg && reg <= upper {
            return true;
        }
    }
    false
}

struct EventGuard(HANDLE);

impl Drop for EventGuard {
    fn drop(&mut self) {
        // SAFETY: owns a live Win32 event handle returned by `CreateEventW`.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

unsafe fn wait_fence(queue: &ID3D12CommandQueue, fence: &ID3D12Fence, event: HANDLE) -> Result<(), String> {
    // SAFETY: caller ensures `queue`, `fence`, and `event` are live handles.
    unsafe {
        queue.Signal(fence, 1).map_err(|e| format!("Signal: {e}"))?;
        if fence.GetCompletedValue() >= 1 {
            return Ok(());
        }
        if fence.SetEventOnCompletion(1, event).is_ok() {
            WaitForSingleObject(event, INFINITE);
        } else {
            while fence.GetCompletedValue() < 1 {
                std::thread::yield_now();
            }
        }
        Ok(())
    }
}

fn decode_b64(src: &str) -> Vec<u8> {
    let val = |b: u8| -> u8 {
        match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => 0,
        }
    };
    let bytes = src.as_bytes();
    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    for chunk in bytes.chunks_exact(4) {
        let a = val(chunk[0]);
        let b = val(chunk[1]);
        let c = val(chunk[2]);
        let d = val(chunk[3]);
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            out.push((b << 4) | (c >> 2));
        }
        if chunk[3] != b'=' {
            out.push((c << 6) | d);
        }
    }
    out
}

const NVAPI_OP98_PROBE_DXIL_B64: &str = concat!(
    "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",
    "tMQ87MQsgYIAAAAAAAAAAA==",
);

fn create_probe_buffer(
    device: &ID3D12Device,
    heap_type: D3D12_HEAP_TYPE,
    size: u64,
    flags: D3D12_RESOURCE_FLAGS,
    state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource, String> {
    let heap = D3D12_HEAP_PROPERTIES { Type: heap_type, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: size.max(256),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
    };
    let mut res: Option<ID3D12Resource> = None;
    // SAFETY: `heap`, `desc`, and `res` are valid for the duration of the call.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut res) }
        .map_err(|e| format!("CreateCommittedResource: {e}"))?;
    res.ok_or_else(|| "CreateCommittedResource returned null".to_owned())
}

fn boot_self_test_rt_positions(device: &ID3D12Device) -> bool {
    let Some(nv) = rt_api() else { return false };
    if let Some(is_op) = nv.op_supported {
        let mut op98_ok = 0u8;
        // SAFETY: `device.as_raw()` is a live `ID3D12Device`; `op98_ok` is a valid out byte.
        let status = unsafe { is_op(device.as_raw(), NV_EXTN_OP_RT_COMMITTED_TRIANGLE_OBJECT_POSITIONS, &raw mut op98_ok) };
        if status != 0 || op98_ok == 0 {
            tracing::info!(status, op98_ok, "host device: NVAPI shader extension op98 unavailable");
            return false;
        }
    }
    let Ok(device5) = device.cast::<ID3D12Device5>() else {
        return false;
    };

    let tri: [[f32; 3]; 3] = [
        [2.1234567_f32, 0.11111111_f32, 1.4142135_f32],
        [2.9876542_f32, 0.22222222_f32, 1.7320508_f32],
        [2.5555556_f32, 0.9191919_f32, 1.618034_f32],
    ];

    let dxil = decode_b64(NVAPI_OP98_PROBE_DXIL_B64);
    let ok = run_probe_dxil(device, &device5, &dxil, 0, &tri, None).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "host device: NVAPI op98 RT self-test failed");
        false
    });

    tracing::info!(self_test_0ulp = ok, "host device: NVAPI op98 RT triangle-vertex fetch boot probe");
    ok
}

fn run_probe_dxil(
    device: &ID3D12Device,
    device5: &ID3D12Device5,
    dxil: &[u8],
    extn_reg: u32,
    tri: &[[f32; 3]; 3],
    pre_transform: Option<&[[f32; 4]; 3]>,
) -> Result<bool, String> {
    let vb = create_probe_buffer(
        device,
        D3D12_HEAP_TYPE_UPLOAD,
        256,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    )?;
    let tf_up = create_probe_buffer(
        device,
        D3D12_HEAP_TYPE_UPLOAD,
        256,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    )?;
    let inst_up = create_probe_buffer(
        device,
        D3D12_HEAP_TYPE_UPLOAD,
        256,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    )?;
    let ray_up = create_probe_buffer(
        device,
        D3D12_HEAP_TYPE_UPLOAD,
        256,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_GENERIC_READ,
    )?;
    let blas = create_probe_buffer(
        device,
        D3D12_HEAP_TYPE_DEFAULT,
        65536,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
    )?;
    let tlas = create_probe_buffer(
        device,
        D3D12_HEAP_TYPE_DEFAULT,
        65536,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
    )?;
    let scratch = create_probe_buffer(
        device,
        D3D12_HEAP_TYPE_DEFAULT,
        131072,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
    )?;
    let out_uav = create_probe_buffer(
        device,
        D3D12_HEAP_TYPE_DEFAULT,
        256,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
    )?;
    let out_rb = create_probe_buffer(
        device,
        D3D12_HEAP_TYPE_READBACK,
        256,
        D3D12_RESOURCE_FLAG_NONE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    )?;

    // SAFETY: self-contained temporary compute probe on the live `device`.
    unsafe {
        let mut p = null_mut();
        vb.Map(0, None, Some(&mut p)).map_err(|e| format!("Map vb: {e}"))?;
        std::ptr::copy_nonoverlapping(tri.as_ptr().cast::<f32>(), p.cast::<f32>(), 9);
        vb.Unmap(0, None);

        let transform_va = if let Some(tf) = pre_transform {
            let mut tp = null_mut();
            tf_up.Map(0, None, Some(&mut tp)).map_err(|e| format!("Map tf_up: {e}"))?;
            std::ptr::copy_nonoverlapping(tf.as_ptr().cast::<f32>(), tp.cast::<f32>(), 12);
            tf_up.Unmap(0, None);
            tf_up.GetGPUVirtualAddress()
        } else {
            0
        };

        let inst = RtInstanceDesc {
            transform: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
            id_and_mask: 0xFF << 24,
            contrib_and_flags: 0,
            accel: blas.GetGPUVirtualAddress(),
        };
        let mut ip = null_mut();
        inst_up.Map(0, None, Some(&mut ip)).map_err(|e| format!("Map inst_up: {e}"))?;
        std::ptr::write(ip.cast::<RtInstanceDesc>(), inst);
        inst_up.Unmap(0, None);

        let expected: [[f32; 3]; 3] = match pre_transform {
            Some(tf) => std::array::from_fn(|v| {
                let src = tri[v];
                std::array::from_fn(|r| {
                    tf[r][0] * src[0] + tf[r][1] * src[1] + tf[r][2] * src[2] + tf[r][3]
                })
            }),
            None => *tri,
        };
        let cx = (expected[0][0] + expected[1][0] + expected[2][0]) / 3.0;
        let cy = (expected[0][1] + expected[1][1] + expected[2][1]) / 3.0;
        let ray_data: [f32; 8] = [cx, cy, 0.0, 0.001, 0.0, 0.0, 1.0, 100.0];
        let mut rp = null_mut();
        ray_up.Map(0, None, Some(&mut rp)).map_err(|e| format!("Map ray_up: {e}"))?;
        std::ptr::copy_nonoverlapping(ray_data.as_ptr(), rp.cast::<f32>(), 8);
        ray_up.Unmap(0, None);

        let geom = D3D12_RAYTRACING_GEOMETRY_DESC {
            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
            Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_NONE,
            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                    Transform3x4: transform_va,
                    IndexFormat: DXGI_FORMAT_UNKNOWN,
                    VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                    IndexCount: 0,
                    VertexCount: 3,
                    IndexBuffer: 0,
                    VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                        StartAddress: vb.GetGPUVirtualAddress(),
                        StrideInBytes: 12,
                    },
                },
            },
        };
        let build_flags = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32;
        let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        if !prebuild_blas_ex(device5, build_flags, std::slice::from_ref(&geom), &mut info)
            || info.ResultDataMaxSizeInBytes > 65536
            || info.ScratchDataSizeInBytes > 65536
        {
            return Ok(false);
        }
        let tlas_inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
            Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
            NumDescs: 1,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                InstanceDescs: inst_up.GetGPUVirtualAddress(),
            },
        };
        let mut tlas_info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        device5.GetRaytracingAccelerationStructurePrebuildInfo(&tlas_inputs, &mut tlas_info);
        if tlas_info.ResultDataMaxSizeInBytes > 65536 || tlas_info.ScratchDataSizeInBytes > 65536 {
            return Ok(false);
        }

        let range = [D3D12_DESCRIPTOR_RANGE1 {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
            NumDescriptors: 1,
            BaseShaderRegister: extn_reg,
            RegisterSpace: NVAPI_EXTN_SPACE,
            Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE,
            OffsetInDescriptorsFromTableStart: 0,
        }];
        let params = [
            D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
                Anonymous: D3D12_ROOT_PARAMETER1_0 {
                    Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                        ShaderRegister: 0,
                        RegisterSpace: 0,
                        Flags: D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
                Anonymous: D3D12_ROOT_PARAMETER1_0 {
                    Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                        ShaderRegister: 1,
                        RegisterSpace: 0,
                        Flags: D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                Anonymous: D3D12_ROOT_PARAMETER1_0 {
                    Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                        ShaderRegister: 0,
                        RegisterSpace: 0,
                        Flags: D3D12_ROOT_DESCRIPTOR_FLAG_NONE,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER1_0 {
                    Constants: D3D12_ROOT_CONSTANTS {
                        ShaderRegister: 0,
                        RegisterSpace: 0,
                        Num32BitValues: 1,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER1_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                        NumDescriptorRanges: 1,
                        pDescriptorRanges: range.as_ptr(),
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let ver = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
            Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
            Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
                Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                    NumParameters: params.len() as u32,
                    pParameters: params.as_ptr(),
                    NumStaticSamplers: 0,
                    pStaticSamplers: null(),
                    Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
                },
            },
        };
        let mut blob: Option<ID3DBlob> = None;
        D3D12SerializeVersionedRootSignature(&ver, &mut blob, None).map_err(|e| format!("SerializeRS: {e}"))?;
        let blob = blob.ok_or_else(|| "missing root sig blob".to_owned())?;
        let rs_bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, rs_bytes).map_err(|e| format!("CreateRS: {e}"))?;
        let pso_desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: dxil.as_ptr().cast(),
                BytecodeLength: dxil.len(),
            },
            ..Default::default()
        };
        let pso: ID3D12PipelineState = {
            let _guard = enter_extn_slot_space(device, extn_reg, NVAPI_EXTN_SPACE)
                .map_err(|e| format!("enter_extn: {e}"))?;
            device.CreateComputePipelineState(&pso_desc).map_err(|e| format!("CreatePSO: {e}"))?
        };

        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_COMPUTE,
                ..Default::default()
            })
            .map_err(|e| format!("CreateQueue: {e}"))?;
        let alloc: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COMPUTE)
            .map_err(|e| format!("CreateAlloc: {e}"))?;
        let list: ID3D12GraphicsCommandList4 = device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COMPUTE, &alloc, None::<&ID3D12PipelineState>)
            .map_err(|e| format!("CreateList: {e}"))?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(|e| format!("CreateFence: {e}"))?;
        let event = EventGuard(CreateEventW(None, false, false, None).map_err(|e| format!("CreateEventW: {e}"))?);

        let heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 1,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .map_err(|e| format!("CreateHeap: {e}"))?;
        device.CreateUnorderedAccessView(
            None::<&ID3D12Resource>,
            None::<&ID3D12Resource>,
            Some(&D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_UNKNOWN,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV {
                        FirstElement: 0,
                        NumElements: 1,
                        StructureByteStride: 256,
                        CounterOffsetInBytes: 0,
                        Flags: D3D12_BUFFER_UAV_FLAG_NONE,
                    },
                },
            }),
            heap.GetCPUDescriptorHandleForHeapStart(),
        );

        let blas_desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: blas.GetGPUVirtualAddress(),
            Inputs: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
                Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
                NumDescs: 1,
                DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                    pGeometryDescs: &raw const geom,
                },
            },
            SourceAccelerationStructureData: 0,
            ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
        };
        if !build_blas_ex(&list, &blas_desc, None) {
            return Ok(false);
        }
        let uav_bar = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::transmute_copy(&blas),
                }),
            },
        };
        list.ResourceBarrier(&[uav_bar]);
        let tdesc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: tlas.GetGPUVirtualAddress(),
            Inputs: tlas_inputs,
            SourceAccelerationStructureData: 0,
            ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress() + 65536,
        };
        list.BuildRaytracingAccelerationStructure(&tdesc, None);
        let tlas_bar = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::transmute_copy(&tlas),
                }),
            },
        };
        list.ResourceBarrier(&[tlas_bar]);

        list.SetDescriptorHeaps(&[Some(heap.clone())]);
        list.SetComputeRootSignature(&root);
        list.SetPipelineState(&pso);
        list.SetComputeRootShaderResourceView(0, tlas.GetGPUVirtualAddress());
        list.SetComputeRootShaderResourceView(1, ray_up.GetGPUVirtualAddress());
        list.SetComputeRootUnorderedAccessView(2, out_uav.GetGPUVirtualAddress());
        let count = 1u32;
        list.SetComputeRoot32BitConstants(3, 1, (&raw const count).cast(), 0);
        list.SetComputeRootDescriptorTable(4, heap.GetGPUDescriptorHandleForHeapStart());
        list.Dispatch(1, 1, 1);

        let out_bar = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::transmute_copy(&out_uav),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
                }),
            },
        };
        list.ResourceBarrier(&[out_bar]);
        list.CopyBufferRegion(&out_rb, 0, &out_uav, 0, 80);
        list.Close().map_err(|e| format!("Close: {e}"))?;

        let cmd: ID3D12CommandList = list.cast().map_err(|e| format!("cast: {e}"))?;
        queue.ExecuteCommandLists(&[Some(cmd)]);
        wait_fence(&queue, &fence, event.0)?;

        let mut out_ptr = null_mut();
        out_rb
            .Map(0, Some(&D3D12_RANGE { Begin: 0, End: 80 }), Some(&mut out_ptr))
            .map_err(|e| format!("Map out_rb: {e}"))?;
        let words = std::slice::from_raw_parts(out_ptr.cast::<u32>(), 20);
        let st = words[0];
        let hit = (st & 0x8000_0000) != 0;
        let prim = st & 0xFFFF;
        let cand_seen = ((st >> 16) & 1) != 0;
        let mut matched = hit && prim == 0 && cand_seen;
        for (v, vert) in expected.iter().enumerate() {
            for (c, comp) in vert.iter().enumerate() {
                let exp = comp.to_bits();
                if words[1 + v * 3 + c] != exp || words[10 + v * 3 + c] != exp {
                    matched = false;
                }
            }
        }
        out_rb.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        Ok(matched && device.GetDeviceRemovedReason().is_ok())
    }
}

static QUALIFIED: OnceLock<bool> = OnceLock::new();

/// Qualifies NVAPI op98 native triangle-vertex fetch on `device`, running the
/// 1-triangle 0-ULP GPU self-test once per process.
pub(crate) fn op98_qualified(device: &ID3D12Device) -> bool {
    *QUALIFIED.get_or_init(|| {
        if !crate::vendor::selected()
            || crate::shader_cache::offline_warp()
            || !crate::vendor::nvidia()
            || crate::vendor::runs_under_wine()
            || crate::full_pt::enabled()
            || !native_rt_requested()
        {
            return false;
        }
        boot_self_test_rt_positions(device)
    })
}

#[inline]
pub(crate) fn warm(device: &ID3D12Device) -> bool {
    op98_qualified(device)
}

/// Checks whether NVAPI op98 is qualified on an already-selected host adapter.
/// Never initiates hardware adapter selection during device-free offline
/// `larp translate`.
pub(crate) fn op98_qualified_on_selected_host() -> bool {
    if let Some(&q) = QUALIFIED.get() {
        return q;
    }
    if !crate::vendor::selected() || crate::shader_cache::offline_warp() {
        return false;
    }
    if !crate::vendor::nvidia()
        || crate::vendor::runs_under_wine()
        || crate::full_pt::enabled()
        || !native_rt_requested()
    {
        return *QUALIFIED.get_or_init(|| false);
    }
    let Some(host) = crate::host::host() else {
        return false;
    };
    op98_qualified(&host.device)
}

pub(crate) fn null_extn_view(heap: &crate::descriptor::host::HostHeap, index: u32) {
    heap.null_nvapi_extn_uav_at(index);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_dxil_decodes_and_psv0_detector_matches_extn_slot() {
        let probe = decode_b64(NVAPI_OP98_PROBE_DXIL_B64);
        assert!(Container::parse(&probe).is_ok());
        assert!(dxil_uses_extn_slot(&probe, 0, NVAPI_EXTN_SPACE));
        assert!(!dxil_uses_nvapi_extn(&probe));
        assert_eq!(parse_env_bool("1"), Some(true));
        assert_eq!(parse_env_bool("true"), Some(true));
        assert_eq!(parse_env_bool("off"), Some(false));
        assert_eq!(parse_env_bool("0"), Some(false));
        assert_eq!(parse_env_bool("auto"), None);
    }

    #[test]
    fn live_gpu_nvapi_op98_boot_self_test_and_pretransform() {
        let Ok(host) = crate::host::offline_host() else {
            return;
        };
        if !crate::vendor::nvidia() || crate::vendor::runs_under_wine() {
            assert!(!op98_qualified(&host.device));
            return;
        }
        assert!(
            op98_qualified(&host.device),
            "NVAPI op98 0-ULP boot self-test failed on native hardware"
        );
        let device5 = host.device.cast::<ID3D12Device5>().expect("ID3D12Device5");
        let dxil = decode_b64(NVAPI_OP98_PROBE_DXIL_B64);
        let tri: [[f32; 3]; 3] = [
            [1.25_f32, 0.5_f32, 2.0_f32],
            [2.75_f32, 0.25_f32, 2.5_f32],
            [1.75_f32, 1.5_f32, 1.75_f32],
        ];
        // Verify BLAS Transform3x4 is baked into hardware RTAS object-space vertices at 0-ULP,
        // matching `TRIANGLES` (`placed(...)` in `rt.rs`).
        let tf: [[f32; 4]; 3] = [
            [2.0, 0.0, 0.0, 0.5],
            [0.0, 1.5, 0.0, -0.25],
            [0.0, 0.0, 0.5, 1.0],
        ];
        assert!(
            run_probe_dxil(&host.device, &device5, &dxil, 0, &tri, Some(&tf)).expect("pretransform probe"),
            "NVAPI op98 Transform3x4 object-space vertices differed from exact transform"
        );
    }

    #[test]
    fn live_gpu_compiled_nvidia_op98_sidecars_create_pso() {
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap();
        let sidecar_dir = repo.join("target").join("nvidia-op98");
        if !sidecar_dir.is_dir() {
            return;
        }
        let Ok(host) = crate::host::offline_host() else {
            return;
        };
        if !crate::vendor::nvidia() || crate::vendor::runs_under_wine() {
            return;
        }
        assert!(op98_qualified(&host.device), "NVAPI op98 must qualify on native hardware");
        let check_host = crate::shader_cache::pipeline_host().expect("offline pipeline host");
        let stems = [
            "08e50a381bf0a55d.compute.dxil",
            "0fa0a1fcb90a8d21.compute.dxil",
            "381ef16494cc782d.compute.dxil",
            "41d9434155880e8a.compute.dxil",
            "6d7fe7745ab9c6d8.compute.dxil",
            "8e5d070d8d4793ea.compute.dxil",
        ];
        let mut checked = 0usize;
        for name in stems {
            let path = sidecar_dir.join(name);
            if !path.is_file() {
                continue;
            }
            let bytes = std::fs::read(&path).expect("read sidecar");
            assert!(dxil_uses_nvapi_extn(&bytes), "{name} missing u127 space99 PSV0 binding");
            let dummy = larp_shader::emit::HostShader {
                stage: larp_shader::HwStage::Cs,
                dxil: bytes.clone(),
                user_data: Vec::new(),
                samplers: Vec::new(),
                static_samplers: Vec::new(),
                root_cbvs: Vec::new(),
                root_srvs: Vec::new(),
                root_uavs: Vec::new(),
                root_indexed_views: Vec::new(),
                half_views: Vec::new(),
                half_accesses: 0,
                lds_meetings: [0; 2],
                constant_reads: Vec::new(),
                slot_views: Vec::new(),
                promoted_cbvs: Vec::new(),
                promoted_srvs: Vec::new(),
                promoted_table_srvs: Vec::new(),
                promoted_bundle: 0,
                promoted_samplers: Vec::new(),
                promoted_table_uavs: Vec::new(),
                raw_uav_shift_base: 0,
                packed_shifts: false,
            };
            let res = check_host.compute_pipeline(&dummy);
            assert!(res.is_ok(), "CreateComputePipelineState failed for {name}: {:?}", res.err());
            if checked == 0 {
                let (_, pso) = res.unwrap();
                let rs = offline_validation_root_signature(&host.device, &bytes).expect("validation root sig");
                // SAFETY: executes a zero-group live command list with the compiled sidecar PSO bound.
                unsafe {
                    let queue: ID3D12CommandQueue = host
                        .device
                        .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                            Type: D3D12_COMMAND_LIST_TYPE_COMPUTE,
                            ..Default::default()
                        })
                        .expect("CreateQueue");
                    let alloc: ID3D12CommandAllocator = host
                        .device
                        .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COMPUTE)
                        .expect("CreateAlloc");
                    let list: ID3D12GraphicsCommandList4 = host
                        .device
                        .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COMPUTE, &alloc, Some(&pso))
                        .expect("CreateList");
                    list.SetComputeRootSignature(&rs);
                    list.Dispatch(0, 0, 0);
                    list.Close().expect("Close");
                    let cmd: ID3D12CommandList = list.cast().expect("cast");
                    queue.ExecuteCommandLists(&[Some(cmd)]);
                    let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("CreateFence");
                    let event = EventGuard(CreateEventW(None, false, false, None).expect("CreateEventW"));
                    wait_fence(&queue, &fence, event.0).expect("wait_fence");
                    assert!(host.device.GetDeviceRemovedReason().is_ok());
                }
            }
            checked += 1;
        }
        assert_eq!(checked, 6, "expected all 6 compiled nvidia-op98 sidecar DXIL files");

        // Also compile `shaders/replace/nvapi_op98.hlsli` (`u127, space99`) directly if DXC is
        // available and verify 0-ULP triangle vertices on the live GPU.
        let hlsli = repo.join("shaders").join("replace").join("nvapi_op98.hlsli");
        if let Some(dxc) = find_test_dxc(repo) {
            let tmp = std::env::temp_dir().join(format!("larp_nvapi_op98_hlsli_{}.hlsl", std::process::id()));
            let out = tmp.with_extension("dxil");
            let src = format!(
                "#include \"{}\"\n\
                 RaytracingAccelerationStructure g_tlas : register(t0);\n\
                 ByteAddressBuffer g_rays : register(t1);\n\
                 RWByteAddressBuffer g_out : register(u0);\n\
                 cbuffer C : register(b0) {{ uint g_count; }};\n\
                 [numthreads(1, 1, 1)]\n\
                 void main(uint3 tid : SV_DispatchThreadID) {{\n\
                     if (tid.x >= g_count) return;\n\
                     float4 r0 = asfloat(g_rays.Load4(0));\n\
                     float4 r1 = asfloat(g_rays.Load4(16));\n\
                     RayDesc ray;\n\
                     ray.Origin = r0.xyz;\n\
                     ray.TMin = r0.w;\n\
                     ray.Direction = r1.xyz;\n\
                     ray.TMax = r1.w;\n\
                     RayQuery<RAY_FLAG_FORCE_OPAQUE> q;\n\
                     q.TraceRayInline(g_tlas, RAY_FLAG_NONE, 0xFF, ray);\n\
                     q.Proceed();\n\
                     if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT) {{\n\
                         float3 p0, p1, p2;\n\
                         nv_rt_committed_triangle_object_positions(q, p0, p1, p2);\n\
                         uint st = 0x80010000u | (q.CommittedPrimitiveIndex() & 0xFFFFu);\n\
                         g_out.Store(0, st);\n\
                         g_out.Store3(4, asuint(p0));\n\
                         g_out.Store3(16, asuint(p1));\n\
                         g_out.Store3(28, asuint(p2));\n\
                         g_out.Store3(40, asuint(p0));\n\
                         g_out.Store3(52, asuint(p1));\n\
                         g_out.Store3(64, asuint(p2));\n\
                     }} else {{\n\
                         g_out.Store(0, 0u);\n\
                     }}\n\
                 }}\n",
                hlsli.display().to_string().replace('\\', "/")
            );
            std::fs::write(&tmp, src).expect("write temp hlsl");
            let status = std::process::Command::new(&dxc)
                .args(["-T", "cs_6_6", "-E", "main", "-O3", "-Fo"])
                .arg(&out)
                .arg(&tmp)
                .status()
                .expect("run dxc");
            let _ = std::fs::remove_file(&tmp);
            assert!(status.success(), "DXC failed compiling nvapi_op98.hlsli probe");
            let dxil = std::fs::read(&out).expect("read compiled hlsli dxil");
            let _ = std::fs::remove_file(&out);
            assert!(dxil_uses_nvapi_extn(&dxil));
            let device5 = host.device.cast::<ID3D12Device5>().expect("ID3D12Device5");
            let tri: [[f32; 3]; 3] = [
                [-1.375_f32, 0.625_f32, 3.25_f32],
                [2.125_f32, -0.875_f32, 3.5_f32],
                [0.25_f32, 1.875_f32, 2.75_f32],
            ];
            assert!(
                run_probe_dxil(&host.device, &device5, &dxil, NVAPI_EXTN_REGISTER, &tri, None)
                    .expect("run nvapi_op98.hlsli 0-ULP GPU probe"),
                "nvapi_op98.hlsli u127/space99 0-ULP GPU probe failed"
            );
        }
    }

    fn find_test_dxc(repo: &std::path::Path) -> Option<std::path::PathBuf> {
        if let Some(p) = std::env::var_os("DXC").map(std::path::PathBuf::from).filter(|p| p.is_file()) {
            return Some(p);
        }
        let bundled = repo.join("tools").join("dxc").join("bin").join("x64").join("dxc.exe");
        if bundled.is_file() {
            return Some(bundled);
        }
        let kits = std::path::Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
        let mut versions: Vec<_> = std::fs::read_dir(kits)
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.path().join("x64").join("dxc.exe")))
            .filter(|p| p.is_file())
            .collect();
        versions.sort();
        versions.pop()
    }
}
