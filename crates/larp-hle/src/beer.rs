// VODKA Continued, 2026-12-28. Share skuzadev's checked reflection filter switches with Native.
// https://git.gtahub.st/ClemEsBot1/vodka-continued/commit/ba99c9c4ba671e2109edc50dba30d6b21823e895
//! Raw reflections on the title side. The two runtimes share the checked
//! switches while each renderer owns its own recovery and resource tracking.
mod title;

use larp_gpu::rrraw::{ArmReport, TitleMode, TitleSwitch};
pub use title::armed;
use title::{is_stock, turn_stock};

/// Before the title's threads start. An error: a change that failed could not be taken back.
///
/// # Safety
/// `base` must be the mapped retail title, with nothing of it running.
pub unsafe fn arm_at_boot(base: usize, reconstruction: bool) -> Result<(), String> {
    if !larp_gpu::rrraw::configured() {
        larp_gpu::rrraw::decline();
        return Ok(());
    }
    let refuse = |reason: &'static str| {
        larp_gpu::rrraw::arm(ArmReport { sites: 0, hooks: 0, title: TitleMode::Beer, reason });
    };
    if !reconstruction || !larp_gpu::rrraw::requested() {
        println!("raw reflections off: they need DLSS with Ray Reconstruction on at the start");
        refuse("no_ray_reconstruction");
        return Ok(());
    }
    if !larp_gpu::dlss::live() {
        println!("raw reflections off: the game's frame reset is not hooked, so they could not be ended while it runs");
        refuse("no_frame_reset");
        return Ok(());
    }
    // SAFETY: this caller owns startup and the game has not started yet.
    if let Err(reason) = unsafe { title::install(base, false) }? {
        refuse(reason);
        return Ok(());
    }
    larp_gpu::rrraw::on_stand_down(TitleSwitch { turn: turn_stock, turned: is_stock });
    let report = ArmReport { sites: ArmReport::ALL_SITES, hooks: 0, title: TitleMode::Beer, reason: "ok" };
    if larp_gpu::rrraw::arm(report) {
        println!("raw reflections on: traced at the render size, cleaned by Ray Reconstruction");
    }
    Ok(())
}
