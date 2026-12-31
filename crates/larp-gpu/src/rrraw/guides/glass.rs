// Ported from larp-more-better v0.8.1 (GPL-3.0-or-later); the raw reflections are Beer by Foxhound's.
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::HostList;

use super::super::distance::depth_view;
use super::super::energy::{
    ComputePass, OutputState, Prepared, ReadView, WriteView, cached_pass, check_extent, groups,
    texture_desc,
};
use super::super::hit::Camera;
use super::{SURFACE, Target, Targets, ray_views, view_words};

pub(super) const REFLECTOR_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R32_FLOAT;
const ROOT: &str = "RootConstants(num32BitConstants=20, b0), DescriptorTable(SRV(t0, numDescriptors=4), UAV(u0, numDescriptors=4))";
const MOTION_ROOT: &str = "RootConstants(num32BitConstants=20, b0), DescriptorTable(SRV(t0, numDescriptors=4), UAV(u0, numDescriptors=5))";
static PASS: OnceLock<Result<ComputePass, &'static str>> = OnceLock::new();
static MOTION_PASS: OnceLock<Result<ComputePass, &'static str>> = OnceLock::new();
static REFLECTOR: Target = Target::new("reflector depth");

pub(crate) struct Inputs<'a> {
    pub layer: &'a ID3D12Resource,
    pub scene_depth: &'a ID3D12Resource,
    pub distance: &'a ID3D12Resource,
    pub owners: Option<&'a ID3D12Resource>,
    pub grid: [u32; 2],
    pub diffuse_albedo: &'a ID3D12Resource,
}

fn pass() -> Result<&'static ComputePass, &'static str> {
    cached_pass(&PASS, ROOT, SURFACE, SOURCE)
}

pub(crate) fn prepare() -> Result<(), &'static str> {
    pass().map(|_| ())
}

pub(super) fn clear() {
    REFLECTOR.clear();
}

/// Writes the glass guides in place and returns reflector depth. The RGBA16_FLOAT diffuse albedo enters and leaves in NON_PIXEL_SHADER_RESOURCE | PIXEL_SHADER_RESOURCE.
pub(crate) fn record(
    list: &HostList,
    inputs: Inputs<'_>,
    targets: Targets<'_>,
    render: [u32; 2],
    camera: &Camera,
) -> Result<ID3D12Resource, &'static str> {
    let bindings = bindings(inputs, targets, render, camera)?;
    let reflector = output(render)?;
    bindings.plan_into(Some(&reflector))?.record(list);
    Ok(reflector)
}

pub(crate) fn output(render: [u32; 2]) -> Result<ID3D12Resource, &'static str> {
    REFLECTOR.acquire(render, REFLECTOR_FORMAT)
}

pub(super) enum Plan<'a> {
    Guides(Prepared<'a, 4, 4, 20>),
    WithReflector(Prepared<'a, 4, 5, 20>),
}

impl Plan<'_> {
    pub(super) fn record(self, list: &HostList) {
        match self {
            Self::Guides(plan) => plan.record(list),
            Self::WithReflector(plan) => plan.record(list),
        }
    }
}

pub(super) fn plan_into<'a>(
    inputs: Inputs<'a>,
    targets: Targets<'a>,
    render: [u32; 2],
    camera: &Camera,
    reflector: Option<&'a ID3D12Resource>,
) -> Result<Plan<'a>, &'static str> {
    bindings(inputs, targets, render, camera)?.plan_into(reflector)
}

struct Bindings<'a> {
    reads: [ReadView<'a>; 4],
    guides: [WriteView<'a>; 3],
    albedo: WriteView<'a>,
    words: [u32; 20],
    render: [u32; 2],
}

impl<'a> Bindings<'a> {
    fn plan_into(self, reflector: Option<&'a ID3D12Resource>) -> Result<Plan<'a>, &'static str> {
        let [specular, normals, hit] = self.guides;
        let groups = groups(self.render, 8);
        if let Some(reflector) = reflector {
            let reflector = WriteView::texture(reflector, self.render, REFLECTOR_FORMAT)?;
            let writes = [specular, normals, hit, reflector, self.albedo];
            let pass = cached_pass(&MOTION_PASS, MOTION_ROOT, SURFACE, MOTION_SOURCE)?;
            pass.plan(self.reads, writes, self.words, groups, OutputState::Read)
                .map(Plan::WithReflector)
        } else {
            let writes = [specular, normals, hit, self.albedo];
            pass()?.plan(self.reads, writes, self.words, groups, OutputState::Read)
                .map(Plan::Guides)
        }
    }
}

fn bindings<'a>(
    inputs: Inputs<'a>,
    targets: Targets<'a>,
    render: [u32; 2],
    camera: &Camera,
) -> Result<Bindings<'a>, &'static str> {
    check_extent(render)?;
    let layer = texture_desc(inputs.layer, render)?;
    if !matches!(
        layer.Format,
        DXGI_FORMAT_R32G32_UINT | DXGI_FORMAT_R32G32_TYPELESS
    ) {
        return Err("raw reflection glass layer format is invalid");
    }
    let [distance, owners] = ray_views(inputs.distance, inputs.owners, render, inputs.grid)?;
    let depth = depth_view(inputs.scene_depth, render)?;
    let guides = targets.views(render)?;
    let albedo = WriteView::texture(inputs.diffuse_albedo, render, DXGI_FORMAT_R16G16B16A16_FLOAT)?;
    let reads = [
        ReadView::texture(inputs.layer, DXGI_FORMAT_R32G32_UINT),
        depth,
        distance,
        owners,
    ];
    let words = words(camera, render, inputs.grid, inputs.owners.is_some());
    Ok(Bindings {
        reads,
        guides,
        albedo,
        words,
        render,
    })
}

fn words(camera: &Camera, render: [u32; 2], grid: [u32; 2], owners: bool) -> [u32; 20] {
    let mut words = [0; 20];
    words[..4].copy_from_slice(&[render[0], render[1], grid[0], grid[1]]);
    words[4..16].copy_from_slice(&view_words(camera));
    words[16] = u32::from(owners);
    words
}

const SOURCE: &str = include_str!("glass.hlsl");
const MOTION_SOURCE: &str = concat!("#define GLASS_REFLECTOR 1\n", include_str!("glass.hlsl"));

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rrraw::energy::{
        GUIDES_READ,
        tests::{Fixture, READ, bytes_u16, bytes_u32},
    };
    use crate::rrraw::guides::tests::camera;

    #[test]
    fn rrraw_glass_writes_front_reflector_depth_and_rejects_geometry_behind_scene() {
        let mut f = Fixture::new();
        let pass = f.pass(MOTION_ROOT, SURFACE, MOTION_SOURCE);
        let no_occlusion = MOTION_SOURCE.replace(" || glass_depth < scene_depth * 0.999", "");
        assert_ne!(no_occlusion, MOTION_SOURCE);
        let control = f.pass(MOTION_ROOT, SURFACE, &no_occlusion);
        let size = [2, 1];
        let word = 0x0f7ffbff;
        let layer = f.texture(
            size,
            DXGI_FORMAT_R32G32_UINT,
            8,
            &bytes_u32([word, 0.8f32.to_bits(), word, 0.3f32.to_bits()]),
            READ,
            false,
        );
        let depth = f.texture(
            size,
            DXGI_FORMAT_R32_FLOAT,
            4,
            &bytes_u32([0.5f32.to_bits(); 2]),
            READ,
            false,
        );
        let distance = f.texture(
            size,
            DXGI_FORMAT_R16G16_FLOAT,
            4,
            &bytes_u16([0x4400, 0, 0x4000, 0]),
            READ,
            false,
        );
        let owners = f.texture(
            size,
            DXGI_FORMAT_R32_UINT,
            4,
            &bytes_u32([0x80000000; 2]),
            READ,
            false,
        );
        let guide = |f: &mut Fixture| {
            f.texture(
                size,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                8,
                &bytes_u16([0; 8]),
                GUIDES_READ,
                true,
            )
        };
        let (specular, normals, albedo) = (guide(&mut f), guide(&mut f), guide(&mut f));
        let hit = f.texture(
            size,
            DXGI_FORMAT_R16_FLOAT,
            2,
            &bytes_u16([0x3c00; 2]),
            GUIDES_READ,
            true,
        );
        let reflector = f.texture(
            size,
            REFLECTOR_FORMAT,
            4,
            &bytes_u32([0; 2]),
            GUIDES_READ,
            true,
        );
        let [spec, norm, hit_view] = Targets {
            specular: &specular,
            normals: &normals,
            hit: &hit,
        }
        .views(size)
        .unwrap();
        let [distance_view, owners_view] = ray_views(&distance, Some(&owners), size, size).unwrap();
        let reads = [
            ReadView::texture(&layer, DXGI_FORMAT_R32G32_UINT),
            depth_view(&depth, size).unwrap(),
            distance_view,
            owners_view,
        ];
        let writes = [
            spec,
            norm,
            hit_view,
            WriteView::texture(&reflector, size, REFLECTOR_FORMAT).unwrap(),
            WriteView::texture(&albedo, size, DXGI_FORMAT_R16G16B16A16_FLOAT).unwrap(),
        ];
        let constants = words(&camera(), size, size, true);
        f.dispatch(
            &pass,
            &reads,
            &writes,
            &constants,
            [1, 1],
            OutputState::Read,
        );
        let glass = f.read(&reflector, 4, GUIDES_READ);
        let hits = f.read(&hit, 2, GUIDES_READ);
        let decoded = f.read(&normals, 8, GUIDES_READ);
        f.dispatch(
            &control,
            &reads,
            &writes,
            &constants,
            [1, 1],
            OutputState::Read,
        );
        let rejected = f.read(&reflector, 4, GUIDES_READ);
        f.run();
        assert_eq!(glass.u32_words(), [0.8f32, 0.5].map(f32::to_bits));
        assert_eq!(rejected.u32_words(), [0.8f32, 0.3].map(f32::to_bits));
        assert_eq!(hits.u16_words(), [0x4400, 0x3c00]);
        let decoded = decoded.u16_words();
        assert!(decoded[0] > 0x3800 && decoded[1] & 0x7fff < 0x1600);
    }

    const ROOM: [u16; 4] = [0x3c00, 0x3800, 0x3400, 0x3555];

    fn read_panes(panes: &[[u32; 2]], motion: bool) -> ([Vec<u16>; 4], Vec<u32>) {
        let host = crate::host::host().unwrap();
        let list = host.new_list().unwrap();
        let mut f = Fixture::on_device(host.device.clone());
        let size = [panes.len() as u32, 1];
        let layer = f.texture(
            size,
            DXGI_FORMAT_R32G32_UINT,
            8,
            &bytes_u32(panes.iter().flatten().copied()),
            READ,
            false,
        );
        let depth = f.texture(
            size,
            DXGI_FORMAT_R32_FLOAT,
            4,
            &bytes_u32(panes.iter().map(|_| 0.5f32.to_bits())),
            READ,
            false,
        );
        let distance = f.texture(
            size,
            DXGI_FORMAT_R16G16_FLOAT,
            4,
            &bytes_u32(panes.iter().map(|_| 0x4000)),
            READ,
            false,
        );
        let guide = |f: &mut Fixture, words| {
            f.texture(
                size,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                8,
                &bytes_u16(panes.iter().flat_map(|_| words)),
                GUIDES_READ,
                true,
            )
        };
        let specular = guide(&mut f, [0; 4]);
        let normals = guide(&mut f, [0; 4]);
        let diffuse_albedo = guide(&mut f, ROOM);
        let hit = f.texture(
            size,
            DXGI_FORMAT_R16_FLOAT,
            2,
            &bytes_u16(panes.iter().map(|_| 0)),
            GUIDES_READ,
            true,
        );
        let reflector = motion.then(|| {
            f.texture(
                size,
                REFLECTOR_FORMAT,
                4,
                &bytes_u32(panes.iter().map(|_| 0)),
                GUIDES_READ,
                true,
            )
        });
        let inputs = Inputs {
            layer: &layer,
            scene_depth: &depth,
            distance: &distance,
            owners: None,
            grid: size,
            diffuse_albedo: &diffuse_albedo,
        };
        let targets = Targets {
            specular: &specular,
            normals: &normals,
            hit: &hit,
        };
        plan_into(inputs, targets, size, &camera(), reflector.as_ref())
            .unwrap()
            .record(&list);
        let upload = std::mem::replace(&mut f.list, list.list.clone());
        let guides = [
            f.read(&specular, 8, GUIDES_READ),
            f.read(&normals, 8, GUIDES_READ),
            f.read(&hit, 2, GUIDES_READ),
            f.read(&diffuse_albedo, 8, GUIDES_READ),
        ];
        let depths = reflector.as_ref().map(|r| f.read(r, 4, GUIDES_READ));
        f.run_lists(&[&upload, &f.list]);
        let depths = depths.map(|d| d.u32_words()).unwrap_or_default();
        (guides.map(|g| g.u16_words()), depths)
    }

    #[test]
    fn rrraw_glass_without_reflector_matches_all_four_guides() {
        let panes = [
            [0x077ff7ff, 0.8f32.to_bits()],
            [0x1a7ff7ff, 0.3f32.to_bits()],
            [0, 0],
        ];
        let (guides, _) = read_panes(&panes, false);
        let (with_motion, depths) = read_panes(&panes, true);
        assert_eq!(guides, with_motion);
        assert_eq!(depths, [0.8f32, 0.5, 0.5].map(f32::to_bits));
    }

    #[test]
    fn rrraw_glass_attenuates_room_albedo_at_two_roughnesses() {
        let panes = [
            [0x077ff7ff, 0.8f32.to_bits()],
            [0x1a7ff7ff, 0.8f32.to_bits()],
        ];
        assert_eq!(
            read_panes(&panes, false).0[3],
            [
                0x3906, 0x3506, 0x3106, ROOM[3], 0x3b1f, 0x371f, 0x331f, ROOM[3]
            ],
        );
    }

    #[test]
    fn rrraw_glass_preserves_room_albedo_without_a_pane() {
        assert_eq!(read_panes(&[[0, 0]], false).0[3], ROOM);
    }

    #[test]
    fn rrraw_glass_roughness_reads_five_bits_above_the_low_x_normal() {
        let pane = |high: u32| [high << 24 | 0x7f_fbff, 0.8f32.to_bits()];
        let panes = [pane(0xff), pane(0xe0), pane(0x0f), [0, 0]];
        let ([_, normals, _, _], reflector) = read_panes(&panes, true);
        assert_eq!(normals[3], 0x3c00);
        assert_eq!(normals[7], 0);
        assert!((0x37bd..=0x37be).contains(&normals[11]), "{normals:x?}");
        for pixel in 0..3 {
            let [x, y] = [normals[pixel * 4], normals[pixel * 4 + 1]];
            assert!((0x39a0..=0x39b0).contains(&x), "{normals:x?}");
            assert!(y & 0x7fff < 0x1600, "{normals:x?}");
        }
        assert_eq!(normals[12..], [0; 4]);
        assert_eq!(reflector, [0.8f32, 0.8, 0.8, 0.5].map(f32::to_bits));
    }
}
