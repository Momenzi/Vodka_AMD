//! Read-only parsers for VODKA's `cache/pipelines/` records:
//! - `created-shaders.bin` (`VICPSHD1`)
//! - `created-pipelines.bin` (`VICPSOS1`)
//! - `drawn-pipelines.txt`
//! - `quad-pipelines.txt`
//!
//! Computes pipeline keys using the exact `GraphicsState` layout and `key_of`
//! BLAKE3 digest as `Vodka_AMD v0.9.0-amd.1` so `--mode drawn` aligns 1-to-1
//! with `drawn-pipelines.txt`.

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

use anyhow::{Context, Result};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;

pub const PIPELINES_FILE: &str = "created-pipelines.bin";
pub const PIPELINES_TAG: &[u8; 8] = b"VICPSOS1";
pub const SHADERS_FILE: &str = "created-shaders.bin";
pub const SHADERS_TAG: &[u8; 8] = b"VICPSHD1";
pub const QUADS_FILE: &str = "quad-pipelines.txt";
pub const DRAWN_FILE: &str = "drawn-pipelines.txt";

pub const STAGES: [&str; 8] = [
    "vertex",
    "pixel",
    "domain",
    "hull",
    "geometry",
    "compute",
    "amplification",
    "mesh",
];

const INPUT_LAYOUT_SUBOBJECT: u32 = 12;
const IO_BUFFER: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct PipelineStageRef {
    pub stage: &'static str,
    pub hash: String,
}

#[derive(Debug, Clone)]
pub struct PipelineRecord {
    pub key: String,
    pub stages: Vec<PipelineStageRef>,
    pub has_graphics_state: bool,
    pub is_compute: bool,
    pub is_depth_only: bool,
    pub is_drawn: bool,
    pub needs_quad_mask: bool,
    pub state_hash: String,
}

#[derive(Debug, Clone)]
pub struct ShaderRecord {
    pub hash: String,
    pub container: Vec<u8>,
}

/// Summary of read-only pipeline metadata without pinning shader containers in RAM.
#[derive(Debug, Clone)]
pub struct PipelineIndex {
    pub pipelines: Vec<PipelineRecord>,
    pub drawn_keys: HashSet<String>,
    pub quad_keys: HashSet<String>,
    pub valid_bytes: u64,
    pub file_bytes: u64,
}

/// Read-only index of `created-shaders.bin` (hashes and byte sizes only, for fast `scan`).
#[derive(Debug, Clone)]
pub struct ShaderCatalog {
    pub sizes_by_hash: HashMap<String, usize>,
    pub total_records: usize,
    pub total_container_bytes: u64,
    pub valid_bytes: u64,
    pub file_bytes: u64,
}

/// Reads `drawn-pipelines.txt` or `quad-pipelines.txt` (32 lowercase hex keys).
pub fn read_key_file(path: &Path) -> HashSet<String> {
    let Ok(file) = File::open(path) else {
        return HashSet::new();
    };
    read_key_lines(BufReader::new(file))
}

fn read_key_lines(mut reader: impl BufRead) -> HashSet<String> {
    const BOM: &[u8] = b"\xef\xbb\xbf";
    const MAX_LINE: usize = BOM.len() + 32 + 2 + 1;
    let mut first = true;
    let mut keys = HashSet::new();
    let mut buf = Vec::with_capacity(MAX_LINE);
    loop {
        buf.clear();
        let at_start = std::mem::take(&mut first);
        match (&mut reader).take(MAX_LINE as u64).read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(MAX_LINE) => {
                if !buf.ends_with(b"\n") && reader.skip_until(b'\n').is_err() {
                    break;
                }
                continue;
            }
            Ok(_) => {}
        }
        let slice = if at_start {
            buf.strip_prefix(BOM).unwrap_or(&buf)
        } else {
            &buf
        };
        let line = slice
            .strip_suffix(b"\r\n")
            .or_else(|| slice.strip_suffix(b"\n"))
            .unwrap_or(slice);
        if line.len() == 32 && line.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            if let Ok(key) = std::str::from_utf8(line) {
                keys.insert(key.to_owned());
            }
        }
    }
    keys
}

/// Streams `created-shaders.bin` (`VICPSHD1`) read-only to catalog all unique
/// shader hashes and container sizes without holding ~200 MB in memory.
pub fn scan_shaders_catalog(pipelines_dir: &Path) -> Result<ShaderCatalog> {
    let path = pipelines_dir.join(SHADERS_FILE);
    let file = File::open(&path)
        .with_context(|| format!("opening read-only shader store {}", path.display()))?;
    let file_bytes = file.metadata()?.len();
    let mut sizes_by_hash = HashMap::new();
    let mut total_records = 0usize;
    let mut total_container_bytes = 0u64;

    let valid_bytes = read_records(
        BufReader::with_capacity(IO_BUFFER, file),
        SHADERS_TAG,
        |body| {
            total_records += 1;
            let hash = blake3::hash(body).to_hex()[..16].to_owned();
            if sizes_by_hash.insert(hash, body.len()).is_none() {
                total_container_bytes += body.len() as u64;
            }
            true
        },
    )?;

    Ok(ShaderCatalog {
        sizes_by_hash,
        total_records,
        total_container_bytes,
        valid_bytes,
        file_bytes,
    })
}

/// Loads only the requested shader containers (`needed_hashes`) from
/// `created-shaders.bin` read-only. If `needed_hashes` is `None`, loads all.
pub fn load_shader_containers(
    pipelines_dir: &Path,
    needed_hashes: Option<&HashSet<String>>,
) -> Result<HashMap<String, Vec<u8>>> {
    let path = pipelines_dir.join(SHADERS_FILE);
    let file = File::open(&path)
        .with_context(|| format!("opening read-only shader store {}", path.display()))?;
    let mut containers = HashMap::new();

    read_records(
        BufReader::with_capacity(IO_BUFFER, file),
        SHADERS_TAG,
        |body| {
            let hash = blake3::hash(body).to_hex()[..16].to_owned();
            if needed_hashes.is_none_or(|need| need.contains(&hash)) {
                containers.insert(hash, std::mem::take(body));
            }
            true
        },
    )?;

    Ok(containers)
}

/// Parses `created-pipelines.bin` (`VICPSOS1`), `drawn-pipelines.txt`, and
/// `quad-pipelines.txt` read-only, matching `Vodka_AMD v0.9.0-amd.1` pipeline keys.
pub fn load_pipeline_index(
    pipelines_dir: &Path,
    refused_targets: [bool; 3],
) -> Result<PipelineIndex> {
    let drawn_keys = read_key_file(&pipelines_dir.join(DRAWN_FILE));
    let quad_keys = read_key_file(&pipelines_dir.join(QUADS_FILE));

    let path = pipelines_dir.join(PIPELINES_FILE);
    let file = File::open(&path)
        .with_context(|| format!("opening read-only pipeline store {}", path.display()))?;
    let file_bytes = file.metadata()?.len();

    // Cache decoded (described, is_depth_only, state_hash) by raw stream bytes
    // because thousands of pipelines share identical graphics state streams.
    let mut state_cache: HashMap<Vec<u8>, (String, bool, String)> = HashMap::new();
    let mut seen_keys = HashSet::new();
    let mut pipelines = Vec::new();

    let valid_bytes = read_records(
        BufReader::with_capacity(IO_BUFFER, file),
        PIPELINES_TAG,
        |body| {
            let Some((stages, state_bytes)) = parse_pipeline_header(body) else {
                return false;
            };
            let (described, is_depth_only, state_hash, has_graphics_state) = match state_bytes {
                Some(raw) => {
                    if let Some((d, depth_only, sh)) = state_cache.get(raw) {
                        (d.as_str(), *depth_only, sh.clone(), true)
                    } else {
                        let Some(gs) = GraphicsState::decode(raw, refused_targets) else {
                            return false;
                        };
                        let d = gs.format_description();
                        let depth_only = gs.targets.NumRenderTargets == 0;
                        let sh = blake3::hash(raw).to_hex()[..32].to_owned();
                        state_cache.insert(raw.to_vec(), (d, depth_only, sh));
                        let (d, depth_only, sh) = state_cache.get(raw).expect("just inserted");
                        (d.as_str(), *depth_only, sh.clone(), true)
                    }
                }
                None => ("", false, "no-graphics-state".to_owned(), false),
            };

            let key = pipeline_key_of(&stages, described);
            if seen_keys.insert(key.clone()) {
                let is_compute = stages.len() == 1 && stages[0].stage == "compute";
                let is_drawn = drawn_keys.contains(&key);
                let needs_quad_mask = quad_keys.contains(&key);
                pipelines.push(PipelineRecord {
                    key,
                    stages,
                    has_graphics_state,
                    is_compute,
                    is_depth_only,
                    is_drawn,
                    needs_quad_mask,
                    state_hash,
                });
            }
            true
        },
    )?;

    Ok(PipelineIndex {
        pipelines,
        drawn_keys,
        quad_keys,
        valid_bytes,
        file_bytes,
    })
}

fn pipeline_key_of(stages: &[PipelineStageRef], described: &str) -> String {
    let mut key = blake3::Hasher::new();
    for s in stages {
        key.update(s.stage.as_bytes());
        key.update(s.hash.as_bytes());
    }
    key.update(described.as_bytes());
    key.finalize().to_hex()[..32].to_owned()
}

fn read_field(input: &mut impl Read, mut field: &mut [u8]) -> io::Result<bool> {
    while !field.is_empty() {
        match input.read(field) {
            Ok(0) => return Ok(false),
            Ok(n) => field = &mut field[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

fn read_records(
    mut input: impl Read,
    tag: &[u8; 8],
    mut accept: impl FnMut(&mut Vec<u8>) -> bool,
) -> io::Result<u64> {
    let mut header = [0u8; 8];
    if !read_field(&mut input, &mut header)? || &header != tag {
        return Ok(0);
    }
    let mut whole = tag.len() as u64;
    let mut body = Vec::new();
    let mut previous_empty = false;
    let mut len_buf = [0u8; 4];
    while read_field(&mut input, &mut len_buf)? {
        let len = u32::from_le_bytes(len_buf) as usize;
        if len == 0 && previous_empty {
            whole += 4;
            continue;
        }
        previous_empty = len == 0;
        body.clear();
        if body.capacity() == 0 && len <= IO_BUFFER {
            body.try_reserve_exact(len).map_err(io::Error::other)?;
        }
        if input.by_ref().take(len as u64).read_to_end(&mut body)? != len || !accept(&mut body) {
            break;
        }
        whole += 4 + len as u64;
    }
    Ok(whole)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(taken)
    }

    fn subobject(&mut self) -> Option<(u32, &'a [u8])> {
        let kind = self.u32()?;
        let len = self.u32()?;
        Some((kind, self.bytes(len as usize)?))
    }

    fn u8(&mut self) -> Option<u8> {
        self.bytes(1).map(|b| b[0])
    }

    fn u32(&mut self) -> Option<u32> {
        self.bytes(4)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.bytes(8)
            .and_then(|b| b.try_into().ok())
            .map(u64::from_le_bytes)
    }
}

fn parse_pipeline_header(body: &[u8]) -> Option<(Vec<PipelineStageRef>, Option<&[u8]>)> {
    let mut at = Reader(body);
    let count = at.u8()?;
    let mut stages = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        let stage = *STAGES.get(usize::from(at.u8()?))?;
        stages.push(PipelineStageRef {
            stage,
            hash: format!("{:016x}", at.u64()?),
        });
    }
    Some((stages, (at.u8()? != 0).then_some(at.0)))
}

fn pc_format(format: u32) -> u32 {
    match format {
        118 => 45,
        119 => 46,
        120 => 47,
        other => other,
    }
}

fn target_format(format: u32, refused: [bool; 3]) -> u32 {
    const STAND_INS: [(u32, u32); 3] = [(86, 28), (115, 28), (67, 10)];
    if let Some(i) = STAND_INS.iter().position(|&(f, _)| f == format) {
        if refused[i] {
            return STAND_INS[i].1;
        }
    }
    format
}

struct GraphicsState {
    blend: D3D12_BLEND_DESC,
    sample_mask: u32,
    rasterizer: D3D12_RASTERIZER_DESC,
    depth: D3D12_DEPTH_STENCIL_DESC,
    depth_bounds: bool,
    inputs: Vec<D3D12_INPUT_ELEMENT_DESC>,
    names: Vec<CString>,
    strip_cut: D3D12_INDEX_BUFFER_STRIP_CUT_VALUE,
    topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE,
    targets: D3D12_RT_FORMAT_ARRAY,
    depth_format: DXGI_FORMAT,
    samples: DXGI_SAMPLE_DESC,
}

impl Default for GraphicsState {
    fn default() -> Self {
        let target = D3D12_RENDER_TARGET_BLEND_DESC {
            SrcBlend: D3D12_BLEND_ONE,
            DestBlend: D3D12_BLEND_ZERO,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_ZERO,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: D3D12_LOGIC_OP_NOOP,
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        };
        let keep = D3D12_DEPTH_STENCILOP_DESC {
            StencilFailOp: D3D12_STENCIL_OP_KEEP,
            StencilDepthFailOp: D3D12_STENCIL_OP_KEEP,
            StencilPassOp: D3D12_STENCIL_OP_KEEP,
            StencilFunc: D3D12_COMPARISON_FUNC_ALWAYS,
        };
        Self {
            blend: D3D12_BLEND_DESC {
                RenderTarget: [target; 8],
                ..Default::default()
            },
            sample_mask: u32::MAX,
            rasterizer: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_BACK,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            depth: D3D12_DEPTH_STENCIL_DESC {
                DepthEnable: true.into(),
                DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ALL,
                DepthFunc: D3D12_COMPARISON_FUNC_LESS,
                StencilReadMask: 0xff,
                StencilWriteMask: 0xff,
                FrontFace: keep,
                BackFace: keep,
                ..Default::default()
            },
            depth_bounds: false,
            inputs: Vec::new(),
            names: Vec::new(),
            strip_cut: D3D12_INDEX_BUFFER_STRIP_CUT_VALUE_DISABLED,
            topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE_UNDEFINED,
            targets: D3D12_RT_FORMAT_ARRAY::default(),
            depth_format: DXGI_FORMAT_UNKNOWN,
            samples: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
        }
    }
}

impl GraphicsState {
    fn decode(bytes: &[u8], refused: [bool; 3]) -> Option<Self> {
        let mut at = Reader(bytes);
        let mut gs = Self::default();
        while !at.0.is_empty() {
            let (kind, data) = at.subobject()?;
            if kind == INPUT_LAYOUT_SUBOBJECT {
                let Some((names, elements)) = decode_input_layout(data) else {
                    continue;
                };
                let layout = D3D12_INPUT_LAYOUT_DESC {
                    pInputElementDescs: elements.as_ptr(),
                    NumElements: elements.len() as u32,
                };
                let mut subobject = [0u64; 3];
                subobject[0] = u64::from(kind);
                unsafe {
                    subobject
                        .as_mut_ptr()
                        .cast::<u8>()
                        .add(8)
                        .cast::<D3D12_INPUT_LAYOUT_DESC>()
                        .write_unaligned(layout);
                    gs.read(kind, subobject.as_ptr().cast(), refused);
                }
                drop(names);
            } else {
                let mut subobject = [0u8; 4 + 336];
                subobject[..4].copy_from_slice(&kind.to_le_bytes());
                let len = data.len().min(336);
                subobject[4..4 + len].copy_from_slice(&data[..len]);
                unsafe {
                    gs.read(kind, subobject.as_ptr(), refused);
                }
            }
        }
        Some(gs)
    }

    unsafe fn read(&mut self, kind: u32, at: *const u8, refused: [bool; 3]) {
        unsafe {
            let data = at.add(4);
            match kind {
                8 => self.blend = data.cast::<D3D12_BLEND_DESC>().read_unaligned(),
                9 => self.sample_mask = data.cast::<u32>().read_unaligned(),
                10 => self.rasterizer = data.cast::<D3D12_RASTERIZER_DESC>().read_unaligned(),
                11 => {
                    self.depth = data.cast::<D3D12_DEPTH_STENCIL_DESC>().read_unaligned();
                    self.depth_bounds = false;
                }
                21 => {
                    let d = data.cast::<D3D12_DEPTH_STENCIL_DESC1>().read_unaligned();
                    self.depth_bounds = d.DepthBoundsTestEnable.as_bool();
                    self.depth = D3D12_DEPTH_STENCIL_DESC {
                        DepthEnable: d.DepthEnable,
                        DepthWriteMask: d.DepthWriteMask,
                        DepthFunc: d.DepthFunc,
                        StencilEnable: d.StencilEnable,
                        StencilReadMask: d.StencilReadMask,
                        StencilWriteMask: d.StencilWriteMask,
                        FrontFace: d.FrontFace,
                        BackFace: d.BackFace,
                    };
                }
                12 => {
                    let layout = at.add(8).cast::<D3D12_INPUT_LAYOUT_DESC>().read_unaligned();
                    if layout.pInputElementDescs.is_null() {
                        return;
                    }
                    let elements = std::slice::from_raw_parts(
                        layout.pInputElementDescs,
                        layout.NumElements as usize,
                    );
                    self.names = elements
                        .iter()
                        .map(|e| CStr::from_ptr(e.SemanticName.0.cast()).to_owned())
                        .collect();
                    self.inputs = elements
                        .iter()
                        .zip(&self.names)
                        .map(|(e, name)| D3D12_INPUT_ELEMENT_DESC {
                            SemanticName: PCSTR(name.as_ptr().cast()),
                            Format: DXGI_FORMAT(pc_format(e.Format.0 as u32) as i32),
                            ..*e
                        })
                        .collect();
                }
                13 => {
                    self.strip_cut =
                        D3D12_INDEX_BUFFER_STRIP_CUT_VALUE(data.cast::<i32>().read_unaligned());
                }
                14 => {
                    self.topology =
                        D3D12_PRIMITIVE_TOPOLOGY_TYPE(data.cast::<i32>().read_unaligned());
                }
                15 => {
                    self.targets = data.cast::<D3D12_RT_FORMAT_ARRAY>().read_unaligned();
                    for f in &mut self.targets.RTFormats {
                        f.0 = target_format(pc_format(f.0 as u32), refused) as i32;
                    }
                }
                16 => {
                    let f = data.cast::<u32>().read_unaligned();
                    self.depth_format = DXGI_FORMAT(pc_format(f) as i32);
                }
                17 => self.samples = data.cast::<DXGI_SAMPLE_DESC>().read_unaligned(),
                _ => {}
            }
        }
    }

    fn format_description(&self) -> String {
        let mut out = String::with_capacity(512);
        let bounds = if self.depth_bounds { " depth-bounds" } else { "" };
        let _ = write!(
            out,
            "{:?} {} {:?} {:?}{bounds} [",
            self.blend, self.sample_mask, self.rasterizer, self.depth,
        );
        let mut input = String::with_capacity(64);
        for (i, (e, name)) in self.inputs.iter().zip(&self.names).enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            input.clear();
            let _ = write!(
                input,
                "{name:?} {} {} {} {} {} {}",
                e.SemanticIndex,
                e.Format.0,
                e.InputSlot,
                e.AlignedByteOffset,
                e.InputSlotClass.0,
                e.InstanceDataStepRate
            );
            let _ = write!(out, "{input:?}");
        }
        let _ = write!(
            out,
            "] {} {} {:?} {} {:?}",
            self.strip_cut.0, self.topology.0, self.targets, self.depth_format.0, self.samples
        );
        out
    }
}

fn decode_input_layout(data: &[u8]) -> Option<(Vec<CString>, Vec<D3D12_INPUT_ELEMENT_DESC>)> {
    let mut at = Reader(data);
    let count = at.u32()?;
    let mut names = Vec::new();
    let mut fields = Vec::new();
    for _ in 0..count {
        let len = at.u32()? as usize;
        names.push(CString::new(at.bytes(len)?).ok()?);
        fields.push([
            at.u32()?,
            at.u32()?,
            at.u32()?,
            at.u32()?,
            at.u32()?,
            at.u32()?,
        ]);
    }
    let elements = names
        .iter()
        .zip(fields)
        .map(|(name, f)| D3D12_INPUT_ELEMENT_DESC {
            SemanticName: PCSTR(name.as_ptr().cast()),
            SemanticIndex: f[0],
            Format: DXGI_FORMAT(f[1] as i32),
            InputSlot: f[2],
            AlignedByteOffset: f[3],
            InputSlotClass: D3D12_INPUT_CLASSIFICATION(f[4] as i32),
            InstanceDataStepRate: f[5],
        })
        .collect();
    Some((names, elements))
}
