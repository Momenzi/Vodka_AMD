// VODKA Continued, 2026-12-29. Share silent narration with Native without logging the title's text.
//! Accessibility: speech synthesis for the title's narration. No voice is
//! installed here, and every stream is valid WAVE audio of no length, so
//! narration is silent.
// shortcut: silent speech. The host's engine (SAPI through COM, or WinRT
// speech synthesis) needs COM bindings this crate has only in diagnostics
// builds, plus voice enumeration and SSML the title sends (slot 0xa8); the
// title then plays the empty stream and goes on.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::{c_char, c_void};

use super::xgameruntime::{
    E_NOT_SUFFICIENT_BUFFER, Guid, HRESULT, Interface, Methods, Object, S_OK, add_ref, missing, put,
};

/// Closed captions, high contrast, speech to text and synthesis.
pub const PROVIDER: Guid = Guid::new(
    0x3e24_1977,
    0x6237,
    0x41e9,
    [0x85, 0x59, 0x10, 0x2c, 0x2d, 0x99, 0x83, 0xf1],
);
/// Unchanged since 2020.
pub const IID: Guid = Guid::new(
    0xd722_b373,
    0x8c4d,
    0x4692,
    [0x9e, 0x51, 0xd6, 0xad, 0x9b, 0x37, 0xaa, 0x7d],
);

pub static OBJECT: Object = Object::new("accessibility", &VTABLE);
pub const INTERFACES: &[Interface] = &[(PROVIDER, IID, &OBJECT)];

/// A WAVE file of 16 kHz mono 16-bit PCM with no samples: RIFF size 36,
/// a 16-byte format chunk (PCM, 1 channel, 16,000 Hz, 32,000 bytes/s,
/// block 2, 16 bits), an empty data chunk.
const SILENCE: [u8; 44] =
    *b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\0\0\0\0";

/// Synthesizers and streams hold nothing, so their handles are fixed
/// addresses and closing them is free.
static SYNTHESIZER: u8 = 0;
static STREAM: u8 = 0;

type This = *const Object;

/// No voice is installed, so the callback never runs.
extern "system" fn enumerate_voices(
    _: This,
    _context: *mut c_void,
    _callback: *const c_void,
) -> HRESULT {
    S_OK
}
extern "system" fn create(_: This, out: *mut *const u8) -> HRESULT {
    put(out, &raw const SYNTHESIZER)
}
extern "system" fn close(_: This, _: *const u8) -> HRESULT {
    S_OK
}
extern "system" fn set_default_voice(_: This, _: *const u8) -> HRESULT {
    S_OK
}
extern "system" fn set_custom_voice(_: This, _: *const u8, _voice: *const c_char) -> HRESULT {
    S_OK
}
extern "system" fn create_stream(
    _: This,
    _: *const u8,
    _words: *const c_char,
    out: *mut *const u8,
) -> HRESULT {
    put(out, &raw const STREAM)
}
extern "system" fn stream_size(_: This, _: *const u8, out: *mut usize) -> HRESULT {
    put(out, SILENCE.len())
}
extern "system" fn stream_data(
    _: This,
    _: *const u8,
    size: usize,
    buffer: *mut u8,
    used: *mut usize,
) -> HRESULT {
    if buffer.is_null() || size < SILENCE.len() {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    // SAFETY: the buffer holds `size` bytes, checked above.
    unsafe { buffer.copy_from_nonoverlapping(SILENCE.as_ptr(), SILENCE.len()) };
    if !used.is_null() {
        // SAFETY: checked non-null.
        unsafe { used.write(SILENCE.len()) };
    }
    S_OK
}

static VTABLE: Methods<22> = Methods([
    missing::<0> as *const (),
    add_ref as *const (),
    add_ref as *const (),
    missing::<3> as *const (),      // 0x18 closed captions
    missing::<4> as *const (),      // 0x20
    missing::<5> as *const (),      // 0x28 high contrast
    missing::<6> as *const (),      // 0x30 speech to text
    missing::<7> as *const (),      // 0x38
    enumerate_voices as *const (),  // 0x40
    create as *const (),            // 0x48
    close as *const (),             // 0x50
    set_default_voice as *const (), // 0x58
    set_custom_voice as *const (),  // 0x60
    create_stream as *const (),     // 0x68 from text
    close as *const (),             // 0x70 a stream
    stream_size as *const (),       // 0x78
    stream_data as *const (),       // 0x80
    missing::<17> as *const (),     // 0x88 speech to text
    missing::<18> as *const (),     // 0x90
    missing::<19> as *const (),     // 0x98
    missing::<20> as *const (),     // 0xa0
    create_stream as *const (),     // 0xa8 from SSML
]);

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::xgameruntime::{E_INVALIDARG, E_NOTIMPL};
    use std::ptr::{null, null_mut};

    #[test]
    fn silent_narration_keeps_the_titles_method_slots() {
        let this = &raw const OBJECT;
        assert_eq!(add_ref(this), 1);
        for slot in [3, 4, 5, 6, 7, 17, 18, 19, 20] {
            assert!(!VTABLE.0[slot].is_null());
        }
        assert_eq!(missing::<3>(this), E_NOTIMPL);
        assert_eq!(missing::<17>(this), E_NOTIMPL);
        assert_eq!(VTABLE.0[8..17], [
            enumerate_voices as *const (), create as *const (), close as *const (),
            set_default_voice as *const (), set_custom_voice as *const (), create_stream as *const (),
            close as *const (), stream_size as *const (), stream_data as *const (),
        ]);
        assert_eq!(VTABLE.0[21], create_stream as *const ());
        assert_eq!(enumerate_voices(this, null_mut(), null()), S_OK);
        assert_eq!(create(this, null_mut()), E_INVALIDARG);
        let mut synth = null();
        assert_eq!(create(this, &mut synth), S_OK);
        assert!(!synth.is_null());
        assert_eq!(set_default_voice(this, synth), S_OK);
        assert_eq!(set_custom_voice(this, synth, c"fixture".as_ptr()), S_OK);
        assert_eq!(close(this, synth), S_OK);
    }

    #[test]
    fn text_and_ssml_give_an_empty_pcm_stream_without_overwriting_short_buffers() {
        let this = &raw const OBJECT;
        let mut synth = null();
        assert_eq!(create(this, &mut synth), S_OK);
        for words in [c"test".as_ptr(), c"<speak>test</speak>".as_ptr(), null()] {
            let mut stream = null();
            assert_eq!(create_stream(this, synth, words, null_mut()), E_INVALIDARG);
            assert_eq!(create_stream(this, synth, words, &mut stream), S_OK);
            assert!(!stream.is_null());
            let mut size = 0;
            assert_eq!(stream_size(this, stream, null_mut()), E_INVALIDARG);
            assert_eq!(stream_size(this, stream, &mut size), S_OK);
            assert_eq!(size, 44);
            let mut used = 99;
            let mut bytes = [0xcc; 48];
            assert_eq!(stream_data(this, stream, size, null_mut(), &mut used), E_NOT_SUFFICIENT_BUFFER);
            for n in 0..size {
                assert_eq!(stream_data(this, stream, n, bytes.as_mut_ptr(), &mut used), E_NOT_SUFFICIENT_BUFFER);
            }
            assert_eq!((used, bytes), (99, [0xcc; 48]));
            assert_eq!(stream_data(this, stream, size, bytes.as_mut_ptr(), null_mut()), S_OK);
            assert_eq!(&bytes[..12], b"RIFF\x24\0\0\0WAVE");
            assert_eq!(&bytes[12..20], b"fmt \x10\0\0\0");
            assert_eq!(&bytes[20..24], &[1, 0, 1, 0]);
            assert_eq!(&bytes[24..28], &16000u32.to_le_bytes());
            assert_eq!(&bytes[28..32], &32000u32.to_le_bytes());
            assert_eq!(&bytes[32..36], &[2, 0, 16, 0]);
            assert_eq!(&bytes[36..44], b"data\0\0\0\0");
            assert_eq!(stream_data(this, stream, bytes.len(), bytes.as_mut_ptr(), &mut used), S_OK);
            assert_eq!((used, &bytes[44..]), (size, &[0xcc; 4][..]));
            assert_eq!(close(this, stream), S_OK);
        }
        assert_eq!(close(this, synth), S_OK);
    }
}
