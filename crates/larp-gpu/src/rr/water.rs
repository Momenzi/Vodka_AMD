//! The water's surface for Ray Reconstruction's guides. The title draws water after its G-buffer,
//! so without this a pixel of water has the ground below in the guides, or nothing, and keeps the
//! noise of its reflections (idea from larp-more-better's water guide).
//!
//! The title's textures are read right after the dispatch that reads them itself, its water ray
//! prepass: later in the frame their memory may be another texture's and their layout one no shader
//! can read. What it read is kept in two textures of ours, for one conversion:
//! - Each prepass takes a turn, which the card writes beside the water. A conversion takes the
//!   newest turn, once, and its shader leaves water of any other. So lists run in another order
//!   than they were recorded in, or a frame that had no conversion, show no water, not old water.
//! - Only the size of the view that Ray Reconstruction last had is kept, and none of a frame where
//!   two views of that size have water.
//! - The title prepares water at most once a frame, and only with water in view.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::convert;
use crate::host::HostList;

pub(super) const SURFACE: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;
pub(super) const DEPTH: DXGI_FORMAT = DXGI_FORMAT_R32_FLOAT;

const IDLE_FRAMES: u64 = 300;
const PRESSURE_IDLE_FRAMES: u64 = 60;

fn card_at_target_for(card: Option<crate::cardmem::Figures>) -> bool {
    card.is_some_and(|f| f.budget != 0 && f.used >= f.target())
}

fn card_at_target() -> bool {
    card_at_target_for(crate::cardmem::figures())
}

/// The view the last conversion was for, and which prepass left it water. Frames are those of
/// [`crate::queue::presented`].
struct Turns {
    view: Option<([u32; 2], u64)>,
    turn: u32,
    /// The turn and its frame.
    left: Option<(u32, u64)>,
    /// The frame in which a second prepass came before the first was taken.
    twice: Option<u64>,
}

impl Turns {
    const fn new() -> Turns {
        Turns { view: None, turn: 0, left: None, twice: None }
    }

    /// Whether water of `size` in frame `now` is for a view Ray Reconstruction has.
    fn wanted(&self, size: [u32; 2], now: u64) -> bool {
        self.view.is_some_and(|(view, frame)| view == size && now.saturating_sub(frame) <= super::fresh_frames())
    }

    /// The turn a prepass in frame `now` keeps its water in; `None` where another did already.
    fn next(&mut self, now: u64) -> Option<u32> {
        if self.left.as_ref().is_some_and(|(_, frame)| *frame == now) {
            self.left = None;
            self.twice = Some(now);
        }
        (self.twice != Some(now)).then(|| {
            self.turn = (self.turn + 1) % convert::TURNS;
            self.turn
        })
    }

    /// An upscaling of a view of `size` in frame `now`: the turn it is to show, and its frame.
    /// Whether or not it shows it, no later one does.
    fn take(&mut self, size: [u32; 2], now: u64) -> Option<(u32, u64)> {
        let same = self.view.replace((size, now)).is_some_and(|(view, _)| view == size);
        self.left.take().filter(|_| same)
    }
}

/// Ours, both the size of the view and at rest readable by shaders.
#[derive(Debug, PartialEq, Eq)]
struct Kept<R = ID3D12Resource> {
    size: [u32; 2],
    used: u64,
    /// Normals packed as the G-buffer's. In alpha the roughness, 6 bits, below the turn.
    surface: R,
    depth: R,
}

struct Water<R = ID3D12Resource> {
    turns: Turns,
    upscale: u64,
    kept: Option<Kept<R>>,
    logged_size: Option<[u32; 2]>,
}

impl<R> Water<R> {
    const fn new() -> Self {
        Self { turns: Turns::new(), upscale: 0, kept: None, logged_size: None }
    }

    /// Without a view no prepass of a frame still on its way makes the textures again.
    fn release(&mut self) -> Option<Kept<R>> {
        (self.turns.view, self.turns.left) = (None, None);
        self.logged_size = None;
        self.kept.take()
    }

    fn evict_idle(&mut self, now: u64, at_target: impl FnOnce() -> bool) -> Option<Kept<R>> {
        let age = now.saturating_sub(self.kept.as_ref()?.used);
        let evict = age >= IDLE_FRAMES || (age >= PRESSURE_IDLE_FRAMES && at_target());
        if evict {
            self.turns.left = None;
            self.kept.take()
        } else {
            None
        }
    }

    fn forget_at(
        &mut self,
        now: u64,
        stale: impl Fn(u64) -> bool,
        at_target: impl FnOnce() -> bool,
    ) -> Option<Kept<R>> {
        self.turns.left.take_if(|(_, frame)| stale(*frame));
        if self.turns.left.is_some() {
            return None;
        }
        self.evict_idle(now, at_target)
    }
}

impl<R: Clone> Water<R> {
    fn take_at(
        &mut self,
        size: [u32; 2],
        now: u64,
        at_target: impl FnOnce() -> bool,
    ) -> (Option<Taken<R>>, Option<Kept<R>>) {
        if let Some((turn, frame)) = self.turns.take(size, now)
            && let Some(kept) = self.kept.as_mut().filter(|kept| kept.size == size)
        {
            kept.used = kept.used.max(now);
            let taken = Taken {
                surface: kept.surface.clone(),
                depth: kept.depth.clone(),
                turn,
                frame,
                upscale: self.upscale,
            };
            return (Some(taken), None);
        }
        (None, self.evict_idle(now, at_target))
    }
}

// SAFETY: D3D12 resources are free-threaded; reached under `WATER`'s lock.
unsafe impl Send for Water {}
static WATER: Mutex<Water> = Mutex::new(Water::new());

fn water() -> std::sync::MutexGuard<'static, Water> {
    WATER.lock().unwrap_or_else(|e| e.into_inner())
}

fn retire_kept(kept: Option<Kept>) {
    if let Some(kept) = kept {
        crate::host::retire(kept.surface);
        crate::host::retire(kept.depth);
    }
}

/// Lets the textures go. Water is kept again once Ray Reconstruction has another view.
pub(super) fn release() {
    let kept = water().release();
    retire_kept(kept);
}

/// Forgets water left in a frame that is `stale`, and lets idle guide textures go.
pub(super) fn forget(stale: impl Fn(u64) -> bool) {
    let now = crate::queue::presented() + 1;
    let evicted = water().forget_at(now, stale, card_at_target);
    retire_kept(evicted);
}

/// The title's textures, as its prepass has them bound: whole, and not views of others' memory.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Bound {
    pub surface: usize,
    pub depth: usize,
}

/// Whether `desc` is one a pass of ours can read by pixel.
fn plain(desc: &D3D12_RESOURCE_DESC) -> bool {
    desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && desc.DepthOrArraySize == 1
        && desc.SampleDesc.Count == 1
        && !desc.Flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
}

/// The format to read a depth texture's depth with.
pub(super) fn depth_view(desc: &D3D12_RESOURCE_DESC) -> Option<DXGI_FORMAT> {
    let view = match desc.Format {
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_R32_FLOAT => DXGI_FORMAT_R32_FLOAT,
        DXGI_FORMAT_R32G8X24_TYPELESS => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
        DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_R16_UNORM => DXGI_FORMAT_R16_UNORM,
        _ => return None,
    };
    plain(desc).then_some(view)
}

/// The size of the prepass' surface and depth, and the formats to read them with.
fn readable(surface: &D3D12_RESOURCE_DESC, depth: &D3D12_RESOURCE_DESC) -> Option<([u32; 2], [DXGI_FORMAT; 2])> {
    let known = plain(surface) && matches!(surface.Format, DXGI_FORMAT_R8G8B8A8_TYPELESS | DXGI_FORMAT_R8G8B8A8_UNORM);
    let same = (surface.Width, surface.Height) == (depth.Width, depth.Height);
    let size = [u32::try_from(surface.Width).ok()?, surface.Height];
    (known && same).then_some((size, [SURFACE, depth_view(depth)?]))
}

/// Right after the title's water ray prepass was recorded into `list` with `bound`: records the
/// copy of what it read. Whether it did, and so left the list in a state of its own.
pub(crate) fn keep(list: &HostList, bound: Bound, upscale: u64) -> bool {
    match record(list, bound, upscale) {
        Ok(recorded) => recorded,
        Err(why) => {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::info!("Ray Reconstruction: a view's water is left out of the guides: {why} (said once)");
            }
            false
        }
    }
}

fn record(list: &HostList, bound: Bound, upscale: u64) -> Result<bool, String> {
    // The conversion runs on the graphics queue. A write from another could meet its read.
    if list.compute {
        return Err("its rays are prepared on the compute queue".to_owned());
    }
    let Some(host) = crate::host::host() else {
        return Err("host device unavailable".to_owned());
    };
    let copy = |resource: usize| {
        let held = crate::resource::held_texture(resource).ok_or("one of its textures is released")?;
        if crate::resource::alias_of(held.get()).is_some() {
            return Err("one of its textures is another's memory");
        }
        crate::resource::host_copy_made(held.get()).ok_or("one of its textures has no host copy")
    };
    let (surface, depth) = (copy(bound.surface)?, copy(bound.depth)?);
    // SAFETY: live D3D12 resources, both of them.
    let (surface_desc, depth_desc) = unsafe { (surface.texture.GetDesc(), depth.texture.GetDesc()) };
    let (size, views) = readable(&surface_desc, &depth_desc).ok_or_else(|| {
        format!(
            "its surface is {}x{} format {}, its depth {}x{} format {}",
            surface_desc.Width, surface_desc.Height, surface_desc.Format.0, depth_desc.Width, depth_desc.Height, depth_desc.Format.0
        )
    })?;
    let now = crate::queue::presented() + 1;
    // Held to the end: a turn is recorded whole before the next.
    let mut water = water();
    if !water.turns.wanted(size, now) {
        let evicted = water.evict_idle(now, card_at_target);
        drop(water);
        retire_kept(evicted);
        return Ok(false);
    }
    let made = convert::made_for_map(&host.device)?;
    let Some(turn) = water.turns.next(now) else {
        return Err("two views of its size have water in one frame".to_owned());
    };
    let mut replaced = None;
    if water.kept.as_ref().is_none_or(|kept| kept.size != size) {
        replaced = water.kept.take();
        let make = |format| convert::create_texture(&host.device, size, format).map_err(|e| format!("no texture to keep it in: {e}"));
        let created = (|| Ok::<_, String>(Kept { size, used: now, surface: make(SURFACE)?, depth: make(DEPTH)? }))();
        match created {
            Ok(kept) => {
                water.kept = Some(kept);
                if water.logged_size != Some(size) {
                    water.logged_size = Some(size);
                    tracing::info!(?size, "Ray Reconstruction: the water's surface joins the guides");
                }
            }
            Err(err) => {
                drop(water);
                retire_kept(replaced);
                return Err(err);
            }
        }
    }
    let Some(kept) = water.kept.as_mut() else {
        drop(water);
        retire_kept(replaced);
        return Err("no texture to keep it in".to_owned());
    };
    let from = [(&surface.texture, views[0]), (&depth.texture, views[1])];
    if let Err(err) = convert::record_keep(list, &host.device, made, size, turn, from, [&kept.surface, &kept.depth]) {
        drop(water);
        retire_kept(replaced);
        return Err(err);
    }
    kept.used = kept.used.max(now);
    water.upscale = upscale;
    water.turns.left = Some((turn, now));
    drop(water);
    retire_kept(replaced);
    Ok(true)
}

/// The newest water of a view of `size`, for the one upscaling that asks.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Taken<R = ID3D12Resource> {
    pub surface: R,
    pub depth: R,
    pub turn: u32,
    pub frame: u64,
    pub upscale: u64,
}

/// To be asked by every upscaling Ray Reconstruction is wanted for, before it can fail: water one
/// leaves is not the next one's.
pub(super) fn take(size: [u32; 2]) -> Option<Taken> {
    let now = crate::queue::presented() + 1;
    let (taken, evicted) = water().take_at(size, now, card_at_target);
    retire_kept(evicted);
    taken
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc(format: i32, size: [u32; 2]) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size[0]),
            Height: size[1],
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT(format),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        }
    }

    const VIEW: [u32; 2] = [1712, 960];

    /// A prepass in frame `now` whose water is recorded.
    fn prepass(turns: &mut Turns, now: u64) -> Option<u32> {
        let turn = turns.wanted(VIEW, now).then(|| turns.next(now)).flatten()?;
        turns.left = Some((turn, now));
        Some(turn)
    }

    #[test]
    fn each_conversion_takes_the_water_of_its_own_frame_once() {
        let mut turns = Turns::new();
        // Nothing is kept before Ray Reconstruction had a view, nor of another size.
        assert_eq!(prepass(&mut turns, 1), None);
        assert_eq!(turns.take(VIEW, 1), None);
        assert!(turns.wanted(VIEW, 2) && !turns.wanted([856, 480], 2) && !turns.wanted(VIEW, 60));
        let mut last = 0;
        for now in 2..12 {
            let turn = prepass(&mut turns, now).unwrap();
            assert_ne!(turn, last);
            last = turn;
            // The title may have presented in between.
            assert_eq!(turns.take(VIEW, now + now % 2), Some((turn, now)));
            assert_eq!(turns.take(VIEW, now + 1), None, "taken once, and none of a frame without water");
        }
    }

    #[test]
    fn water_of_a_skipped_frame_or_of_two_views_is_dropped() {
        let mut turns = Turns::new();
        turns.take(VIEW, 1);
        prepass(&mut turns, 2).unwrap();
        // Its upscaling took it and failed: the next, of a frame without water, has none.
        assert!(turns.take(VIEW, 2).is_some());
        assert_eq!(turns.take(VIEW, 3), None);
        // A newer one replaces it.
        prepass(&mut turns, 4).unwrap();
        let newer = prepass(&mut turns, 5).unwrap();
        assert_eq!(turns.take(VIEW, 5), Some((newer, 5)));
        // Which of two is the view's? Neither is shown, nor a third.
        prepass(&mut turns, 6).unwrap();
        assert_eq!((prepass(&mut turns, 6), prepass(&mut turns, 6)), (None, None));
        assert_eq!(turns.take(VIEW, 6), None);
        // Another size of view takes none of this one's.
        prepass(&mut turns, 7).unwrap();
        assert_eq!(turns.take([856, 480], 7), None);
        assert_eq!(prepass(&mut turns, 8), None);
        turns.take(VIEW, 8);
        assert!(prepass(&mut turns, 9).is_some());
    }

    #[test]
    fn no_water_is_kept_after_a_release_until_the_next_view() {
        let mut water = Water::<u32>::new();
        water.turns.take(VIEW, 1);
        prepass(&mut water.turns, 2).unwrap();
        water.release();
        assert_eq!(prepass(&mut water.turns, 2), None);
        assert_eq!(prepass(&mut water.turns, 3), None);
        assert_eq!(water.turns.take(VIEW, 4), None);
        assert!(prepass(&mut water.turns, 5).is_some());
    }

    fn record_fake(water: &mut Water<u32>, now: u64, upscale: u64) -> Option<u32> {
        let turn = prepass(&mut water.turns, now)?;
        let kept = water.kept.get_or_insert(Kept { size: VIEW, used: now, surface: 11, depth: 22 });
        kept.used = kept.used.max(now);
        water.upscale = upscale;
        Some(turn)
    }

    #[test]
    fn idle_textures_evict_after_300_dry_frames_and_keep_the_view_ready() {
        let mut water = Water::<u32>::new();
        assert_eq!(water.take_at(VIEW, 1, || panic!("no textures kept yet")), (None, None));
        let turn = record_fake(&mut water, 2, 9).unwrap();
        let (taken, evicted) = water.take_at(VIEW, 2, || panic!("wet frame never evicts"));
        assert_eq!(evicted, None);
        assert_eq!(
            taken,
            Some(Taken { surface: 11, depth: 22, turn, frame: 2, upscale: 9 }),
        );

        for now in 3..(2 + IDLE_FRAMES) {
            assert_eq!(water.take_at(VIEW, now, || false), (None, None), "frame {now}");
            assert!(water.kept.is_some());
        }
        let (taken, evicted) = water.take_at(VIEW, 2 + IDLE_FRAMES, || panic!("300 frames always evicts"));
        assert_eq!(taken, None);
        assert_eq!(evicted, Some(Kept { size: VIEW, used: 2, surface: 11, depth: 22 }));
        assert!(water.kept.is_none());

        // Unlike release(), idle eviction preserves the view so the first wet frame captures again.
        assert!(water.turns.wanted(VIEW, 3 + IDLE_FRAMES));
        assert!(record_fake(&mut water, 3 + IDLE_FRAMES, 10).is_some());
        assert!(water.kept.is_some());
    }

    #[test]
    fn vram_target_pressure_evicts_idle_textures_after_60_frames() {
        use crate::cardmem::Figures;

        const GIB: u64 = 1 << 30;
        assert!(!card_at_target_for(None));
        assert!(!card_at_target_for(Some(Figures { budget: 0, system: 0, used: 8 * GIB })));
        let card = Figures { budget: 8 * GIB, system: 8 * GIB, used: 0 };
        let target = card.target();
        assert!(!card_at_target_for(Some(Figures { used: target - 1, ..card })));
        assert!(card_at_target_for(Some(Figures { used: target, ..card })));
        assert!(card_at_target_for(Some(Figures { used: card.budget, ..card })));

        let mut water = Water::<u32>::new();
        water.take_at(VIEW, 9, || false);
        record_fake(&mut water, 10, 1).unwrap();
        assert!(water.take_at(VIEW, 10, || true).0.is_some());

        // Reuse before 60 dry frames refreshes the idle age.
        for now in 11..40 {
            assert_eq!(water.take_at(VIEW, now, || panic!("under 60 frames skips check")), (None, None));
        }
        record_fake(&mut water, 40, 2).unwrap();
        assert!(water.take_at(VIEW, 41, || true).0.is_some());

        for now in 42..(41 + PRESSURE_IDLE_FRAMES) {
            assert_eq!(water.take_at(VIEW, now, || true), (None, None), "frame {now}");
        }
        // Calm headroom keeps the textures past 60 frames; target pressure evicts them at 60.
        assert_eq!(water.take_at(VIEW, 41 + PRESSURE_IDLE_FRAMES, || false), (None, None));
        assert!(water.kept.is_some());
        let (taken, evicted) = water.take_at(VIEW, 41 + PRESSURE_IDLE_FRAMES, || true);
        assert_eq!(taken, None);
        assert_eq!(evicted, Some(Kept { size: VIEW, used: 41, surface: 11, depth: 22 }));
        assert!(water.kept.is_none());
    }

    #[test]
    fn forget_evicts_expired_textures_without_dropping_warm_or_retained_ones() {
        let mut water = Water::<u32>::new();
        water.take_at(VIEW, 9, || false);
        record_fake(&mut water, 10, 1).unwrap();

        // Warm cut forgets the stale turn while keeping the allocated guide textures.
        assert_eq!(water.forget_at(25, |_| true, || true), None);
        assert_eq!(water.turns.left, None);
        assert!(water.kept.is_some());

        // Retained turn for the current frame is never evicted by forget.
        water.turns.left = Some((1, 80));
        assert_eq!(water.forget_at(80, |frame| frame != 80, || true), None);
        assert_eq!(water.turns.left, Some((1, 80)));
        assert!(water.kept.is_some());

        // Once the turn is stale and idle age reaches the active limit, forget evicts kept.
        assert_eq!(water.forget_at(10 + PRESSURE_IDLE_FRAMES, |_| true, || false), None);
        assert_eq!(
            water.forget_at(10 + PRESSURE_IDLE_FRAMES, |_| true, || true),
            Some(Kept { size: VIEW, used: 10, surface: 11, depth: 22 }),
        );
        assert!(water.kept.is_none());

        water.take_at(VIEW, 99, || false);
        record_fake(&mut water, 100, 2).unwrap();
        assert_eq!(water.forget_at(100 + IDLE_FRAMES - 1, |_| true, || false), None);
        assert!(water.kept.is_some());
        assert_eq!(
            water.forget_at(100 + IDLE_FRAMES, |_| true, || false),
            Some(Kept { size: VIEW, used: 100, surface: 11, depth: 22 }),
        );
        assert!(water.kept.is_none());
    }

    #[test]
    fn retired_water_guide_textures_release_ray_reconstruction_pool_bytes() {
        if crate::descriptor::stage::run_isolated_with(
            "rr::water::tests::retired_water_guide_textures_release_ray_reconstruction_pool_bytes",
            |cmd| {
                cmd.env_remove("LARP_OPT_RELEASE_HELD");
            },
        ) {
            return;
        }
        let Some(host) = crate::host::host() else {
            return;
        };
        let rr_bytes = || {
            crate::hostmem::now().pools[crate::hostmem::Pool::RayReconstruction as usize]
                [crate::hostmem::Place::Card as usize]
        };
        let before = rr_bytes();
        let size = [64, 64];
        let install = || {
            let surface = convert::create_texture(&host.device, size, SURFACE).unwrap();
            let depth = convert::create_texture(&host.device, size, DEPTH).unwrap();
            let mut w = water();
            w.turns.view = Some((size, 1));
            w.kept = Some(Kept { size, used: 1, surface, depth });
        };

        install();
        assert!(rr_bytes() > before);
        // Frame clock is 1 (presented() == 0), so used: 1 is 0 frames old and stays resident.
        forget(|_| true);
        assert!(water().kept.is_some());
        assert!(rr_bytes() > before);

        let evicted = water().forget_at(1 + IDLE_FRAMES, |_| true, || false);
        assert!(evicted.is_some());
        retire_kept(evicted);
        assert!(water().kept.is_none());
        assert_eq!(rr_bytes(), before);

        install();
        assert!(rr_bytes() > before);
        release();
        assert!(water().kept.is_none());
        assert_eq!(rr_bytes(), before);
    }

    #[test]
    fn water_is_read_only_in_shapes_the_pass_knows() {
        let size = [1712, 960];
        // As the title makes them.
        assert_eq!(readable(&desc(28, size), &desc(39, size)), Some((size, [SURFACE, DXGI_FORMAT_R32_FLOAT])));
        assert_eq!(readable(&desc(27, size), &desc(19, size)), Some((size, [SURFACE, DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS])));
        // Another size of either, or a surface that is no packed colour.
        assert_eq!(readable(&desc(28, size), &desc(39, [856, 480])), None);
        assert_eq!(readable(&desc(10, size), &desc(39, size)), None);
        for bad in [
            D3D12_RESOURCE_DESC { DepthOrArraySize: 2, ..desc(39, size) },
            D3D12_RESOURCE_DESC { SampleDesc: DXGI_SAMPLE_DESC { Count: 4, Quality: 0 }, ..desc(39, size) },
            D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE, ..desc(39, size) },
        ] {
            assert_eq!(readable(&desc(28, size), &bad), None);
        }
    }

    #[test]
    fn depth_formats_no_shader_reads_are_refused() {
        // D32, D16 and D32S8 themselves, and R16_FLOAT, whose bits are no R16_UNORM.
        for format in [40, 55, 20, 54, 28] {
            assert_eq!(depth_view(&desc(format, [64, 64])), None, "format {format}");
        }
        assert_eq!(depth_view(&desc(53, [64, 64])), Some(DXGI_FORMAT_R16_UNORM));
    }
}
