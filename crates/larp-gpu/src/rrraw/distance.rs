// Ported from larp-more-better v0.8.1 (GPL-3.0-or-later); the raw reflections are Beer by Foxhound's.
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::HostList;

use super::energy::{
    ComputePass, OutputState, Prepared, ReadView, WriteView, cached_pass, check_extent,
    check_texture, groups, texture_desc,
};
use super::hit::{Matched, MismatchSlot, mismatch_ring};

const ROOT: &str = "RootConstants(num32BitConstants=20, b0), DescriptorTable(SRV(t0, numDescriptors=6), UAV(u0, numDescriptors=2))";
static PASS: OnceLock<Result<ComputePass, &'static str>> = OnceLock::new();

fn pass() -> Result<&'static ComputePass, &'static str> {
    cached_pass(&PASS, ROOT, "", SOURCE)
}

pub(crate) fn prepare() -> Result<(), &'static str> {
    pass()?;
    mismatch_ring().map(|_| ())
}

/// The inputs must be compute-readable. The R16_FLOAT output goes from its read state to UAV and back.
pub(crate) fn record(
    list: &HostList,
    trace: &Matched,
    depth: &ID3D12Resource,
    normals: &ID3D12Resource,
    output: &ID3D12Resource,
    render: [u32; 2],
    jitter: [f32; 2],
    serial: u64,
) -> Result<(), &'static str> {
    plan(trace, depth, normals, output, render, jitter, serial)?.record(list);
    Ok(())
}

pub(crate) struct Plan<'a> {
    pass: Prepared<'a, 6, 2, 20>,
    mismatch: MismatchSlot<'static>,
    serial: u64,
}

pub(crate) fn plan<'a>(
    trace: &'a Matched,
    depth: &'a ID3D12Resource,
    normals: &'a ID3D12Resource,
    output: &'a ID3D12Resource,
    render: [u32; 2],
    jitter: [f32; 2],
    serial: u64,
) -> Result<Plan<'a>, &'static str> {
    let (reads, [output], words) = bindings(trace, depth, normals, output, render, jitter)?;
    let mismatch = mismatch_ring()?.acquire()?;
    let pass = pass()?.plan(
        reads,
        [output, mismatch.view()],
        words,
        groups(render, 8),
        OutputState::Read,
    )?;
    Ok(Plan {
        pass,
        mismatch,
        serial,
    })
}

impl Plan<'_> {
    pub(crate) fn record(self, list: &HostList) {
        self.pass.record(list);
        list.after_signal(self.mismatch.finish(&list.list, self.serial));
    }
}

pub(super) fn depth_view(
    resource: &ID3D12Resource,
    extent: [u32; 2],
) -> Result<ReadView<'_>, &'static str> {
    let desc = texture_desc(resource, extent)?;
    if desc
        .Flags
        .contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
    {
        return Err("raw reflection depth texture denies shader access");
    }
    let read = match desc.Format {
        DXGI_FORMAT_R32G8X24_TYPELESS => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
        DXGI_FORMAT_R32_FLOAT | DXGI_FORMAT_R32_TYPELESS => DXGI_FORMAT_R32_FLOAT,
        _ => return Err("raw reflection depth texture format is invalid"),
    };
    Ok(ReadView::texture(resource, read))
}

fn bindings<'a>(
    trace: &'a Matched,
    depth: &'a ID3D12Resource,
    normals: &'a ID3D12Resource,
    output: &'a ID3D12Resource,
    render: [u32; 2],
    jitter: [f32; 2],
) -> Result<([ReadView<'a>; 6], [WriteView<'a>; 1], [u32; 20]), &'static str> {
    check_extent(render)?;
    if trace.view.render != render || !jitter.iter().all(|x| x.is_finite()) {
        return Err("raw reflection distance view does not match the active view");
    }
    check_texture(normals, render, DXGI_FORMAT_R16G16B16A16_FLOAT)?;
    let depth = depth_view(depth, render)?;
    let writes = [WriteView::texture(output, render, DXGI_FORMAT_R16_FLOAT)?];
    let reads = [
        ReadView::texture(normals, DXGI_FORMAT_R16G16B16A16_FLOAT),
        ReadView::texture(&trace.distance, DXGI_FORMAT_R16G16_FLOAT),
        ReadView::texture(&trace.owners, DXGI_FORMAT_R32_UINT),
        depth,
        ReadView::Stamp(&trace.stamp),
        ReadView::Stamp(&trace.clock),
    ];
    let mut words = [0; 20];
    words[..4].copy_from_slice(&[render[0], render[1], trace.grid[0], trace.grid[1]]);
    for (row, axis) in trace.camera.view_to_world[..3].iter().enumerate() {
        words[4 + row * 4..7 + row * 4]
            .copy_from_slice(&[axis[0], axis[1], axis[2]].map(f32::to_bits));
    }
    let projection = trace.camera.projection;
    words[7] = projection[0][0].to_bits();
    words[11] = projection[1][1].to_bits();
    words[15] = projection[3][2].to_bits();
    words[16] = projection[2][2].to_bits();
    words[17..19].copy_from_slice(&jitter.map(f32::to_bits));
    words[19] = trace.view.frame as u32;
    if unsafe { trace.stamp.GetDesc() }.Width == super::hit::BOOT_STAMP_BYTES {
        words[2] |= 1 << 31;
    }
    Ok((reads, writes, words))
}

const SOURCE: &str = include_str!("distance.hlsl");

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rrraw::energy::{
        GUIDES_READ,
        tests::{Fixture, READ, bytes_u16, bytes_u32},
    };
    use crate::rrraw::hit::{
        Camera, MismatchRing, MismatchSlot, View, buffer, list2, mark_on, note_on, present_on,
        take_from,
        tests::{camera_fixture, timeline_fixture},
    };
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn rrraw_distance_fill_rejects_bad_normals_and_maps_sky() {
        let mut f = Fixture::new();
        let pass = f.pass(ROOT, "", SOURCE);
        let no_normal_gate = SOURCE.replace("dot(n, sm_n[at.y * 12u + at.x]) > 0.95", "true");
        assert_ne!(no_normal_gate, SOURCE);
        let control = f.pass(ROOT, "", &no_normal_gate);
        let render = [7, 1];
        let fixture = DistanceFixture::new(
            &mut f,
            render,
            render,
            &[0, 0x4000, 0, 0x4a00, 0, 0xbc00, 0],
            &[
                u32::MAX,
                0x80000000,
                0xa0000000,
                0x80000000,
                u32::MAX,
                0x80000000,
                0x80000000,
            ],
            &[
                [0; 4],
                [0x3c00, 0, 0, 0],
                [0, 0, 0x3c00, 0],
                [0, 0, 0x3c00, 0],
                [0, 0, 0x3c00, 0],
                [0, 0, 0x3c00, 0],
                [0, 0, 0x3c00, 0],
            ],
        );
        fixture.mark(&f, None);
        fixture.dispatch(&mut f, &pass, [0.0; 2]);
        let got = f.read(&fixture.output, 2, GUIDES_READ);
        fixture.dispatch(&mut f, &control, [0.0; 2]);
        let falsified = f.read(&fixture.output, 2, GUIDES_READ);
        f.run();
        assert_eq!(
            got.u16_words(),
            [0x7bff, 0x4000, 0x4a00, 0x4a00, 0, 0x7bff, 0x7bff]
        );
        assert_eq!(falsified.u16_words()[2], 0x4000);
    }

    #[test]
    fn rrraw_distance_gpu_stamp_rejects_stale_frame_and_wrong_jitter() {
        let mut f = Fixture::new();
        let pass = f.pass(ROOT, "", SOURCE);
        let drop_sky_source = SOURCE.replace(
            "unwritten_normal(dot(normal, normal)) ? 65504.0 : 0.0",
            "0.0",
        );
        assert_ne!(drop_sky_source, SOURCE);
        let drop_sky = f.pass(ROOT, "", &drop_sky_source);
        let render = [3, 1];
        let fixture = DistanceFixture::new(
            &mut f,
            render,
            [2, 1],
            &[0x4000, 0x4a00],
            &[0x80000000, 0x80000000],
            &[[0, 0, 0x3c00, 0], [0, 0, 0x3c00, 0], [0; 4]],
        );
        fixture.mark(&f, None);
        fixture.dispatch(&mut f, &pass, [0.014, 0.0]);
        let hit = f.read(&fixture.output, 2, GUIDES_READ);
        fixture.dispatch(&mut f, &pass, [0.015, 0.0]);
        let wrong_jitter = f.read(&fixture.output, 2, GUIDES_READ);
        fixture.mark(&f, Some(fixture.trace.view.frame.wrapping_sub(1) as u32));
        fixture.dispatch(&mut f, &pass, [0.0; 2]);
        let stale = f.read(&fixture.output, 2, GUIDES_READ);
        fixture.dispatch(&mut f, &drop_sky, [0.0; 2]);
        let control = f.read(&fixture.output, 2, GUIDES_READ);
        f.run();
        assert_eq!(hit.u16_words(), [0x4000, 0x4000, 0x7bff]);
        assert_eq!(wrong_jitter.u16_words(), [0, 0, 0x7bff]);
        assert_eq!(stale.u16_words(), [0, 0, 0x7bff]);
        assert_eq!(control.u16_words(), [0; 3]);
    }

    #[test]
    fn rrraw_distance_future_draw_cannot_impersonate_the_current_clock() {
        let mut f = Fixture::new();
        let pass = f.pass(ROOT, "", SOURCE);
        let omit_producer_check = SOURCE.replace(" && tile_stamp.Load(16) == frame", "");
        assert_ne!(omit_producer_check, SOURCE);
        let control = f.pass(ROOT, "", &omit_producer_check);
        let render = [1, 1];
        let fixture = DistanceFixture::new(
            &mut f,
            render,
            render,
            &[0x4000],
            &[0x80000000],
            &[[0, 0, 0x3c00, 0]],
        );
        let list = list2(&f.list).unwrap();
        let frame = fixture.trace.view.frame;
        present_on(&list, &fixture.trace.clock, frame);
        mark_on(
            &list,
            &fixture.trace.stamp,
            &fixture.trace.clock,
            [0.0; 2],
            frame + 1,
            None,
        );
        fixture.dispatch(&mut f, &pass, [0.0; 2]);
        let got = f.read(&fixture.output, 2, GUIDES_READ);
        fixture.dispatch(&mut f, &control, [0.0; 2]);
        let wrong_pair = f.read(&fixture.output, 2, GUIDES_READ);
        f.run();
        assert_eq!(got.u16_words(), [0]);
        assert_eq!(wrong_pair.u16_words(), [0x4000]);
    }

    #[test]
    fn rrraw_distance_can_record_before_the_boot_producer() {
        use crate::rrraw::hit::{Stamp, boot_stamp, mark_boot_on};
        let mut f = Fixture::new();
        let pass = f.pass(ROOT, "", SOURCE);
        let mut fixture = DistanceFixture::new(
            &mut f, [1, 1], [1, 1], &[0x4000], &[0x80000000], &[[0, 0, 0x3c00, 0]],
        );
        fixture.trace.stamp = boot_stamp(&f.device).unwrap();
        let producer_view = View { frame: fixture.trace.view.frame + 1, ..fixture.trace.view };
        let camera = fixture.trace.camera;
        // The evaluate uses the producer projection even if its own frame estimate
        // and projection were obtained before the preceding present.
        fixture.trace.camera.projection[3][2] = f32::NAN;
        let alloc: ID3D12CommandAllocator = unsafe {
            f.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap()
        };
        let mut producer: ID3D12GraphicsCommandList = unsafe {
            f.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None).unwrap()
        };
        std::mem::swap(&mut f.list, &mut producer);
        let slot = fixture.feedback.acquire().unwrap();
        fixture.dispatch_with_slot(&mut f, &pass, [0.0; 2], &slot);
        slot.finish(&f.list, 65_541)(crate::host::QueueFence { queue: 0, value: 7 });
        let result = f.read(&fixture.output, 2, GUIDES_READ);
        assert_eq!(fixture.feedback.poll(|_| 6), Ok(None));

        let producer_native = list2(&producer).unwrap();
        present_on(&producer_native, &fixture.trace.clock, producer_view.frame);
        mark_boot_on(&producer_native, &fixture.trace.stamp, &fixture.trace.clock, camera, producer_view, false);
        f.run_lists(&[&producer, &f.list]);
        assert_eq!(fixture.feedback.poll(|_| 7), Ok(Some((65_541, Stamp::Matched))));
        assert_eq!(result.u16_words(), [0x4000]);
    }

    #[test]
    fn rrraw_distance_accepts_interleaved_notes_for_both_consuming_frames() {
        let mut f = Fixture::new();
        let pass = f.pass(ROOT, "", SOURCE);
        let render = [1, 1];
        let mut fixture = DistanceFixture::new(
            &mut f,
            render,
            render,
            &[0x4000],
            &[0x80000000],
            &[[0, 0, 0x3c00, 0]],
        );
        let timeline = timeline_fixture(&f.device);
        let alloc: ID3D12CommandAllocator = unsafe {
            f.device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap()
        };
        let mut next_list: ID3D12GraphicsCommandList = unsafe {
            f.device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                .unwrap()
        };
        let first = fixture.trace.view;
        let second = View {
            frame: first.frame + 1,
            ..first
        };
        let constants = camera_fixture();
        let note = |list, view| {
            note_on(
                &list2(list).unwrap(),
                &timeline,
                view,
                render,
                &fixture.trace.distance,
                &fixture.trace.owners,
                &constants,
                false,
            )
            .unwrap()
        };
        present_on(&list2(&f.list).unwrap(), &timeline.clock, first.frame);
        let first_stamp = note(&f.list, first);
        let next_stamp = note(&next_list, second);
        assert!(first_stamp == next_stamp);

        let cpu_mismatches = AtomicU64::new(0);
        let mut hits = Vec::new();
        for (view, serial) in [(first, 19), (second, 20)] {
            if view == second {
                std::mem::swap(&mut f.list, &mut next_list);
            }
            let jitter = fixture.trace.camera.jitter_pixels(render);
            fixture.trace = take_from(&timeline, view, jitter, &cpu_mismatches).unwrap();
            let slot = fixture.feedback.acquire().unwrap();
            fixture.dispatch_with_slot(&mut f, &pass, jitter, &slot);
            slot.finish(&f.list, serial)(crate::host::QueueFence {
                queue: 0,
                value: serial,
            });
            hits.push(f.read(&fixture.output, 2, GUIDES_READ));
            if view == first {
                present_on(&list2(&f.list).unwrap(), &timeline.clock, second.frame);
            }
        }
        f.run_lists(&[&next_list, &f.list]);
        assert_eq!(cpu_mismatches.load(Ordering::Relaxed), 0);
        use crate::rrraw::hit::Stamp;
        assert_eq!(
            fixture.feedback.poll(|_| 20),
            Ok(Some((19, Stamp::Matched)))
        );
        assert_eq!(
            fixture.feedback.poll(|_| 20),
            Ok(Some((20, Stamp::Matched)))
        );
        assert_eq!(fixture.feedback.poll(|_| 20), Ok(None));
        for hit in hits {
            assert_eq!(hit.u16_words(), [0x4000]);
        }
    }

    #[test]
    fn rrraw_distance_gpu_readback_is_fenced_and_tags_the_token() {
        let mut f = Fixture::new();
        let pass = f.pass(ROOT, "", SOURCE);
        let silent_source = SOURCE.replace(
            "stamp_mismatch[0] = 1u - valid_stamp",
            "stamp_mismatch[0] = 0u",
        );
        assert_ne!(silent_source, SOURCE);
        let silent = f.pass(ROOT, "", &silent_source);
        let render = [1, 1];
        let fixture = DistanceFixture::new(
            &mut f,
            render,
            render,
            &[0x4000],
            &[0x80000000],
            &[[0, 0, 0x3c00, 0]],
        );
        for (pass, serial, stale) in [
            (&pass, 19, None),
            (&pass, 30, Some(70)),
            (&silent, 44, Some(70)),
        ] {
            fixture.mark(&f, stale);
            let slot = fixture.feedback.acquire().unwrap();
            fixture.dispatch_with_slot(&mut f, pass, [0.0; 2], &slot);
            let submitted = slot.finish(&f.list, serial);
            submitted(crate::host::QueueFence {
                queue: 0,
                value: serial,
            });
        }
        assert_eq!(fixture.feedback.poll(|_| 0).unwrap(), None);
        f.run();
        use crate::rrraw::hit::Stamp;
        assert_eq!(
            fixture.feedback.poll(|_| 19).unwrap(),
            Some((19, Stamp::Matched))
        );
        assert_eq!(fixture.feedback.poll(|_| 19).unwrap(), None);
        assert_eq!(
            fixture.feedback.poll(|_| 30).unwrap(),
            Some((30, Stamp::Mismatched))
        );
        assert_eq!(
            fixture.feedback.poll(|_| 44).unwrap(),
            Some((44, Stamp::Matched))
        );
        assert_eq!(fixture.feedback.poll(|_| 44).unwrap(), None);
    }

    struct DistanceFixture {
        trace: Matched,
        depth: ID3D12Resource,
        normals: ID3D12Resource,
        output: ID3D12Resource,
        feedback: MismatchRing,
    }

    impl DistanceFixture {
        fn new(
            f: &mut Fixture,
            render: [u32; 2],
            grid: [u32; 2],
            distances: &[u16],
            owners: &[u32],
            normals: &[[u16; 4]],
        ) -> Self {
            let pixels = (render[0] * render[1]) as usize;
            let distance = f.texture(
                grid,
                DXGI_FORMAT_R16G16_FLOAT,
                4,
                &bytes_u16(distances.iter().flat_map(|&d| [d, 0])),
                READ,
                false,
            );
            let owners = f.texture(
                grid,
                DXGI_FORMAT_R32_UINT,
                4,
                &bytes_u32(owners.iter().copied()),
                READ,
                false,
            );
            let depth = f.texture(
                render,
                DXGI_FORMAT_R32_FLOAT,
                4,
                &bytes_u32(std::iter::repeat_n(0.5f32.to_bits(), pixels)),
                READ,
                false,
            );
            let normals = f.texture(
                render,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                8,
                &bytes_u16(normals.iter().flatten().copied()),
                READ,
                false,
            );
            let output = f.texture(
                render,
                DXGI_FORMAT_R16_FLOAT,
                2,
                &bytes_u16(std::iter::repeat_n(0x1234, pixels)),
                GUIDES_READ,
                true,
            );
            let identity =
                std::array::from_fn(|r| std::array::from_fn(|c| f32::from(u8::from(r == c))));
            let projection = [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 0.0, -1.0],
                [0.0, 0.0, 1.0, 0.0],
            ];
            let camera = Camera {
                world_to_view: identity,
                view_to_world: identity,
                position: [0.0; 3],
                jitter: [0.0; 2],
                projection,
            };
            let trace = Matched {
                distance,
                owners,
                grid,
                camera,
                view: View {
                    frame: 71,
                    depth_serial: 3,
                    render,
                },
                clock: buffer(&f.device).unwrap(),
                stamp: buffer(&f.device).unwrap(),
            };
            Self {
                trace,
                depth,
                normals,
                output,
                feedback: MismatchRing::new(&f.device).unwrap(),
            }
        }

        fn mark(&self, f: &Fixture, stale: Option<u32>) {
            let list = list2(&f.list).unwrap();
            present_on(&list, &self.trace.clock, self.trace.view.frame);
            mark_on(
                &list,
                &self.trace.stamp,
                &self.trace.clock,
                [0.0; 2],
                self.trace.view.frame,
                stale,
            );
        }

        fn dispatch(&self, f: &mut Fixture, pass: &ComputePass, jitter: [f32; 2]) {
            let slot = self.feedback.acquire().unwrap();
            self.dispatch_with_slot(f, pass, jitter, &slot);
        }

        fn dispatch_with_slot(
            &self,
            f: &mut Fixture,
            pass: &ComputePass,
            jitter: [f32; 2],
            slot: &MismatchSlot<'_>,
        ) {
            let render = self.trace.view.render;
            let (reads, [output], words) = bindings(
                &self.trace,
                &self.depth,
                &self.normals,
                &self.output,
                render,
                jitter,
            )
            .unwrap();
            f.dispatch(
                pass,
                &reads,
                &[output, slot.view()],
                &words,
                groups(render, 8),
                OutputState::Read,
            );
        }
    }
}
