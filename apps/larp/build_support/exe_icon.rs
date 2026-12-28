//! The runner's icon as a compiled resource file, written here byte for byte
//! so that neither the Windows SDK's `rc.exe` nor `llvm-rc` is needed: the
//! Linux cross-build has no resource compiler (`linux/build.sh`).

/// The icon group's number, which `host.rs` loads the window's icon by.
/// Explorer shows the lowest one.
pub const GROUP: u16 = 1;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// One RESOURCEHEADER with its data, padded to four bytes.
fn entry(out: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    out.extend(u32::try_from(data.len()).expect("resource size").to_le_bytes());
    out.extend(32u32.to_le_bytes()); // The header's size.
    for id in [0xFFFF, kind, 0xFFFF, name] {
        out.extend(id.to_le_bytes());
    }
    out.extend([0; 4]); // The data's version.
    // Movable, pure and discardable, as rc.exe marks icons; ignored since Win32.
    out.extend(if kind == 0 { 0u16 } else { 0x1030 }.to_le_bytes());
    out.extend(if kind == 0 { 0u16 } else { 0x0409 }.to_le_bytes());
    out.extend([0; 8]); // The entry's version and characteristics.
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
}

/// The `.res` file with the pictures of the `.ico` file `ico` and their
/// group; `None` if it is not a whole icon file.
pub fn resource(ico: &[u8]) -> Option<Vec<u8>> {
    let count = u16_at(ico, 4)?;
    if u16_at(ico, 0)? != 0 || u16_at(ico, 2)? != 1 || count == 0 {
        return None;
    }
    let mut out = Vec::new();
    entry(&mut out, 0, 0, &[]); // Every 32-bit .res begins with an empty entry.
    let mut group = ico[..6].to_vec();
    for i in 0..count {
        // ICONDIRENTRY: twelve bytes shared with the group's entry, then the
        // picture's place in the file, where the group has its number.
        let at = 6 + 16 * usize::from(i);
        let size = usize::try_from(u32_at(ico, at + 8)?).ok()?;
        let from = usize::try_from(u32_at(ico, at + 12)?).ok()?;
        entry(&mut out, RT_ICON, i + 1, ico.get(from..from.checked_add(size)?)?);
        group.extend(&ico[at..at + 12]);
        group.extend((i + 1).to_le_bytes());
    }
    entry(&mut out, RT_GROUP_ICON, GROUP, &group);
    Some(out)
}

/// One block of a version resource: its length, its value's length (in words for
/// text), whether it is text, its key, its value and the blocks in it.
fn block(key: &str, value: &[u8], text: bool, inner: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0; 2];
    let length = if text { value.len() / 2 } else { value.len() };
    out.extend(u16::try_from(length).expect("version value").to_le_bytes());
    out.extend(u16::from(text).to_le_bytes());
    out.extend(key.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    out.resize(out.len().next_multiple_of(4), 0);
    out.extend(value);
    for block in inner {
        out.resize(out.len().next_multiple_of(4), 0);
        out.extend(block);
    }
    let length = u16::try_from(out.len()).expect("version block");
    out[..2].copy_from_slice(&length.to_le_bytes());
    out
}

/// Adds the version Explorer shows under Details to a `.res` file: a program
/// that does not say what it is looks suspicious to virus scanners. `version` is
/// the package's, `1.2.3` or `1.2.3-beta.4`; `None` for any other.
pub fn with_version(mut res: Vec<u8>, version: &str, strings: &[(&str, &str)]) -> Option<Vec<u8>> {
    let parts: Vec<u16> = version.split('-').next()?.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let [major, minor, patch] = parts[..] else {
        return None;
    };
    let ms = u32::from(major) << 16 | u32::from(minor);
    let ls = u32::from(patch) << 16;
    // VS_FIXEDFILEINFO: signature, structure version, file and product version,
    // flags' mask, flags (a test version), Windows, a program, no kind, no date.
    let test = if version.contains('-') { 2 } else { 0 };
    let fixed: Vec<u8> = [0xFEEF_04BD, 0x1_0000, ms, ls, ms, ls, 0x3F, test, 0x4_0004, 1, 0, 0, 0]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let texts: Vec<Vec<u8>> = strings
        .iter()
        .map(|(key, value)| {
            let value: Vec<u8> = value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
            block(key, &value, true, &[])
        })
        .collect();
    // US English, Unicode.
    let table = block("StringFileInfo", &[], true, &[block("040904b0", &[], true, &texts)]);
    let language: Vec<u8> = [0x0409u16, 0x04B0].into_iter().flat_map(u16::to_le_bytes).collect();
    let languages = block("VarFileInfo", &[], true, &[block("Translation", &language, false, &[])]);
    entry(&mut res, RT_VERSION, 1, &block("VS_VERSION_INFO", &fixed, false, &[table, languages]));
    Some(res)
}
