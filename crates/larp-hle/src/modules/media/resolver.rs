// VODKA Continued, 2026-12-29. Share the offline Media Foundation resolver with Native.
//! Each runtime supplies its local path translation and host factory.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use super::{HRESULT, S_OK, checked, host_factory};

const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;
pub(super) const E_POINTER: HRESULT = 0x8000_4003_u32 as i32;
/// What Media Foundation answers for a URL scheme it has no handler for.
pub(super) const UNSUPPORTED_SCHEME: HRESULT = 0xC00D_36C3_u32 as i32;

const IID_IUNKNOWN: [u8; 16] = guid(0x0000_0000, 0x0000, 0x0000, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_RESOLVER: [u8; 16] = guid(
    0xFBE5_A32D,
    0xA497,
    0x4B61,
    [0xBB, 0x85, 0x97, 0xB1, 0xA8, 0x48, 0xA6, 0xE3],
);

const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
    let (a, b, c) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes());
    [
        a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6],
        d[7],
    ]
}

pub(super) fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = b
            .get(i + 1..i + 3)
            .filter(|h| h.iter().all(u8::is_ascii_hexdigit))
            .and_then(|h| std::str::from_utf8(h).ok());
        match (b[i], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// The proxy resolver.

/// The host's resolver, called through its method table.
#[repr(C)]
struct Host {
    vtable: *const usize,
}

impl Host {
    /// Method `n` of the host object, typed by the caller.
    unsafe fn method<F: Copy>(this: *mut Host, n: usize) -> F {
        // SAFETY: the caller names the slot's real signature; `this` is the
        // host's live resolver.
        unsafe { std::mem::transmute_copy(&*(*this).vtable.add(n)) }
    }
}

#[repr(C)]
pub struct Resolver {
    vtable: &'static Methods,
    host: *mut Host,
    refs: AtomicU32,
}

type Unknown = *mut c_void;

#[repr(C)]
struct Methods {
    query_interface:
        extern "system" fn(*mut Resolver, *const [u8; 16], *mut *mut c_void) -> HRESULT,
    add_ref: extern "system" fn(*mut Resolver) -> u32,
    release: extern "system" fn(*mut Resolver) -> u32,
    create_from_url: extern "system" fn(
        *mut Resolver,
        *const u16,
        u32,
        Unknown,
        *mut u32,
        *mut Unknown,
    ) -> HRESULT,
    create_from_stream: extern "system" fn(
        *mut Resolver,
        Unknown,
        *const u16,
        u32,
        Unknown,
        *mut u32,
        *mut Unknown,
    ) -> HRESULT,
    begin_from_url: extern "system" fn(
        *mut Resolver,
        *const u16,
        u32,
        Unknown,
        *mut Unknown,
        Unknown,
        Unknown,
    ) -> HRESULT,
    end_from_url: extern "system" fn(*mut Resolver, Unknown, *mut u32, *mut Unknown) -> HRESULT,
    begin_from_stream: extern "system" fn(
        *mut Resolver,
        Unknown,
        *const u16,
        u32,
        Unknown,
        *mut Unknown,
        Unknown,
        Unknown,
    ) -> HRESULT,
    end_from_stream: extern "system" fn(*mut Resolver, Unknown, *mut u32, *mut Unknown) -> HRESULT,
    cancel: extern "system" fn(*mut Resolver, Unknown) -> HRESULT,
}

static METHODS: Methods = Methods {
    query_interface,
    add_ref,
    release,
    create_from_url,
    create_from_stream,
    begin_from_url,
    end_from_url,
    begin_from_stream,
    end_from_stream,
    cancel,
};

fn host(this: *mut Resolver) -> *mut Host {
    // SAFETY: title code calls methods on a proxy we made, alive until its
    // last release.
    unsafe { (*this).host }
}

/// Only the resolver's own interfaces: anything else could hand out the
/// host object unguarded.
extern "system" fn query_interface(
    this: *mut Resolver,
    iid: *const [u8; 16],
    out: *mut *mut c_void,
) -> HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    let iid = unsafe { *iid };
    let found = iid == IID_IUNKNOWN || iid == IID_RESOLVER;
    // SAFETY: checked non-null.
    unsafe {
        out.write(if found {
            this.cast()
        } else {
            std::ptr::null_mut()
        })
    };
    if !found {
        return E_NOINTERFACE;
    }
    add_ref(this);
    S_OK
}

extern "system" fn add_ref(this: *mut Resolver) -> u32 {
    // SAFETY: as in `host`.
    unsafe { (*this).refs.fetch_add(1, Ordering::Relaxed) + 1 }
}

extern "system" fn release(this: *mut Resolver) -> u32 {
    // SAFETY: as in `host`.
    let left = unsafe { (*this).refs.fetch_sub(1, Ordering::AcqRel) } - 1;
    if left == 0 {
        // SAFETY: made by `MFCreateSourceResolver`; this was the last
        // reference, to the proxy and to the host object it holds.
        let proxy = unsafe { Box::from_raw(this) };
        // SAFETY: slot 2 is `Release`.
        let release: extern "system" fn(*mut Host) -> u32 = unsafe { Host::method(proxy.host, 2) };
        release(proxy.host);
    }
    left
}

extern "system" fn create_from_url(
    this: *mut Resolver,
    url: *const u16,
    flags: u32,
    props: Unknown,
    kind: *mut u32,
    object: *mut Unknown,
) -> HRESULT {
    let url = match checked(url) {
        Ok(url) => url,
        Err(error) => {
            if !object.is_null() {
                // SAFETY: the title's out parameter.
                unsafe { object.write(std::ptr::null_mut()) };
            }
            return error;
        }
    };
    let host = host(this);
    // SAFETY: slot 3 is `CreateObjectFromURL`.
    let f: extern "system" fn(
        *mut Host,
        *const u16,
        u32,
        Unknown,
        *mut u32,
        *mut Unknown,
    ) -> HRESULT = unsafe { Host::method(host, 3) };
    f(host, url.as_ptr(), flags, props, kind, object)
}

extern "system" fn begin_from_url(
    this: *mut Resolver,
    url: *const u16,
    flags: u32,
    props: Unknown,
    cookie: *mut Unknown,
    callback: Unknown,
    state: Unknown,
) -> HRESULT {
    let url = match checked(url) {
        Ok(url) => url,
        Err(error) => return error,
    };
    let host = host(this);
    // SAFETY: slot 5 is `BeginCreateObjectFromURL`.
    let f: extern "system" fn(
        *mut Host,
        *const u16,
        u32,
        Unknown,
        *mut Unknown,
        Unknown,
        Unknown,
    ) -> HRESULT = unsafe { Host::method(host, 5) };
    f(host, url.as_ptr(), flags, props, cookie, callback, state)
}

extern "system" fn create_from_stream(
    this: *mut Resolver,
    stream: Unknown,
    url: *const u16,
    flags: u32,
    props: Unknown,
    kind: *mut u32,
    object: *mut Unknown,
) -> HRESULT {
    let host = host(this);
    // SAFETY: slot 4 is `CreateObjectFromByteStream`; the URL is only a
    // hint for picking a handler.
    let f: extern "system" fn(
        *mut Host,
        Unknown,
        *const u16,
        u32,
        Unknown,
        *mut u32,
        *mut Unknown,
    ) -> HRESULT = unsafe { Host::method(host, 4) };
    f(host, stream, url, flags, props, kind, object)
}

extern "system" fn end_from_url(
    this: *mut Resolver,
    result: Unknown,
    kind: *mut u32,
    object: *mut Unknown,
) -> HRESULT {
    let host = host(this);
    // SAFETY: slot 6 is `EndCreateObjectFromURL`.
    let f: extern "system" fn(*mut Host, Unknown, *mut u32, *mut Unknown) -> HRESULT =
        unsafe { Host::method(host, 6) };
    f(host, result, kind, object)
}

#[allow(clippy::too_many_arguments)]
extern "system" fn begin_from_stream(
    this: *mut Resolver,
    stream: Unknown,
    url: *const u16,
    flags: u32,
    props: Unknown,
    cookie: *mut Unknown,
    callback: Unknown,
    state: Unknown,
) -> HRESULT {
    let host = host(this);
    // SAFETY: slot 7 is `BeginCreateObjectFromByteStream`.
    let f: extern "system" fn(
        *mut Host,
        Unknown,
        *const u16,
        u32,
        Unknown,
        *mut Unknown,
        Unknown,
        Unknown,
    ) -> HRESULT = unsafe { Host::method(host, 7) };
    f(host, stream, url, flags, props, cookie, callback, state)
}

extern "system" fn end_from_stream(
    this: *mut Resolver,
    result: Unknown,
    kind: *mut u32,
    object: *mut Unknown,
) -> HRESULT {
    let host = host(this);
    // SAFETY: slot 8 is `EndCreateObjectFromByteStream`.
    let f: extern "system" fn(*mut Host, Unknown, *mut u32, *mut Unknown) -> HRESULT =
        unsafe { Host::method(host, 8) };
    f(host, result, kind, object)
}

extern "system" fn cancel(this: *mut Resolver, cookie: Unknown) -> HRESULT {
    let host = host(this);
    // SAFETY: slot 9 is `CancelObjectCreation`.
    let f: extern "system" fn(*mut Host, Unknown) -> HRESULT = unsafe { Host::method(host, 9) };
    f(host, cookie)
}

/// The host's resolver behind our proxy.
pub extern "system" fn MFCreateSourceResolver(out: *mut *mut Resolver) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    static CREATE: OnceLock<Option<usize>> = OnceLock::new();
    let Some(create) = *CREATE.get_or_init(host_factory) else {
        return UNSUPPORTED_SCHEME;
    };
    // SAFETY: the host's `MFCreateSourceResolver(IMFSourceResolver**)`.
    let create: extern "system" fn(*mut *mut Host) -> HRESULT =
        unsafe { std::mem::transmute(create) };
    let mut host = std::ptr::null_mut();
    let hr = create(&mut host);
    if hr < 0 || host.is_null() {
        return hr;
    }
    let proxy = Box::new(Resolver {
        vtable: &METHODS,
        host,
        refs: AtomicU32::new(1),
    });
    // SAFETY: checked non-null.
    unsafe { out.write(Box::into_raw(proxy)) };
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[repr(C)]
    struct Fixture {
        host: Host,
        calls: Vec<u32>,
        urls: Vec<String>,
    }

    fn record(host: *mut Host, slot: u32, url: *const u16) -> HRESULT {
        // SAFETY: the host is the first field of the test's exclusive fixture.
        let state = unsafe { &mut *host.cast::<Fixture>() };
        state.calls.push(slot);
        if !url.is_null() {
            // SAFETY: these calls pass NUL-terminated synthetic URLs valid for the duration of the call.
            let len = (0..).take_while(|&i| unsafe { *url.add(i) } != 0).count();
            state.urls.push(String::from_utf16_lossy(unsafe {
                std::slice::from_raw_parts(url, len)
            }));
        }
        slot as HRESULT
    }

    extern "system" fn drop_host(h: *mut Host) -> u32 {
        record(h, 2, null());
        0
    }

    extern "system" fn open(
        h: *mut Host,
        url: *const u16,
        _: u32,
        _: Unknown,
        _: *mut u32,
        _: *mut Unknown,
    ) -> HRESULT {
        record(h, 3, url)
    }

    extern "system" fn stream(
        h: *mut Host,
        _: Unknown,
        url: *const u16,
        _: u32,
        _: Unknown,
        _: *mut u32,
        _: *mut Unknown,
    ) -> HRESULT {
        record(h, 4, url)
    }

    extern "system" fn begin(
        h: *mut Host,
        url: *const u16,
        _: u32,
        _: Unknown,
        _: *mut Unknown,
        _: Unknown,
        _: Unknown,
    ) -> HRESULT {
        record(h, 5, url)
    }

    extern "system" fn finish(h: *mut Host, _: Unknown, _: *mut u32, _: *mut Unknown) -> HRESULT {
        record(h, 6, null())
    }

    extern "system" fn begin_stream(
        h: *mut Host,
        _: Unknown,
        url: *const u16,
        _: u32,
        _: Unknown,
        _: *mut Unknown,
        _: Unknown,
        _: Unknown,
    ) -> HRESULT {
        record(h, 7, url)
    }

    extern "system" fn finish_stream(
        h: *mut Host,
        _: Unknown,
        _: *mut u32,
        _: *mut Unknown,
    ) -> HRESULT {
        record(h, 8, null())
    }

    extern "system" fn cancel_host(h: *mut Host, _: Unknown) -> HRESULT {
        record(h, 9, null())
    }

    #[test]
    fn source_urls_are_checked_before_dispatch_and_the_last_release_owns_the_host() {
        let table = [
            0,
            0,
            drop_host as *const () as usize,
            open as *const () as usize,
            stream as *const () as usize,
            begin as *const () as usize,
            finish as *const () as usize,
            begin_stream as *const () as usize,
            finish_stream as *const () as usize,
            cancel_host as *const () as usize,
        ];
        let mut fixture = Fixture {
            host: Host {
                vtable: table.as_ptr(),
            },
            calls: Vec::new(),
            urls: Vec::new(),
        };
        let proxy = Box::into_raw(Box::new(Resolver {
            vtable: &METHODS,
            host: (&raw mut fixture).cast(),
            refs: AtomicU32::new(1),
        }));
        let mut object = null_mut();
        for iid in [IID_IUNKNOWN, IID_RESOLVER] {
            assert_eq!((METHODS.query_interface)(proxy, &iid, &mut object), S_OK);
            assert_eq!(object, proxy.cast());
            assert_eq!((METHODS.release)(proxy), 1);
        }
        assert_eq!(
            (METHODS.query_interface)(proxy, &[0; 16], &mut object),
            E_NOINTERFACE
        );
        assert!(object.is_null());
        let remote: Vec<_> = "https://test.invalid/clip\0".encode_utf16().collect();
        let create =
            |url, out| (METHODS.create_from_url)(proxy, url, 0, null_mut(), null_mut(), out);
        let start = |url| {
            (METHODS.begin_from_url)(
                proxy,
                url,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        object = proxy.cast();
        assert_eq!(create(remote.as_ptr(), &mut object), UNSUPPORTED_SCHEME);
        assert!(object.is_null());
        assert_eq!(start(remote.as_ptr()), UNSUPPORTED_SCHEME);
        assert_eq!(create(null(), &mut object), E_POINTER);
        assert_eq!(start(null()), E_POINTER);
        assert!(fixture.calls.is_empty());

        let local: Vec<_> = "file:///G:/video/clip%20a.mp4\0".encode_utf16().collect();
        assert_eq!(create(local.as_ptr(), &mut object), 3);
        assert_eq!(start(local.as_ptr()), 5);
        assert_eq!(fixture.urls.len(), 2);
        assert_eq!(fixture.urls[0], fixture.urls[1]);
        assert!(fixture.urls[0].ends_with(r"video\clip a.mp4"));
        assert_eq!(
            (METHODS.end_from_url)(proxy, null_mut(), null_mut(), &mut object),
            6
        );
        assert_eq!(
            (METHODS.create_from_stream)(
                proxy,
                null_mut(),
                null(),
                0,
                null_mut(),
                null_mut(),
                &mut object
            ),
            4
        );
        assert_eq!(
            (METHODS.begin_from_stream)(
                proxy,
                null_mut(),
                null(),
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut()
            ),
            7
        );
        assert_eq!(
            (METHODS.end_from_stream)(proxy, null_mut(), null_mut(), &mut object),
            8
        );
        assert_eq!((METHODS.cancel)(proxy, null_mut()), 9);
        assert_eq!((METHODS.release)(proxy), 0);
        assert_eq!(fixture.calls, [3, 5, 6, 4, 7, 8, 9, 2]);
    }
}
