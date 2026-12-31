//! Conversion and recovery of one-file-per-blob saves in both runtimes.
use std::path::{Path, PathBuf};

use super::layout::{self, legacy_name, linked};

type Blob = (String, PathBuf, Vec<u8>);

/// Retire the original files only after the runtime has committed a whole version.
pub(super) fn migrate_files(
    old: &Path,
    store: impl FnOnce(&str, &[Blob]) -> std::io::Result<()>,
) -> std::io::Result<bool> {
    use std::fs;
    use std::io::{Error, ErrorKind};

    let legacy = layout::legacy_contents(old)?;
    if legacy.blobs.is_empty() {
        return Ok(false); // Leftover files like save.bak must not recreate a deleted slot.
    }
    let display = legacy.display;
    let display_path = old.join(".display");
    let mut blobs = Vec::with_capacity(legacy.blobs.len());
    for (blob, path, size) in legacy.blobs {
        let data = fs::read(&path)?;
        if data.len() as u64 != size {
            return Err(Error::new(ErrorKind::InvalidData, "legacy blob changed while reading"));
        }
        blobs.push((blob, path, data));
    }
    store(display.as_deref().unwrap_or(""), &blobs)?;

    // Never recursively remove a legacy folder. Leave unrelated files and any
    // input that changed while writing the new version in the original place.
    for (_, path, data) in blobs {
        if fs::read(&path).is_ok_and(|bytes| bytes == data) {
            let _ = fs::remove_file(path);
        }
    }
    if let Some(display) = display
        && fs::read_to_string(&display_path).is_ok_and(|s| s == display)
    {
        let _ = fs::remove_file(display_path);
    }
    let _ = fs::remove_dir(old);
    Ok(true)
}

/// Do not construct root.join(file_name(name)): a valid new name may exceed
/// the old filesystem component limit, and a case-insensitive lookup could
/// consume a different slot. Only a missing provider or no exact match is absent.
pub(super) fn legacy_dir(root: &Path, name: &str) -> std::io::Result<Option<PathBuf>> {
    use std::io::{Error, ErrorKind};
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut matched = None;
    for entry in entries {
        let entry = entry?;
        if entry.file_name().to_str().and_then(legacy_name).as_deref() != Some(name) {
            continue;
        }
        let meta = entry.metadata()?;
        if linked(&meta) || !meta.is_dir() || matched.is_some() {
            return Err(Error::new(ErrorKind::InvalidData, "invalid or ambiguous legacy save folder"));
        }
        matched = Some(entry.path());
    }
    Ok(matched)
}

/// Ignore folders that contain only unrelated files after cleanup.
pub(super) fn legacy_with_blobs(root: &Path, name: &str) -> std::io::Result<Option<PathBuf>> {
    if let Some(old) = legacy_dir(root, name)? {
        for child in std::fs::read_dir(&old)? {
            if child?.file_name().to_str().and_then(legacy_name).is_some() {
                return Ok(Some(old));
            }
        }
    }
    Ok(None)
}

/// A conflicting old slot or a blob left after incomplete cleanup must not
/// become the live save again when the versioned slot is deleted. Keep the
/// whole old folder recoverable under a name ignored by both save scanners.
/// This happens first: a failed rename cannot lose the committed version.
pub(super) fn quarantine_legacy(root: &Path, name: &str, dir: &Path) -> std::io::Result<()> {
    use std::fs;
    use std::io::ErrorKind;

    let Some(old) = legacy_with_blobs(root, name)? else {
        return Ok(());
    };
    let mut backup = dir.with_extension("legacy");
    let mut suffix = 0_u64;
    loop {
        match fs::symlink_metadata(&backup) {
            Err(e) if e.kind() == ErrorKind::NotFound => break,
            Err(e) => return Err(e),
            Ok(_) => {
                suffix += 1;
                backup = dir.with_extension(format!("legacy.{suffix}"));
            }
        }
    }
    fs::rename(&old, &backup)?;
    Ok(())
}
