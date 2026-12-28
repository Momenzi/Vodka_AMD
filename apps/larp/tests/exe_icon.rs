//! `vodka-continued.exe` carries the VODKA icon and says what it is.

#[path = "../build_support/exe_icon.rs"]
mod exe_icon;

const ICO: &[u8] = include_bytes!("../../../launcher/src-tauri/icons/icon.ico");

#[test]
fn only_whole_icon_files_become_resources() {
    let res = exe_icon::resource(ICO).unwrap();
    assert_eq!(res.len() % 4, 0);
    // The empty first entry marks a 32-bit resource file.
    assert_eq!(res[..16], [0, 0, 0, 0, 32, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0]);
    assert!(exe_icon::resource(&ICO[..ICO.len() - 1]).is_none());
    assert!(exe_icon::resource(&ICO[..20]).is_none());
    assert!(exe_icon::resource(b"\x89PNG\r\n\x1a\n").is_none());
    assert!(exe_icon::resource(&[]).is_none());
}

#[cfg(all(windows, target_env = "msvc"))]
#[test]
fn the_runner_has_every_picture_of_the_icon() {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn FindResourceW(module: *mut c_void, name: usize, kind: usize) -> *mut c_void;
        fn SizeofResource(module: *mut c_void, found: *mut c_void) -> u32;
        fn LoadResource(module: *mut c_void, found: *mut c_void) -> *mut c_void;
        fn LockResource(loaded: *mut c_void) -> *const u8;
    }
    const AS_DATA_AND_IMAGE: u32 = 0x2 | 0x20;

    let path: Vec<u16> = std::path::Path::new(env!("CARGO_BIN_EXE_vodka")).as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: maps the file without running it; the module stays loaded, so
    // the resources read below stay mapped.
    let module = unsafe { LoadLibraryExW(path.as_ptr(), std::ptr::null_mut(), AS_DATA_AND_IMAGE) };
    assert!(!module.is_null());
    let read = |kind: usize, name: usize| {
        // SAFETY: as above; a found resource has the size the system gives.
        unsafe {
            let found = FindResourceW(module, name, kind);
            assert!(!found.is_null(), "no resource {name} of type {kind}");
            let size = SizeofResource(module, found) as usize;
            std::slice::from_raw_parts(LockResource(LoadResource(module, found)), size)
        }
    };
    let group = read(14, usize::from(exe_icon::GROUP));
    assert_eq!(group[..6], ICO[..6]);
    let count = usize::from(ICO[4]);
    assert_eq!(group.len(), 6 + 14 * count);
    for i in 0..count {
        let (from, to) = (&ICO[6 + 16 * i..][..16], &group[6 + 14 * i..][..14]);
        assert_eq!(from[..12], to[..12]);
        let at = u32::from_le_bytes(from[12..].try_into().unwrap()) as usize;
        let size = u32::from_le_bytes(from[8..12].try_into().unwrap()) as usize;
        assert_eq!(read(3, usize::from(to[12])), &ICO[at..at + size]);
    }
}

#[test]
fn only_a_whole_version_is_written() {
    for bad in ["", "1", "1.2", "1.2.3.4", "1.2.x", "70000.0.0"] {
        assert!(exe_icon::with_version(Vec::new(), bad, &[]).is_none(), "{bad}");
    }
    assert_eq!(exe_icon::with_version(Vec::new(), "1.2.3-beta.4", &[("ProductName", "odd")]).unwrap().len() % 4, 0);
}

/// Windows itself reads the version back.
#[cfg(all(windows, target_env = "msvc"))]
#[test]
fn the_runner_says_what_it_is() {
    let script = format!(
        "$v=(Get-Item -LiteralPath '{}').VersionInfo; $v.ProductName, $v.CompanyName, $v.FileVersion, $v.FileMajorPart, $v.FileMinorPart -join '|'",
        env!("CARGO_BIN_EXE_vodka")
    );
    let out = std::process::Command::new("powershell.exe").args(["-NoProfile", "-Command", &script]).output().unwrap();
    let version = env!("CARGO_PKG_VERSION");
    let mut parts = version.split('.');
    let (major, minor) = (parts.next().unwrap(), parts.next().unwrap());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("Vodka Continued|Vodka Continued|{version}|{major}|{minor}")
    );
}
