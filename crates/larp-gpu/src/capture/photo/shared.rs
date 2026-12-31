// VODKA Continued, 2026-12-29. Normal photo requests and SDR conversion shared with Native.
// Adapted from VODKA Continued 0baee1c6 (GPL-3.0-or-later).
use std::io::{Error, Result};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use windows::Win32::Graphics::Dxgi::Common::*;

pub(super) const PRESENT_TIMEOUT: Duration = Duration::from_secs(2);
use super::{PhotoFrame, half_to_f32};

pub(super) struct PhotoRequests {
    pending: AtomicBool,
    next: AtomicU64,
    slot: Mutex<Option<(u64, Sender<PhotoFrame>)>>,
}

impl PhotoRequests {
    pub(super) const fn new() -> Self {
        Self {
            pending: AtomicBool::new(false),
            next: AtomicU64::new(0),
            slot: Mutex::new(None),
        }
    }

    pub(super) fn request(&self) -> Result<(u64, Receiver<PhotoFrame>)> {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return Err(Error::other("a photo is already waiting for a frame"));
        }
        let id = self.next.fetch_add(1, Relaxed);
        let (send, receive) = mpsc::channel();
        *slot = Some((id, send));
        self.pending.store(true, Relaxed);
        Ok((id, receive))
    }

    pub(super) fn wait(
        &self,
        id: u64,
        receive: Receiver<PhotoFrame>,
        timeout: Duration,
    ) -> Result<PhotoFrame> {
        match receive.recv_timeout(timeout) {
            Ok(photo) => Ok(photo),
            Err(RecvTimeoutError::Disconnected) => Err(Error::other("could not read back the presented frame")),
            Err(RecvTimeoutError::Timeout) => {
                // The presenter may already own our sender and a retry may be queued.
                drop(self.clear_if(|pending_id| pending_id == id));
                Err(Error::other(format!(
                    "no photo frame read back within {} seconds",
                    timeout.as_secs()
                )))
            }
        }
    }

    pub(super) fn take(&self) -> Option<Sender<PhotoFrame>> {
        if !self.pending.load(Relaxed) {
            return None;
        }
        self.clear_if(|_| true)
    }

    fn clear_if(&self, matches: impl FnOnce(u64) -> bool) -> Option<Sender<PhotoFrame>> {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|(id, _)| matches(*id)) {
            self.pending.store(false, Relaxed);
            return slot.take().map(|(_, sender)| sender);
        }
        None
    }
}

pub(super) static PHOTOS: PhotoRequests = PhotoRequests::new();

pub(super) fn pixel_size(format: DXGI_FORMAT) -> Result<usize> {
    match format {
        DXGI_FORMAT_R8G8B8A8_UNORM
        | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
        | DXGI_FORMAT_B8G8R8A8_UNORM
        | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
        | DXGI_FORMAT_R10G10B10A2_UNORM => Ok(4),
        DXGI_FORMAT_R16G16B16A16_FLOAT => Ok(8),
        _ => Err(Error::other(format!("unsupported screenshot format {}", format.0))),
    }
}

pub(super) fn photo_pixel(format: DXGI_FORMAT, p: &[u8], pq: Option<&[f32; 1024]>) -> [u8; 3] {
    match format {
        DXGI_FORMAT_R10G10B10A2_UNORM => {
            let word = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
            let rgb = [word & 1023, (word >> 10) & 1023, (word >> 20) & 1023];
            if let Some(pq) = pq {
                return hdr_to_sdr(rgb.map(|code| pq[code as usize]));
            }
            rgb.map(|code| ((code * 255 + 511) / 1023) as u8)
        }
        DXGI_FORMAT_R16G16B16A16_FLOAT => [0, 2, 4].map(|i| {
            quantize(half_to_f32(u16::from_le_bytes([
                p[i],
                p[i + 1],
            ])))
        }),
        DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => [p[2], p[1], p[0]],
        _ => [p[0], p[1], p[2]],
    }
}

pub(super) fn pq_table(paper_white: f32) -> [f32; 1024] {
    std::array::from_fn(|i| {
        let p = (i as f32 / 1023.0).powf(1.0 / 78.84375);
        ((p - 0.8359375).max(0.0) / (18.851_563 - 18.6875 * p)).powf(1.0 / 0.1593017578125)
            * (10_000.0 / paper_white)
    })
}

pub(super) fn hdr_to_sdr([r, g, b]: [f32; 3]) -> [u8; 3] {
    let rgb = [
        1.660_491 * r - 0.587_641 * g - 0.072_850 * b,
        -0.124_550 * r + 1.132_900 * g - 0.008_349 * b,
        -0.018_151 * r - 0.100_579 * g + 1.118_730 * b,
    ];
    let peak = rgb[0].max(rgb[1]).max(rgb[2]);
    const KNEE: f32 = 0.75;
    let scale = if peak > KNEE {
        (1.0 - (1.0 - KNEE).powi(2) / (peak + 1.0 - 2.0 * KNEE)) / peak
    } else {
        1.0
    };
    rgb.map(|c| {
        let linear = (c * scale).clamp(0.0, 1.0);
        quantize(if linear <= 0.003_130_8 {
            12.92 * linear
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        })
    })
}

fn quantize(c: f32) -> u8 {
    (c.clamp(0.0, 1.0) * 255.0).round() as u8
}
