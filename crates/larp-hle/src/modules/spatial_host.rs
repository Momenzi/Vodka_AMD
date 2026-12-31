// VODKA Continued, 2026-12-28. Share S3RAPH-1M's stereo bridge with Native (086ac7e1).
//! Normal obtains its output through the device enumerator. Native already has the device.
#![allow(non_snake_case)]

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Media::Audio::{
    DEVICE_STATE, EDataFlow, ERole, IMMDevice, IMMDeviceEnumerator, IMMNotificationClient, MMDeviceEnumerator,
};
use windows::core::{GUID, HRESULT, Interface};

use super::spatial::{E_FAIL, E_POINTER, Object, Unknown, create, data, enabled, stereo_device, unknown};
use crate::{HleModule, hle_export};

#[repr(C)]
struct EnumeratorVtbl {
    base: Unknown,
    EnumAudioEndpoints: unsafe extern "system" fn(*mut c_void, i32, u32, *mut *mut c_void) -> HRESULT,
    GetDefaultAudioEndpoint: unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> HRESULT,
    GetDevice: unsafe extern "system" fn(*mut c_void, *const u16, *mut *mut c_void) -> HRESULT,
    RegisterEndpointNotificationCallback: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
    UnregisterEndpointNotificationCallback: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
}

struct Enumerator {
    inner: IMMDeviceEnumerator,
}

impl Object for Enumerator {
    fn answers(iid: &GUID) -> bool {
        *iid == IMMDeviceEnumerator::IID
    }
    fn forward(&self, iid: &GUID, out: *mut *mut c_void) -> Option<HRESULT> {
        // SAFETY: `out` was checked by the caller.
        Some(unsafe { (Interface::vtable(&self.inner).base__.QueryInterface)(self.inner.as_raw(), iid, out) })
    }
}

static ENUMERATOR_VTBL: EnumeratorVtbl = EnumeratorVtbl {
    base: unknown::<EnumeratorVtbl, Enumerator>(),
    EnumAudioEndpoints: enumerator_enum,
    GetDefaultAudioEndpoint: enumerator_default,
    GetDevice: enumerator_device,
    RegisterEndpointNotificationCallback: enumerator_register,
    UnregisterEndpointNotificationCallback: enumerator_unregister,
};

unsafe extern "system" fn enumerator_enum(this: *mut c_void, flow: i32, state: u32, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: our object; the host's method gets the title's own arguments.
    unsafe {
        let e = data::<EnumeratorVtbl, Enumerator>(this);
        (Interface::vtable(&e.inner).EnumAudioEndpoints)(e.inner.as_raw(), EDataFlow(flow), DEVICE_STATE(state), out)
    }
}

unsafe extern "system" fn enumerator_default(this: *mut c_void, flow: i32, role: i32, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: our object; `out` checked above.
    unsafe {
        let e = data::<EnumeratorVtbl, Enumerator>(this);
        let hr = (Interface::vtable(&e.inner).GetDefaultAudioEndpoint)(e.inner.as_raw(), EDataFlow(flow), ERole(role), out);
        wrap_device(hr, out)
    }
}

unsafe extern "system" fn enumerator_device(this: *mut c_void, id: *const u16, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: our object; `out` checked above.
    unsafe {
        let e = data::<EnumeratorVtbl, Enumerator>(this);
        let hr = (Interface::vtable(&e.inner).GetDevice)(e.inner.as_raw(), windows::core::PCWSTR(id), out);
        wrap_device(hr, out)
    }
}

unsafe extern "system" fn enumerator_register(this: *mut c_void, client: *mut c_void) -> HRESULT {
    // SAFETY: our object; the title's callback object goes to the host unchanged.
    unsafe {
        let e = data::<EnumeratorVtbl, Enumerator>(this);
        match IMMNotificationClient::from_raw_borrowed(&client) {
            Some(c) => e.inner.RegisterEndpointNotificationCallback(c).into(),
            None => E_POINTER,
        }
    }
}

unsafe extern "system" fn enumerator_unregister(this: *mut c_void, client: *mut c_void) -> HRESULT {
    // SAFETY: as above.
    unsafe {
        let e = data::<EnumeratorVtbl, Enumerator>(this);
        match IMMNotificationClient::from_raw_borrowed(&client) {
            Some(c) => e.inner.UnregisterEndpointNotificationCallback(c).into(),
            None => E_POINTER,
        }
    }
}

unsafe fn wrap_device(hr: HRESULT, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: on success `*out` is the host's new IMMDevice, which we take over.
    unsafe {
        if hr.is_ok() && !(*out).is_null() {
            let inner = IMMDevice::from_raw(*out);
            *out = stereo_device(inner).into_raw();
        }
    }
    hr
}

// The hook.

type CoCreateInstanceFn =
    unsafe extern "system" fn(*const GUID, *mut c_void, u32, *const GUID, *mut *mut c_void) -> HRESULT;

fn host_create_instance() -> Option<CoCreateInstanceFn> {
    static REAL: OnceLock<Option<usize>> = OnceLock::new();
    let found = *REAL.get_or_init(|| crate::host::function("api-ms-win-core-com-l1-1-0.dll", "CoCreateInstance"));
    // SAFETY: the host's `CoCreateInstance` has exactly this signature.
    found.map(|p| unsafe { std::mem::transmute::<usize, CoCreateInstanceFn>(p) })
}

/// The title's `CoCreateInstance`: the host's, with the device enumerator it
/// returns wrapped when the bridge is on.
extern "system" fn CoCreateInstance(
    clsid: *const GUID,
    outer: *mut c_void,
    context: u32,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(real) = host_create_instance() else {
        return E_FAIL;
    };
    // SAFETY: the title's own arguments go to the host unchanged.
    let hr = unsafe { real(clsid, outer, context, iid, out) };
    if !hr.is_ok() || out.is_null() || clsid.is_null() || iid.is_null() || !enabled() {
        return hr;
    }
    // SAFETY: valid pointers on success; the new interface is the host's enumerator, which we take over.
    unsafe {
        if *clsid == MMDeviceEnumerator && *iid == IMMDeviceEnumerator::IID && !(*out).is_null() {
            let inner = IMMDeviceEnumerator::from_raw(*out);
            *out = create(&ENUMERATOR_VTBL, Enumerator { inner });
            tracing::debug!("spatial audio: MMDeviceEnumerator wrapped");
        }
    }
    hr
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "spatial",
        dlls: &["api-ms-win-core-com-*", "ole32.dll"],
        exports: vec![hle_export!(CoCreateInstance)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::Audio::{IAudioClient, ISpatialAudioClient, eConsole, eRender};
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoInitializeEx};

    #[test]
    #[ignore = "uses the machine's audio service (read-only: activates, never plays)"]
    fn the_enumerator_wrapper_swaps_only_the_spatial_client() {
        // SAFETY: COM on the test thread; the host's enumerator is wrapped like the hook does.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let real: IMMDeviceEnumerator =
                windows::Win32::System::Com::CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let wrapped = IMMDeviceEnumerator::from_raw(create(&ENUMERATOR_VTBL, Enumerator { inner: real }));
            let device = wrapped.GetDefaultAudioEndpoint(eRender, eConsole).unwrap();
            let id = device.GetId().unwrap().to_string().unwrap();
            assert!(id.starts_with("{0.0.0.00000000}"), "{id}");
            let audio: IAudioClient = device.Activate(CLSCTX_ALL, None).unwrap();
            let mix = audio.GetMixFormat().unwrap();
            assert!((*mix).nChannels >= 1);
            windows::Win32::System::Com::CoTaskMemFree(Some(mix as *const _));
            let spatial: ISpatialAudioClient = device.Activate(CLSCTX_ALL, None).unwrap();
            assert_eq!(spatial.GetMaxDynamicObjectCount().unwrap(), 0);
            assert!(wrapped.EnumAudioEndpoints(eRender, windows::Win32::Media::Audio::DEVICE_STATE_ACTIVE).unwrap().GetCount().unwrap() >= 1);
        }
    }

    #[test]
    fn only_cocreateinstance_is_taken_from_the_com_api_set() {
        use larp_loader::Provenance;
        use larp_pe::ImportSymbol;
        let resolver = crate::HleResolver::default();
        let name = |n: &str| ImportSymbol::Name { hint: 0, name: n.into() };
        for dll in ["api-ms-win-core-com-l1-1-0.dll", "ole32.dll"] {
            assert_eq!(resolver.classify(dll, &name("CoCreateInstance")), Some(Provenance::Hle), "{dll}");
        }
        for n in ["CoInitializeEx", "CoTaskMemFree", "PropVariantClear", "CoCreateGuid"] {
            assert_eq!(resolver.classify("api-ms-win-core-com-l1-1-0.dll", &name(n)), Some(Provenance::Host), "{n}");
        }
    }
}
