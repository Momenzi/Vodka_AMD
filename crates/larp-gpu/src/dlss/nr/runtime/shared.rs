// Shared with the native renderer. Each host selects its own backend.
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;
use windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList;
use windows::core::Interface;

const RUNTIME: &str = "nvngx_dlssnr.dll";
const SIGNER: &str = "NVIDIA Corporation";
const INVALID: &str = "Invalid NVIDIA signature on nvngx_dlssnr.dll";
const MISSING: &str = "Install DLSS 5 NR via Get Runtimes";
const NO_NGX: &str = "The NVIDIA NGX core is unavailable";
const NOT_LOCAL: &str = "Use absolute local NGX model folders without redirects";
const UNVERIFIED: &str = "Cannot verify all local copies of nvngx_dlssnr.dll";

const BAD_HASH: &str = "Invalid openNR DLL. Reinstall via Get Runtimes";
pub(super) const UPDATE: &str = "Update the NVIDIA driver to 610.88 or newer";
pub(super) const OUT_OF_DATE: u32 = 0xBAD0_000C;
// The Windows driver gate in OptiScaler-NR-PreSR-MFG #60. Forcing
// direct mode on drivers without Feature 18 support can hang the GPU.
const MIN_DRIVER: u32 = 61088;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Card {
    Legacy,
    Ada,
    Blackwell,
}

fn without_mobile_suffix<'a>(model: &'a [&'a str]) -> &'a [&'a str] {
    match model {
        [base @ .., "LAPTOP" | "MOBILE", "GPU"] | [base @ .., "LAPTOP" | "MOBILE"] => base,
        _ => model,
    }
}

// Keep in sync with neuralRenderingGpu in launcher/src/render.ts. Workstation
// numbers overlap across architectures, so require the full family branding.
fn workstation_card(model: &[&str]) -> Option<Card> {
    match model {
        ["PRO", "6000", "BLACKWELL", "WORKSTATION", "EDITION"]
        | [
            "PRO",
            "6000",
            "BLACKWELL",
            "MAX-Q",
            "WORKSTATION",
            "EDITION",
        ]
        | ["PRO", "4000", "BLACKWELL", "SFF", "EDITION"] => return Some(Card::Blackwell),
        _ => {}
    }
    match without_mobile_suffix(model) {
        [
            "A400" | "A500" | "A1000" | "A2000" | "A3000" | "A4000" | "A4500" | "A5000" | "A5500"
            | "A6000",
        ]
        | ["A1000", "6GB"]
        | ["A2000", "8GB" | "12GB"]
        | ["A3000", "12GB"] => Some(Card::Legacy),
        [
            "2000" | "3000" | "3500" | "4000" | "5000" | "6000",
            "ADA",
            tail @ ..,
        ]
        | ["4000", "SFF", "ADA", tail @ ..]
            if matches!(tail, [] | ["GENERATION"]) =>
        {
            Some(Card::Ada)
        }
        [
            "PRO",
            "500" | "1000" | "2000" | "3000" | "4000" | "4500" | "5000" | "6000",
            "BLACKWELL",
            tail @ ..,
        ]
        | ["PRO", "5000", "48GB" | "72GB", "BLACKWELL", tail @ ..]
            if matches!(tail, [] | ["GENERATION"]) =>
        {
            Some(Card::Blackwell)
        }
        _ => None,
    }
}

fn architecture(name: &str) -> Option<Card> {
    let name = name.to_ascii_uppercase();
    let parts: Vec<_> = name
        .trim_end_matches('\0')
        .split_ascii_whitespace()
        .collect();
    let parts = parts.strip_prefix(&["NVIDIA"]).unwrap_or(&parts);
    if let ["RTX", workstation @ ..] = parts {
        return workstation_card(workstation);
    }
    let geforce = parts.iter().position(|word| *word == "GEFORCE")?;
    let ["RTX", model, tail @ ..] = &parts[geforce + 1..] else {
        return None;
    };
    let digits = model
        .strip_suffix("TI")
        .or_else(|| model.strip_suffix('D'))
        .unwrap_or(model);
    match digits.as_bytes() {
        // Preserve eligibility for unusual names, but grant the native 2x
        // exception only to recognizable GeForce models (#3824).
        [b'4', b'0', b'5'..=b'9', b'0']
            if geforce == 0
                && matches!(
                    without_mobile_suffix(tail),
                    [] | ["TI" | "D" | "SUPER"] | ["TI", "SUPER"]
                ) =>
        {
            Some(Card::Ada)
        }
        [b'2'..=b'4', b'0', b'1'..=b'9', b'0'..=b'9'] => Some(Card::Legacy),
        [b'5', b'0', b'1'..=b'9', b'0'..=b'9'] => Some(Card::Blackwell),
        _ => None,
    }
}

fn drive_letter(path: &Path) -> Option<u8> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return None;
    };
    match prefix.kind() {
        Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => Some(drive),
        _ => None,
    }
}

// Reject UNC, network drives, SUBST aliases and ambiguous relative locations
// before walking any directories. NGX's global search policy is unchanged.
fn local(path: &Path) -> bool {
    let Some(drive) = drive_letter(path) else {
        return false;
    };
    if !path.has_root()
        || !path.components().skip(2).all(
            |c| matches!(c, Component::Normal(name) if !name.as_encoded_bytes().contains(&b':')),
        )
    {
        return false;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryDosDeviceW(name: *const u16, target: *mut u16, len: u32) -> u32;
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    let name = [u16::from(drive), b':' as u16, 0];
    let mut target = [0u16; 1024];
    // SAFETY: terminated drive name and writable buffer. The first string
    // is the current mapping. Require a direct device, never a path alias.
    let n = unsafe { QueryDosDeviceW(name.as_ptr(), target.as_mut_ptr(), target.len() as u32) };
    let first = target[..n as usize]
        .split(|&c| c == 0)
        .next()
        .unwrap_or_default();
    let device = String::from_utf16_lossy(first);
    if !device
        .strip_prefix(r"\Device\")
        .is_some_and(|s| !s.is_empty() && !s.contains('\\'))
    {
        return false;
    }
    let root = [u16::from(drive), b':' as u16, b'\\' as u16, 0];
    // SAFETY: a terminated drive root. Only removable, fixed or RAM disks.
    matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 6)
}

// Keep the checked path pinned against rename for delayed NGX loads.
// Only directory handles share writes. The model stays read-only.
struct LocalCopy {
    _parents: Vec<File>,
    model: File,
}

fn check_component(
    attributes: u32,
    is_directory: bool,
    directory: bool,
) -> Result<(), &'static str> {
    const REPARSE_POINT: u32 = 0x400;
    if attributes & REPARSE_POINT != 0 || is_directory != directory {
        return Err(NOT_LOCAL);
    }
    Ok(())
}

fn check_handle(file: &File, directory: bool) -> Result<(), &'static str> {
    let metadata = file.metadata().map_err(|e| {
        tracing::warn!(
            code = e.raw_os_error(),
            "DLSS neural rendering: cannot read checked attributes"
        );
        UNVERIFIED
    })?;
    check_component(metadata.file_attributes(), metadata.is_dir(), directory)
}

fn open_component(path: &Path, directory: bool) -> Result<Option<File>, &'static str> {
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let mut options = OpenOptions::new();
    options
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS);
    if directory {
        // Replacing a sibling such as bindings.ini needs FILE_ADD_FILE on its
        // parent. Keep FILE_LIST_DIRECTORY and deny delete sharing on the path.
        options
            .access_mode(0x81) // FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            // The OS error code alone (for example a sharing violation from
            // another process) makes this report actionable without a path.
            tracing::warn!(
                code = e.raw_os_error(),
                directory,
                "DLSS neural rendering: cannot open a checked location"
            );
            return Err(UNVERIFIED);
        }
    };
    check_handle(&file, directory)?;
    Ok(Some(file))
}

fn resolved_path(file: &File) -> Result<PathBuf, &'static str> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFinalPathNameByHandleW(file: RawHandle, path: *mut u16, len: u32, flags: u32) -> u32;
    }
    let mut path = vec![0u16; 32768];
    // SAFETY: live handle and writable UTF-16 buffer. Zero flags request
    // the normalized DOS path of the open file.
    let n = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            path.as_mut_ptr(),
            path.len() as u32,
            0,
        )
    } as usize;
    if n == 0 || n >= path.len() {
        tracing::warn!(
            code = std::io::Error::last_os_error().raw_os_error(),
            "DLSS neural rendering: cannot resolve a checked file"
        );
        return Err(UNVERIFIED);
    }
    Ok(std::ffi::OsString::from_wide(&path[..n]).into())
}

fn file_id(file: &File) -> Result<[u64; 3], &'static str> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: RawHandle,
            class: i32,
            data: *mut u8,
            size: u32,
        ) -> i32;
    }
    // FILE_ID_INFO contains a volume serial and a 128-bit file ID.
    let mut id = [0u64; 3];
    // SAFETY: FileIdInfo (18), live handle, aligned output of the exact size.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            18,
            id.as_mut_ptr().cast(),
            size_of_val(&id) as u32,
        )
    };
    if ok != 0 {
        return Ok(id);
    }
    let id_info = std::io::Error::last_os_error().raw_os_error();
    // FAT32 and exFAT volumes, common on external game drives, do not
    // implement FileIdInfo. Fall back to the volume serial and the 64-bit
    // file index, which identify a file there for as long as it is open,
    // but only when the volume reports the class as unsupported: any other
    // failure keeps refusing, as before.
    if !file_id_unsupported(id_info) {
        tracing::warn!(id_info, "DLSS neural rendering: cannot identify a checked file");
        return Err(UNVERIFIED);
    }
    #[repr(C)]
    struct ByHandle {
        attributes: u32,
        created: [u32; 2],
        accessed: [u32; 2],
        written: [u32; 2],
        volume: u32,
        size_high: u32,
        size_low: u32,
        links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(file: RawHandle, info: *mut ByHandle) -> i32;
    }
    // SAFETY: plain-data BY_HANDLE_FILE_INFORMATION; zero is a valid value.
    let mut info: ByHandle = unsafe { std::mem::zeroed() };
    // SAFETY: live handle and a writable structure of the documented layout.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } != 0 {
        let index = (u64::from(info.index_high) << 32) | u64::from(info.index_low);
        // Every copy compared here lives on the same volume as its recheck,
        // so both sides always take the same branch.
        return Ok([u64::from(info.volume), index, u64::MAX]);
    }
    tracing::warn!(
        id_info,
        code = std::io::Error::last_os_error().raw_os_error(),
        "DLSS neural rendering: cannot identify a checked file"
    );
    Err(UNVERIFIED)
}

/// Whether `GetFileInformationByHandleEx(FileIdInfo)` failed because the
/// file system does not implement that class (FAT32 and exFAT report
/// `ERROR_INVALID_PARAMETER`; some filter drivers `ERROR_INVALID_FUNCTION`
/// or `ERROR_NOT_SUPPORTED`), rather than for an access or handle problem.
fn file_id_unsupported(code: Option<i32>) -> bool {
    const ERROR_INVALID_FUNCTION: i32 = 1;
    const ERROR_NOT_SUPPORTED: i32 = 50;
    const ERROR_INVALID_PARAMETER: i32 = 87;
    matches!(code, Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED | ERROR_INVALID_PARAMETER))
}

/// The long form of an existing path. An 8.3 alias in a temporary directory
/// (the default `TEMP` of some accounts) names the same local folder, but the
/// final path of an open handle always uses the long names. Unchanged when
/// Windows cannot expand it.
fn long_path(path: &Path) -> PathBuf {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLongPathNameW(short: *const u16, long: *mut u16, len: u32) -> u32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut long = vec![0u16; 32768];
    // SAFETY: a terminated input and a writable buffer of the given length.
    let n =
        unsafe { GetLongPathNameW(wide.as_ptr(), long.as_mut_ptr(), long.len() as u32) } as usize;
    if n == 0 || n >= long.len() {
        return path.to_owned();
    }
    std::ffi::OsString::from_wide(&long[..n]).into()
}

fn same_location(path: &Path, resolved: &Path) -> bool {
    // The handle uses a verbatim drive prefix even for an ordinary DOS
    // path. Compare the drive and each component, preserving non-UTF8 names.
    // Short 8.3 components are expanded first; links still differ.
    let path = &long_path(path);
    let name = |c: Component<'_>| c.as_os_str().to_ascii_lowercase();
    local(resolved)
        && drive_letter(resolved) == drive_letter(path)
        && resolved
            .components()
            .skip(2)
            .map(name)
            .eq(path.components().skip(2).map(name))
}

fn local_copy(dir: &Path) -> Result<Option<LocalCopy>, &'static str> {
    if !local(dir) {
        return Err(NOT_LOCAL);
    }
    // OPEN_REPARSE_POINT protects only the last component of an open.
    // Walk outwards from the drive root, never opening a child of a link.
    let mut parents = Vec::new();
    for parent in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let Some(handle) = open_component(parent, true)? else {
            return Ok(None);
        };
        parents.push(handle);
    }
    let path = dir.join(RUNTIME);
    let Some(model) = open_pinned_model(&path, &parents)? else {
        return Ok(None);
    };
    if !same_location(&path, &resolved_path(&model)?) {
        return Err(NOT_LOCAL);
    }
    Ok(Some(LocalCopy {
        _parents: parents,
        model,
    }))
}

fn open_pinned_model(path: &Path, parents: &[File]) -> Result<Option<File>, &'static str> {
    let Some(model) = open_component(path, false)? else {
        return Ok(None);
    };
    // Recheck the held directories for reparse points now that the open
    // model keeps the path nonempty.
    for parent in parents {
        check_handle(parent, true)?;
    }
    Ok(Some(model))
}

impl LocalCopy {
    fn recheck(&self, path: &Path) -> Result<(), &'static str> {
        let verified = open_component(path, false)?.ok_or(UNVERIFIED)?;
        if file_id(&verified)? != file_id(&self.model)? {
            return Err(UNVERIFIED);
        }
        Ok(())
    }
}

struct Compatibility {
    copy: LocalCopy,
    path: PathBuf,
}

fn compatibility(program: &Path) -> Result<Compatibility, &'static str> {
    // Only a separate compatibility directory may supply the direct model.
    let dir = program.join("dlss-nr-compat");
    let copy = local_copy(&dir)?.ok_or(MISSING)?;
    // Hash the pinned file itself. Never reopen by name to read the bytes.
    let hash = digest::sha256(&copy.model).ok_or_else(|| {
        tracing::warn!("DLSS neural rendering: cannot hash the openNR runtime");
        UNVERIFIED
    })?;
    if !digest::allowed(&hash) {
        return Err(BAD_HASH);
    }
    let path = dir.join(RUNTIME);
    copy.recheck(&path)?;
    Ok(Compatibility { copy, path })
}

#[derive(Debug, Default, Clone, Copy)]
struct Capabilities {
    available: Option<i32>,
    needs_driver: Option<i32>,
    init_result: Option<u32>,
}

impl Capabilities {
    fn needs_update(self) -> bool {
        self.needs_driver.is_some_and(|v| v != 0) || self.init_result == Some(OUT_OF_DATE)
    }

    /// NGX reported nothing about feature 18: no availability, no driver
    /// requirement and no init result.
    fn silent(self) -> bool {
        self.available.is_none() && self.needs_driver.is_none() && self.init_result.is_none()
    }
}

// NGX owns all parameter maps, including those passed to openNR. Never
// destroy one through a feature DLL. Each map has a single owner.
struct Parameters {
    map: Map,
    destroy: DestroyParams,
}

// SAFETY: private maps accessed only under the NGX lock.
unsafe impl Send for Parameters {}
// SAFETY: all map reads, writes and destruction are serialized by that lock.
unsafe impl Sync for Parameters {}

impl Capabilities {
    fn read(map: &Map) -> Self {
        Self {
            available: map.get_i32(c"DLSSNR.Available"),
            needs_driver: map.get_i32(c"DLSSNR.NeedsUpdatedDriver"),
            init_result: map.get_i32(c"DLSSNR.FeatureInitResult").map(|v| v as u32),
        }
    }
}

impl Parameters {
    fn new(ngx: &Ngx) -> Result<Self, &'static str> {
        let _held = dlss::lock();
        let mut params = std::ptr::null_mut();
        // SAFETY: the core writes a private capability map.
        let result = unsafe { (ngx.capability)(&mut params) };
        if result == OUT_OF_DATE {
            return Err(UPDATE);
        }
        if !succeeded(result) || params.is_null() {
            return Err("NGX capability query failed");
        }
        Ok(Self {
            map: Map {
                params,
                layout: ngx.layout,
            },
            destroy: ngx.destroy,
        })
    }

    fn probe(&self) -> Capabilities {
        let _held = dlss::lock();
        Capabilities::read(&self.map)
    }
}

impl Drop for Parameters {
    fn drop(&mut self) {
        let _held = dlss::lock();
        // SAFETY: unique map, destroyed by its allocating core.
        unsafe { (self.destroy)(self.map.params) };
    }
}

pub(super) struct Calls {
    create: CreateFeature,
    evaluate: EvaluateFeature,
    release: ReleaseFeature,
}

// Keep the owner inside the direct variant. A test can exercise the same
// retirement path with a drop recorder in place of the loaded module.
pub(super) enum Backend<Owner = direct::Session> {
    SignedNgx(Calls),
    Direct(Calls, Owner),
}

impl<Owner> Backend<Owner> {
    fn call<T>(&self, call: impl FnOnce(&Calls) -> T) -> T {
        match self {
            Self::SignedNgx(calls) => call(calls),
            Self::Direct(calls, _) => caller::scoped(|| call(calls)),
        }
    }
}

/// A private map and handle always travel with their creator, including
/// creation failures and resizes when old and new lists overlap.
pub(super) struct Feature<Owner = direct::Session> {
    params: Parameters,
    session: Arc<Backend<Owner>>,
    handle: usize,
}

impl Feature {
    pub(super) fn prepare(
        session: &Arc<Backend>,
        configure: impl FnOnce(&Map),
    ) -> Result<Self, &'static str> {
        let params = Parameters::new(dlss::ngx().ok_or(NO_NGX)?)?;
        if params.probe().needs_update() {
            return Err(UPDATE);
        }
        let _held = dlss::lock();
        configure(&params.map);
        Ok(Self {
            params,
            session: session.clone(),
            handle: 0,
        })
    }

    pub(super) fn create(&mut self, list: &ID3D12GraphicsCommandList) -> u32 {
        let _held = dlss::lock();
        let mut handle = std::ptr::null_mut();
        // SAFETY: open list, live map, feature 18 and writable out pointer.
        let result = self.session.call(|calls| unsafe {
            (calls.create)(
                list.as_raw(),
                super::NGX_FEATURE_NEURAL_RENDERING,
                self.params.map.params,
                &mut handle,
            )
        });
        self.handle = handle as usize;
        result
    }

    pub(super) fn created(&self) -> bool {
        self.handle != 0
    }

    pub(super) fn evaluate(
        &self,
        list: &ID3D12GraphicsCommandList,
        configure: impl FnOnce(&Map),
    ) -> u32 {
        let _held = dlss::lock();
        configure(&self.params.map);
        // SAFETY: feature and map from this session, open list, inputs held
        // through submission and fence retirement by the presenter.
        self.session.call(|calls| unsafe {
            (calls.evaluate)(
                list.as_raw(),
                self.handle as *const c_void,
                self.params.map.params,
                std::ptr::null(),
            )
        })
    }
}

#[cfg(test)]
pub(super) static RELEASED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl<Owner> Drop for Feature<Owner> {
    fn drop(&mut self) {
        if self.handle == 0 {
            return;
        }
        let _held = dlss::lock();
        // SAFETY: our fence has passed the last list naming this feature.
        let result = self
            .session
            .call(|calls| unsafe { (calls.release)(self.handle as _) });
        if !succeeded(result) {
            tracing::warn!(result, "DLSS neural rendering: feature release failed");
        }
        #[cfg(test)]
        if succeeded(result) {
            RELEASED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        // Lock drops before the map and finally the session reference.
    }
}
