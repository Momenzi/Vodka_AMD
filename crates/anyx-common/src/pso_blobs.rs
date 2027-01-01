//! Compact single-file packed Layer B PSO blob store (`blobs.anyxpso`).
//!
//! Packs validated raw D3D12 `GetCachedBlob()` payloads (e.g. AMD's 954-byte
//! DxCache reference tokens extracted from VODKA's `VICBLOB1` files) into a
//! single read-only binary file with:
//! - Hardware/driver/policy header (`vendor_id`, `device_id`, `driver_version`,
//!   `policy_key`, `mode`) so AMD driver updates invalidate Layer B ONLY.
//! - Contiguous payload section written in a single streaming pass (~24 MiB RAM).
//! - Sorted 28-byte fixed-size index table (`[u8; 16] key`, `u64 rel_offset`,
//!   `u32 len`) loaded into memory for lock-free O(log N) binary-search +
//!   `seek_read` lookup with zero NTFS per-file open overhead.
//! - Separate BLAKE3 checksums over the index table and the full payload section.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

pub const PSO_BLOBS_FILENAME: &str = "blobs.anyxpso";
pub const PSO_BLOBS_MAGIC: &[u8; 8] = b"ANYXPB01";
pub const PSO_BLOBS_FOOTER_MAGIC: &[u8; 8] = b"ANYXPF01";
pub const PSO_BLOBS_FORMAT_VERSION: u32 = 1;

const FIXED_HEADER_LEN: usize = 64;
const INDEX_RECORD_LEN: usize = 28; // 16-byte key + u64 rel_offset + u32 len
const FOOTER_LEN: usize = 32 + 32 + 8; // index_blake3 + payload_blake3 + footer_magic

const VICBLOB_TAG: &[u8; 8] = b"VICBLOB1";
const VICBLOB_HEADER_LEN: usize = 8 + 8 + 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PsoBlobPackHeader {
    pub format_version: u32,
    pub vendor_id: u32,
    pub device_id: u32,
    pub driver_version: String,
    pub policy_key: String,
    pub mode: String,
    pub entry_count: u64,
    pub payload_offset: u64,
    pub payload_bytes: u64,
    pub index_offset: u64,
    pub index_blake3: String,
    pub payload_blake3: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IndexEntry {
    key: [u8; 16],
    rel_offset: u64,
    len: u32,
}

#[derive(Debug, Clone, Default)]
pub struct PackBlobsStats {
    pub files_scanned: usize,
    pub packed_entries: usize,
    pub skipped_damaged: usize,
    pub skipped_duplicate: usize,
    pub payload_bytes: u64,
    pub total_file_bytes: u64,
}

/// Formats a 16-byte key into a 32-character lowercase hex string.
pub fn format_hex_16(key: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for &b in key {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Parses a 32-character lowercase/uppercase hex string into a 16-byte key.
pub fn parse_hex_16(hex: &str) -> Option<[u8; 16]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for i in 0..16 {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Validates a VODKA `VICBLOB1` file and returns its raw D3D12 cached blob payload.
pub fn extract_vicblob_payload(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() <= VICBLOB_HEADER_LEN || &bytes[..8] != VICBLOB_TAG {
        return None;
    }
    let payload = &bytes[VICBLOB_HEADER_LEN..];
    let expected_len = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
    if expected_len != payload.len() as u64 {
        return None;
    }
    if bytes[16..VICBLOB_HEADER_LEN] != blake3::hash(payload).as_bytes()[..16] {
        return None;
    }
    Some(payload)
}

/// Streaming builder that writes a `blobs.anyxpso` file strictly sequentially.
pub struct PsoBlobPackBuilder {
    writer: BufWriter<File>,
    path: PathBuf,
    vendor_id: u32,
    device_id: u32,
    driver_version: String,
    policy_key: String,
    mode: String,
    payload_offset: u64,
    payload_bytes: u64,
    payload_hasher: blake3::Hasher,
    entries: Vec<IndexEntry>,
    seen_keys: HashSet<[u8; 16]>,
}

impl PsoBlobPackBuilder {
    pub fn create(
        path: impl Into<PathBuf>,
        vendor_id: u32,
        device_id: u32,
        driver_version: impl Into<String>,
        policy_key: impl Into<String>,
        mode: impl Into<String>,
    ) -> Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let driver_version = driver_version.into();
        let policy_key = policy_key.into();
        let mode = mode.into();
        let mut file = File::create(&path)
            .with_context(|| format!("creating Layer B blob pack {}", path.display()))?;

        let header_var_len = driver_version.len() + policy_key.len() + mode.len();
        let payload_offset = (FIXED_HEADER_LEN + header_var_len) as u64;

        // Reserve header space; finalized with exact offsets/counts on finish().
        file.write_all(&vec![0u8; payload_offset as usize])?;
        let writer = BufWriter::with_capacity(4 * 1024 * 1024, file);

        Ok(Self {
            writer,
            path,
            vendor_id,
            device_id,
            driver_version,
            policy_key,
            mode,
            payload_offset,
            payload_bytes: 0,
            payload_hasher: blake3::Hasher::new(),
            entries: Vec::new(),
            seen_keys: HashSet::new(),
        })
    }

    /// Appends one validated raw D3D12 cached blob payload. Returns `false` if duplicate or empty.
    pub fn push(&mut self, key: [u8; 16], payload: &[u8]) -> Result<bool> {
        if payload.is_empty() || payload.len() > u32::MAX as usize {
            return Ok(false);
        }
        if !self.seen_keys.insert(key) {
            return Ok(false);
        }
        let rel_offset = self.payload_bytes;
        self.writer.write_all(payload)?;
        self.payload_hasher.update(payload);
        self.payload_bytes += payload.len() as u64;
        self.entries.push(IndexEntry {
            key,
            rel_offset,
            len: payload.len() as u32,
        });
        Ok(true)
    }

    /// Sorts the index table, writes the index + BLAKE3 footer, and patches the header.
    pub fn finish(mut self) -> Result<PsoBlobPackHeader> {
        self.entries.sort_unstable_by_key(|e| e.key);
        let index_offset = self.payload_offset + self.payload_bytes;
        let mut index_hasher = blake3::Hasher::new();
        let mut rec = [0u8; INDEX_RECORD_LEN];
        for e in &self.entries {
            rec[0..16].copy_from_slice(&e.key);
            rec[16..24].copy_from_slice(&e.rel_offset.to_le_bytes());
            rec[24..28].copy_from_slice(&e.len.to_le_bytes());
            self.writer.write_all(&rec)?;
            index_hasher.update(&rec);
        }

        let index_hash = index_hasher.finalize();
        let payload_hash = self.payload_hasher.finalize();
        self.writer.write_all(index_hash.as_bytes())?;
        self.writer.write_all(payload_hash.as_bytes())?;
        self.writer.write_all(PSO_BLOBS_FOOTER_MAGIC)?;
        self.writer.flush()?;

        let mut file = self.writer.into_inner()?;
        file.seek(SeekFrom::Start(0))?;
        let mut hdr = [0u8; FIXED_HEADER_LEN];
        hdr[0..8].copy_from_slice(PSO_BLOBS_MAGIC);
        hdr[8..12].copy_from_slice(&PSO_BLOBS_FORMAT_VERSION.to_le_bytes());
        hdr[12..16].copy_from_slice(&self.vendor_id.to_le_bytes());
        hdr[16..20].copy_from_slice(&self.device_id.to_le_bytes());
        hdr[20..24].copy_from_slice(&(self.driver_version.len() as u32).to_le_bytes());
        hdr[24..28].copy_from_slice(&(self.policy_key.len() as u32).to_le_bytes());
        hdr[28..32].copy_from_slice(&(self.mode.len() as u32).to_le_bytes());
        hdr[32..40].copy_from_slice(&(self.entries.len() as u64).to_le_bytes());
        hdr[40..48].copy_from_slice(&index_offset.to_le_bytes());
        hdr[48..56].copy_from_slice(&self.payload_offset.to_le_bytes());
        hdr[56..64].copy_from_slice(&self.payload_bytes.to_le_bytes());
        file.write_all(&hdr)?;
        file.write_all(self.driver_version.as_bytes())?;
        file.write_all(self.policy_key.as_bytes())?;
        file.write_all(self.mode.as_bytes())?;
        file.flush()?;

        Ok(PsoBlobPackHeader {
            format_version: PSO_BLOBS_FORMAT_VERSION,
            vendor_id: self.vendor_id,
            device_id: self.device_id,
            driver_version: self.driver_version,
            policy_key: self.policy_key,
            mode: self.mode,
            entry_count: self.entries.len() as u64,
            payload_offset: self.payload_offset,
            payload_bytes: self.payload_bytes,
            index_offset,
            index_blake3: index_hash.to_hex().to_string(),
            payload_blake3: payload_hash.to_hex().to_string(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Packs read-only VODKA `VICBLOB1` files from `blobs_dir` (`<cache>/pipelines/blobs`)
/// into a single contiguous `blobs.anyxpso` file using bounded worker threads.
#[allow(clippy::too_many_arguments)]
pub fn pack_vodka_blobs_dir(
    blobs_dir: &Path,
    out_path: &Path,
    vendor_id: u32,
    device_id: u32,
    driver_version: &str,
    policy_key: &str,
    mode: &str,
    threads: usize,
    limit: Option<usize>,
    allowed_keys: Option<&HashSet<[u8; 16]>>,
) -> Result<(PsoBlobPackHeader, PackBlobsStats)> {
    pack_vodka_blobs_dir_with_progress(
        blobs_dir,
        out_path,
        vendor_id,
        device_id,
        driver_version,
        policy_key,
        mode,
        threads,
        limit,
        allowed_keys,
        None,
    )
}

/// Same as [`pack_vodka_blobs_dir`], with an optional progress callback invoked
/// after each hex bucket completes: `(buckets_done, buckets_total, packed_entries)`.
#[allow(clippy::too_many_arguments)]
pub fn pack_vodka_blobs_dir_with_progress(
    blobs_dir: &Path,
    out_path: &Path,
    vendor_id: u32,
    device_id: u32,
    driver_version: &str,
    policy_key: &str,
    mode: &str,
    threads: usize,
    limit: Option<usize>,
    allowed_keys: Option<&HashSet<[u8; 16]>>,
    on_bucket_done: Option<&(dyn Fn(usize, usize, usize) + Sync)>,
) -> Result<(PsoBlobPackHeader, PackBlobsStats)> {
    // Fast O(K) direct-open path when a specific allowed_keys subset is requested:
    // avoids calling `fs::read_dir` across ~900k NTFS directory entries on HDD/SSD.
    if let Some(filter) = allowed_keys {
        if !filter.is_empty() {
            return pack_vodka_blobs_filtered_direct(
                blobs_dir,
                out_path,
                vendor_id,
                device_id,
                driver_version,
                policy_key,
                mode,
                threads,
                limit,
                filter,
                on_bucket_done,
            );
        }
    }

    let mut buckets: Vec<(u8, PathBuf)> = Vec::new();
    for entry in fs::read_dir(blobs_dir)
        .with_context(|| format!("reading VODKA blobs directory {}", blobs_dir.display()))?
    {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        if s.len() != 2 {
            continue;
        }
        let Ok(prefix) = u8::from_str_radix(s, 16) else {
            continue;
        };
        buckets.push((prefix, entry.path()));
    }
    buckets.sort_unstable_by_key(|(p, _)| *p);

    let builder = Mutex::new(PsoBlobPackBuilder::create(
        out_path,
        vendor_id,
        device_id,
        driver_version,
        policy_key,
        mode,
    )?);
    let next_bucket = AtomicUsize::new(0);
    let buckets_done = AtomicUsize::new(0);
    let total_buckets = buckets.len();
    let scanned = AtomicUsize::new(0);
    let packed = AtomicUsize::new(0);
    let damaged = AtomicUsize::new(0);
    let duplicates = AtomicUsize::new(0);
    let worker_count = threads.clamp(1, 8).min(buckets.len().max(1));
    let first_err: Mutex<Option<anyhow::Error>> = Mutex::new(None);

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| loop {
                if first_err.lock().unwrap().is_some() {
                    break;
                }
                if let Some(max_n) = limit {
                    if packed.load(Ordering::Relaxed) >= max_n {
                        break;
                    }
                }
                let bi = next_bucket.fetch_add(1, Ordering::Relaxed);
                let Some((prefix, bucket_path)) = buckets.get(bi) else {
                    break;
                };
                let Ok(entries) = fs::read_dir(bucket_path) else {
                    continue;
                };
                // Batch validated blobs per bucket to minimize writer lock contention.
                let mut batch: Vec<([u8; 16], Vec<u8>)> = Vec::with_capacity(256);
                let mut local_scanned = 0usize;
                let mut local_damaged = 0usize;

                for entry in entries.flatten() {
                    if let Some(max_n) = limit {
                        if packed.load(Ordering::Relaxed) + batch.len() >= max_n {
                            break;
                        }
                    }
                    let fname = entry.file_name();
                    let Some(rest) = fname.to_str() else { continue };
                    if rest.len() != 30 {
                        continue;
                    }
                    let mut full_hex = String::with_capacity(32);
                    full_hex.push_str(&format!("{prefix:02x}"));
                    full_hex.push_str(rest);
                    let Some(key) = parse_hex_16(&full_hex) else {
                        continue;
                    };
                    if let Some(filter) = allowed_keys {
                        if !filter.contains(&key) {
                            continue;
                        }
                    }
                    local_scanned += 1;
                    match fs::read(entry.path()) {
                        Ok(raw) => {
                            if let Some(payload) = extract_vicblob_payload(&raw) {
                                batch.push((key, payload.to_vec()));
                            } else {
                                local_damaged += 1;
                            }
                        }
                        Err(_) => {
                            local_damaged += 1;
                        }
                    }
                    if batch.len() >= 256 {
                        flush_batch(&builder, &mut batch, limit, &packed, &duplicates, &first_err);
                        if first_err.lock().unwrap().is_some() {
                            break;
                        }
                    }
                }
                if !batch.is_empty() && first_err.lock().unwrap().is_none() {
                    flush_batch(&builder, &mut batch, limit, &packed, &duplicates, &first_err);
                }
                scanned.fetch_add(local_scanned, Ordering::Relaxed);
                damaged.fetch_add(local_damaged, Ordering::Relaxed);
                let done = buckets_done.fetch_add(1, Ordering::Relaxed) + 1;
                if let Some(cb) = on_bucket_done {
                    cb(done, total_buckets, packed.load(Ordering::Relaxed));
                }
            });
        }
    });

    if let Some(err) = first_err.into_inner().unwrap() {
        return Err(err);
    }

    let builder = builder.into_inner().unwrap();
    let header = builder.finish()?;
    let total_file_bytes = fs::metadata(out_path)?.len();
    let stats = PackBlobsStats {
        files_scanned: scanned.load(Ordering::Relaxed),
        packed_entries: header.entry_count as usize,
        skipped_damaged: damaged.load(Ordering::Relaxed),
        skipped_duplicate: duplicates.load(Ordering::Relaxed),
        payload_bytes: header.payload_bytes,
        total_file_bytes,
    };
    Ok((header, stats))
}

#[allow(clippy::too_many_arguments)]
fn pack_vodka_blobs_filtered_direct(
    blobs_dir: &Path,
    out_path: &Path,
    vendor_id: u32,
    device_id: u32,
    driver_version: &str,
    policy_key: &str,
    mode: &str,
    threads: usize,
    limit: Option<usize>,
    filter: &HashSet<[u8; 16]>,
    on_bucket_done: Option<&(dyn Fn(usize, usize, usize) + Sync)>,
) -> Result<(PsoBlobPackHeader, PackBlobsStats)> {
    let mut by_prefix: Vec<Vec<[u8; 16]>> = vec![Vec::new(); 256];
    for &key in filter {
        by_prefix[key[0] as usize].push(key);
    }
    let active_buckets: Vec<(u8, Vec<[u8; 16]>)> = by_prefix
        .into_iter()
        .enumerate()
        .filter_map(|(i, mut keys)| {
            if keys.is_empty() {
                None
            } else {
                keys.sort_unstable();
                Some((i as u8, keys))
            }
        })
        .collect();

    let builder = Mutex::new(PsoBlobPackBuilder::create(
        out_path,
        vendor_id,
        device_id,
        driver_version,
        policy_key,
        mode,
    )?);
    let next_bucket = AtomicUsize::new(0);
    let buckets_done = AtomicUsize::new(0);
    let total_buckets = active_buckets.len().max(1);
    let scanned = AtomicUsize::new(0);
    let packed = AtomicUsize::new(0);
    let damaged = AtomicUsize::new(0);
    let duplicates = AtomicUsize::new(0);
    let worker_count = threads.clamp(1, 8).min(total_buckets);
    let first_err: Mutex<Option<anyhow::Error>> = Mutex::new(None);

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| loop {
                if first_err.lock().unwrap().is_some() {
                    break;
                }
                if let Some(max_n) = limit {
                    if packed.load(Ordering::Relaxed) >= max_n {
                        break;
                    }
                }
                let bi = next_bucket.fetch_add(1, Ordering::Relaxed);
                let Some((prefix, keys)) = active_buckets.get(bi) else {
                    break;
                };
                let bucket_dir = blobs_dir.join(format!("{prefix:02x}"));
                let mut batch: Vec<([u8; 16], Vec<u8>)> = Vec::with_capacity(keys.len().min(256));
                let mut local_scanned = 0usize;
                let mut local_damaged = 0usize;

                for &key in keys {
                    if let Some(max_n) = limit {
                        if packed.load(Ordering::Relaxed) + batch.len() >= max_n {
                            break;
                        }
                    }
                    let full_hex = format_hex_16(&key);
                    let path = bucket_dir.join(&full_hex[2..]);
                    match fs::read(&path) {
                        Ok(raw) => {
                            local_scanned += 1;
                            if let Some(payload) = extract_vicblob_payload(&raw) {
                                batch.push((key, payload.to_vec()));
                            } else {
                                local_damaged += 1;
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(_) => {
                            local_scanned += 1;
                            local_damaged += 1;
                        }
                    }
                    if batch.len() >= 256 {
                        flush_batch(&builder, &mut batch, limit, &packed, &duplicates, &first_err);
                        if first_err.lock().unwrap().is_some() {
                            break;
                        }
                    }
                }
                if !batch.is_empty() && first_err.lock().unwrap().is_none() {
                    flush_batch(&builder, &mut batch, limit, &packed, &duplicates, &first_err);
                }
                scanned.fetch_add(local_scanned, Ordering::Relaxed);
                damaged.fetch_add(local_damaged, Ordering::Relaxed);
                let done = buckets_done.fetch_add(1, Ordering::Relaxed) + 1;
                if let Some(cb) = on_bucket_done {
                    cb(done, total_buckets, packed.load(Ordering::Relaxed));
                }
            });
        }
    });

    if let Some(err) = first_err.into_inner().unwrap() {
        return Err(err);
    }

    let builder = builder.into_inner().unwrap();
    let header = builder.finish()?;
    let total_file_bytes = fs::metadata(out_path)?.len();
    let stats = PackBlobsStats {
        files_scanned: scanned.load(Ordering::Relaxed),
        packed_entries: header.entry_count as usize,
        skipped_damaged: damaged.load(Ordering::Relaxed),
        skipped_duplicate: duplicates.load(Ordering::Relaxed),
        payload_bytes: header.payload_bytes,
        total_file_bytes,
    };
    Ok((header, stats))
}

fn flush_batch(
    builder: &Mutex<PsoBlobPackBuilder>,
    batch: &mut Vec<([u8; 16], Vec<u8>)>,
    limit: Option<usize>,
    packed: &AtomicUsize,
    duplicates: &AtomicUsize,
    first_err: &Mutex<Option<anyhow::Error>>,
) {
    let mut guard = builder.lock().unwrap();
    for (key, payload) in batch.drain(..) {
        if let Some(max_n) = limit {
            if packed.load(Ordering::Relaxed) >= max_n {
                break;
            }
        }
        match guard.push(key, &payload) {
            Ok(true) => {
                packed.fetch_add(1, Ordering::Relaxed);
            }
            Ok(false) => {
                duplicates.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => {
                let mut err_slot = first_err.lock().unwrap();
                if err_slot.is_none() {
                    *err_slot = Some(e);
                }
                break;
            }
        }
    }
}

/// Lock-free read-only reader for `blobs.anyxpso`.
/// Holds the compact 28-byte/entry sorted index in RAM and serves individual
/// payloads via OS positioned reads (`seek_read`), eliminating per-file NTFS opens.
pub struct PsoBlobPackReader {
    file: File,
    header: PsoBlobPackHeader,
    entries: Vec<IndexEntry>,
}

impl PsoBlobPackReader {
    /// Opens `path`, parses header/footer, verifies the index BLAKE3 checksum,
    /// sort order, and bounds. Set `verify_payload = true` for full `anyx-aot verify`.
    pub fn open(path: &Path, verify_payload: bool) -> Result<Self> {
        let mut file = File::open(path)
            .with_context(|| format!("opening Layer B blob pack {}", path.display()))?;
        let file_len = file.metadata()?.len();
        ensure!(
            file_len >= (FIXED_HEADER_LEN + FOOTER_LEN) as u64,
            "blobs.anyxpso too small ({file_len} bytes)"
        );

        let mut hdr = [0u8; FIXED_HEADER_LEN];
        file.read_exact(&mut hdr)?;
        ensure!(&hdr[0..8] == PSO_BLOBS_MAGIC, "invalid blobs.anyxpso magic");
        let format_version = u32::from_le_bytes(hdr[8..12].try_into().unwrap());
        ensure!(
            format_version == PSO_BLOBS_FORMAT_VERSION,
            "unsupported blobs.anyxpso format version {format_version}"
        );
        let vendor_id = u32::from_le_bytes(hdr[12..16].try_into().unwrap());
        let device_id = u32::from_le_bytes(hdr[16..20].try_into().unwrap());
        let drv_len = u32::from_le_bytes(hdr[20..24].try_into().unwrap()) as usize;
        let pol_len = u32::from_le_bytes(hdr[24..28].try_into().unwrap()) as usize;
        let mode_len = u32::from_le_bytes(hdr[28..32].try_into().unwrap()) as usize;
        let entry_count = u64::from_le_bytes(hdr[32..40].try_into().unwrap());
        let index_offset = u64::from_le_bytes(hdr[40..48].try_into().unwrap());
        let payload_offset = u64::from_le_bytes(hdr[48..56].try_into().unwrap());
        let payload_bytes = u64::from_le_bytes(hdr[56..64].try_into().unwrap());

        ensure!(
            drv_len <= 256 && pol_len <= 256 && mode_len <= 64,
            "unreasonable blobs.anyxpso header string lengths"
        );
        let expected_payload_offset = (FIXED_HEADER_LEN + drv_len + pol_len + mode_len) as u64;
        ensure!(
            payload_offset == expected_payload_offset,
            "blobs.anyxpso payload_offset mismatch"
        );
        ensure!(
            index_offset == payload_offset.saturating_add(payload_bytes),
            "blobs.anyxpso index_offset mismatch"
        );
        let index_bytes_u64 = entry_count
            .checked_mul(INDEX_RECORD_LEN as u64)
            .context("blobs.anyxpso entry_count overflow")?;
        let expected_file_len = index_offset
            .checked_add(index_bytes_u64)
            .and_then(|v| v.checked_add(FOOTER_LEN as u64))
            .context("blobs.anyxpso file size overflow")?;
        ensure!(
            file_len == expected_file_len,
            "blobs.anyxpso size mismatch (actual={file_len}, expected={expected_file_len})"
        );

        let mut str_buf = vec![0u8; drv_len + pol_len + mode_len];
        file.read_exact(&mut str_buf)?;
        let driver_version = String::from_utf8(str_buf[..drv_len].to_vec())?;
        let policy_key = String::from_utf8(str_buf[drv_len..drv_len + pol_len].to_vec())?;
        let mode = String::from_utf8(str_buf[drv_len + pol_len..].to_vec())?;

        // Read footer first to obtain expected BLAKE3 digests.
        file.seek(SeekFrom::Start(index_offset + index_bytes_u64))?;
        let mut footer = [0u8; FOOTER_LEN];
        file.read_exact(&mut footer)?;
        ensure!(
            &footer[64..72] == PSO_BLOBS_FOOTER_MAGIC,
            "invalid blobs.anyxpso footer magic (truncated file)"
        );
        let expected_index_hash: [u8; 32] = footer[0..32].try_into().unwrap();
        let expected_payload_hash: [u8; 32] = footer[32..64].try_into().unwrap();

        // Read & verify the entire sorted index table.
        file.seek(SeekFrom::Start(index_offset))?;
        let index_len = usize::try_from(index_bytes_u64).context("index too large")?;
        let mut index_raw = vec![0u8; index_len];
        file.read_exact(&mut index_raw)?;
        let actual_index_hash = blake3::hash(&index_raw);
        if actual_index_hash.as_bytes() != &expected_index_hash {
            bail!("blobs.anyxpso index BLAKE3 checksum mismatch");
        }

        let mut entries = Vec::with_capacity(entry_count as usize);
        let mut prev_key: Option<[u8; 16]> = None;
        for chunk in index_raw.chunks_exact(INDEX_RECORD_LEN) {
            let key: [u8; 16] = chunk[0..16].try_into().unwrap();
            let rel_offset = u64::from_le_bytes(chunk[16..24].try_into().unwrap());
            let len = u32::from_le_bytes(chunk[24..28].try_into().unwrap());
            if let Some(prev) = prev_key {
                ensure!(prev < key, "blobs.anyxpso index is not strictly sorted");
            }
            prev_key = Some(key);
            ensure!(
                len > 0 && rel_offset.checked_add(u64::from(len)).is_some_and(|end| end <= payload_bytes),
                "blobs.anyxpso index entry out of payload bounds"
            );
            entries.push(IndexEntry {
                key,
                rel_offset,
                len,
            });
        }

        if verify_payload {
            file.seek(SeekFrom::Start(payload_offset))?;
            let mut hasher = blake3::Hasher::new();
            let mut buf = vec![0u8; 1024 * 1024];
            let mut remaining = payload_bytes;
            while remaining > 0 {
                let to_read = (remaining as usize).min(buf.len());
                file.read_exact(&mut buf[..to_read])?;
                hasher.update(&buf[..to_read]);
                remaining -= to_read as u64;
            }
            let actual_payload_hash = hasher.finalize();
            if actual_payload_hash.as_bytes() != &expected_payload_hash {
                bail!("blobs.anyxpso payload BLAKE3 checksum mismatch");
            }
        }

        let header = PsoBlobPackHeader {
            format_version,
            vendor_id,
            device_id,
            driver_version,
            policy_key,
            mode,
            entry_count,
            payload_offset,
            payload_bytes,
            index_offset,
            index_blake3: hex_lower(&expected_index_hash),
            payload_blake3: hex_lower(&expected_payload_hash),
        };

        Ok(Self {
            file,
            header,
            entries,
        })
    }

    pub fn header(&self) -> &PsoBlobPackHeader {
        &self.header
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn matches_hardware(&self, vendor_id: u32, device_id: u32, driver_version: &str) -> bool {
        self.header.vendor_id == vendor_id
            && self.header.device_id == device_id
            && self.header.driver_version == driver_version
    }

    /// Lock-free O(log N) existence check.
    pub fn contains_key(&self, key: &[u8; 16]) -> bool {
        self.entries.binary_search_by_key(key, |e| e.key).is_ok()
    }

    /// Lock-free O(log N) lookup returning the raw D3D12 cached blob bytes.
    pub fn get_key(&self, key: &[u8; 16]) -> Option<Vec<u8>> {
        let idx = self.entries.binary_search_by_key(key, |e| e.key).ok()?;
        let entry = self.entries[idx];
        let abs_offset = self.header.payload_offset.checked_add(entry.rel_offset)?;
        let mut buf = vec![0u8; entry.len as usize];
        read_exact_at(&self.file, abs_offset, &mut buf).ok()?;
        Some(buf)
    }

    pub fn get_hex(&self, hex_key: &str) -> Option<Vec<u8>> {
        let key = parse_hex_16(hex_key)?;
        self.get_key(&key)
    }

    pub fn contains_hex(&self, hex_key: &str) -> bool {
        parse_hex_16(hex_key).is_some_and(|k| self.contains_key(&k))
    }

    /// Streams every existing `(key, payload)` in payload-offset order into
    /// `builder` using a single sequential pass (zero NTFS per-file opens).
    pub fn copy_all_into(&self, builder: &mut PsoBlobPackBuilder) -> Result<usize> {
        let mut ordered = self.entries.clone();
        ordered.sort_unstable_by_key(|e| e.rel_offset);
        let mut buf = Vec::with_capacity(4096);
        let mut copied = 0usize;
        for entry in ordered {
            let abs_offset = self
                .header
                .payload_offset
                .checked_add(entry.rel_offset)
                .context("overflow computing existing blob offset")?;
            buf.resize(entry.len as usize, 0);
            read_exact_at(&self.file, abs_offset, &mut buf)
                .with_context(|| format!("reading existing blob at offset {abs_offset}"))?;
            if builder.push(entry.key, &buf)? {
                copied += 1;
            }
        }
        Ok(copied)
    }
}

/// Incremental Layer B delta packer: if `out_path` already holds a valid
/// `blobs.anyxpso` for the same hardware, AMD driver, policy, and mode,
/// preserves all existing entries via a single sequential copy and reads ONLY
/// genuinely new keys in `allowed_keys` from NTFS. If nothing new is missing,
/// returns immediately without rewriting the file.
#[allow(clippy::too_many_arguments)]
pub fn pack_vodka_blobs_incremental(
    blobs_dir: &Path,
    out_path: &Path,
    vendor_id: u32,
    device_id: u32,
    driver_version: &str,
    policy_key: &str,
    mode: &str,
    threads: usize,
    limit: Option<usize>,
    allowed_keys: &HashSet<[u8; 16]>,
    on_bucket_done: Option<&(dyn Fn(usize, usize, usize) + Sync)>,
) -> Result<(PsoBlobPackHeader, PackBlobsStats, usize)> {
    if out_path.is_file() {
        if let Ok(existing) = PsoBlobPackReader::open(out_path, false) {
            let hdr = existing.header();
            if existing.matches_hardware(vendor_id, device_id, driver_version)
                && hdr.policy_key == policy_key
                && hdr.mode == mode
            {
                let missing: HashSet<[u8; 16]> = allowed_keys
                    .iter()
                    .copied()
                    .filter(|k| !existing.contains_key(k))
                    .collect();
                let reused = existing.len();
                if missing.is_empty() {
                    if let Some(cb) = on_bucket_done {
                        cb(1, 1, reused);
                    }
                    let total_file_bytes = fs::metadata(out_path)?.len();
                    let stats = PackBlobsStats {
                        files_scanned: 0,
                        packed_entries: reused,
                        skipped_damaged: 0,
                        skipped_duplicate: 0,
                        payload_bytes: hdr.payload_bytes,
                        total_file_bytes,
                    };
                    return Ok((hdr.clone(), stats, reused));
                }

                let tmp_path = out_path.with_extension(format!("anyxpso.{}.tmp", std::process::id()));
                let mut builder = PsoBlobPackBuilder::create(
                    &tmp_path,
                    vendor_id,
                    device_id,
                    driver_version,
                    policy_key,
                    mode,
                )?;
                let copied = existing.copy_all_into(&mut builder)?;
                drop(existing);

                let builder = Mutex::new(builder);
                let mut by_prefix: Vec<Vec<[u8; 16]>> = vec![Vec::new(); 256];
                for &key in &missing {
                    by_prefix[key[0] as usize].push(key);
                }
                let active_buckets: Vec<(u8, Vec<[u8; 16]>)> = by_prefix
                    .into_iter()
                    .enumerate()
                    .filter_map(|(i, mut keys)| {
                        if keys.is_empty() {
                            None
                        } else {
                            keys.sort_unstable();
                            Some((i as u8, keys))
                        }
                    })
                    .collect();

                let next_bucket = AtomicUsize::new(0);
                let buckets_done = AtomicUsize::new(0);
                let total_buckets = active_buckets.len().max(1);
                let scanned = AtomicUsize::new(0);
                let packed = AtomicUsize::new(copied);
                let damaged = AtomicUsize::new(0);
                let duplicates = AtomicUsize::new(0);
                let worker_count = threads.clamp(1, 8).min(total_buckets);
                let first_err: Mutex<Option<anyhow::Error>> = Mutex::new(None);

                std::thread::scope(|scope| {
                    for _ in 0..worker_count {
                        scope.spawn(|| loop {
                            if first_err.lock().unwrap().is_some() {
                                break;
                            }
                            if let Some(max_n) = limit {
                                if packed.load(Ordering::Relaxed) >= max_n {
                                    break;
                                }
                            }
                            let bi = next_bucket.fetch_add(1, Ordering::Relaxed);
                            let Some((prefix, keys)) = active_buckets.get(bi) else {
                                break;
                            };
                            let bucket_dir = blobs_dir.join(format!("{prefix:02x}"));
                            let mut batch: Vec<([u8; 16], Vec<u8>)> =
                                Vec::with_capacity(keys.len().min(256));
                            let mut local_scanned = 0usize;
                            let mut local_damaged = 0usize;

                            for &key in keys {
                                if let Some(max_n) = limit {
                                    if packed.load(Ordering::Relaxed) + batch.len() >= max_n {
                                        break;
                                    }
                                }
                                let full_hex = format_hex_16(&key);
                                let path = bucket_dir.join(&full_hex[2..]);
                                match fs::read(&path) {
                                    Ok(raw) => {
                                        local_scanned += 1;
                                        if let Some(payload) = extract_vicblob_payload(&raw) {
                                            batch.push((key, payload.to_vec()));
                                        } else {
                                            local_damaged += 1;
                                        }
                                    }
                                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                                    Err(_) => {
                                        local_scanned += 1;
                                        local_damaged += 1;
                                    }
                                }
                                if batch.len() >= 256 {
                                    flush_batch(
                                        &builder,
                                        &mut batch,
                                        limit,
                                        &packed,
                                        &duplicates,
                                        &first_err,
                                    );
                                    if first_err.lock().unwrap().is_some() {
                                        break;
                                    }
                                }
                            }
                            if !batch.is_empty() && first_err.lock().unwrap().is_none() {
                                flush_batch(
                                    &builder,
                                    &mut batch,
                                    limit,
                                    &packed,
                                    &duplicates,
                                    &first_err,
                                );
                            }
                            scanned.fetch_add(local_scanned, Ordering::Relaxed);
                            damaged.fetch_add(local_damaged, Ordering::Relaxed);
                            let done = buckets_done.fetch_add(1, Ordering::Relaxed) + 1;
                            if let Some(cb) = on_bucket_done {
                                cb(done, total_buckets, packed.load(Ordering::Relaxed));
                            }
                        });
                    }
                });

                if let Some(err) = first_err.into_inner().unwrap() {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(err);
                }

                let builder = builder.into_inner().unwrap();
                let header = builder.finish()?;
                if let Err(e) = fs::rename(&tmp_path, out_path).or_else(|_| {
                    let _ = fs::remove_file(out_path);
                    fs::rename(&tmp_path, out_path)
                }) {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(e.into());
                }
                let total_file_bytes = fs::metadata(out_path)?.len();
                let stats = PackBlobsStats {
                    files_scanned: scanned.load(Ordering::Relaxed),
                    packed_entries: header.entry_count as usize,
                    skipped_damaged: damaged.load(Ordering::Relaxed),
                    skipped_duplicate: duplicates.load(Ordering::Relaxed),
                    payload_bytes: header.payload_bytes,
                    total_file_bytes,
                };
                return Ok((header, stats, copied));
            }
        }
    }

    let (hdr, stats) = pack_vodka_blobs_dir_with_progress(
        blobs_dir,
        out_path,
        vendor_id,
        device_id,
        driver_version,
        policy_key,
        mode,
        threads,
        limit,
        Some(allowed_keys),
        on_bucket_done,
    )?;
    Ok((hdr, stats, 0))
}

#[cfg(windows)]
fn read_exact_at(file: &File, mut offset: u64, mut buf: &mut [u8]) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = file.seek_read(buf, offset)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "unexpected EOF in blobs.anyxpso",
            ));
        }
        offset += n as u64;
        buf = &mut buf[n..];
    }
    Ok(())
}

#[cfg(unix)]
fn read_exact_at(file: &File, mut offset: u64, mut buf: &mut [u8]) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    while !buf.is_empty() {
        let n = file.read_at(buf, offset)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "unexpected EOF in blobs.anyxpso",
            ));
        }
        offset += n as u64;
        buf = &mut buf[n..];
    }
    Ok(())
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{AMD_VENDOR_ID, DEFAULT_AMD_DRIVER_VERSION, RX_6600_XT_DEVICE_ID};

    fn temp_pack_path(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "anyx-pso-blob-test-{label}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join(PSO_BLOBS_FILENAME)
    }

    #[test]
    fn blobs_anyxpso_write_verify_and_lookup_roundtrip() {
        let path = temp_pack_path("roundtrip");
        let mut b = PsoBlobPackBuilder::create(
            &path,
            AMD_VENDOR_ID,
            RX_6600_XT_DEVICE_ID,
            DEFAULT_AMD_DRIVER_VERSION,
            "policy-fp-1",
            "drawn",
        )
        .unwrap();

        let k1 = parse_hex_16("ff00112233445566778899aabbccddee").unwrap();
        let k2 = parse_hex_16("00112233445566778899aabbccddeeff").unwrap();
        let k3 = parse_hex_16("778899aabbccddeeff00112233445566").unwrap();
        let p1 = vec![0xAAu8; 954];
        let p2 = vec![0xBBu8; 954];

        assert!(b.push(k1, &p1).unwrap());
        assert!(b.push(k2, &p2).unwrap());
        // Duplicate key rejected cleanly.
        assert!(!b.push(k1, &p1).unwrap());

        let hdr = b.finish().unwrap();
        assert_eq!(hdr.entry_count, 2);
        assert_eq!(hdr.payload_bytes, 954 * 2);

        let reader = PsoBlobPackReader::open(&path, true).unwrap();
        assert_eq!(reader.len(), 2);
        assert!(reader.matches_hardware(
            AMD_VENDOR_ID,
            RX_6600_XT_DEVICE_ID,
            DEFAULT_AMD_DRIVER_VERSION
        ));
        assert!(!reader.matches_hardware(AMD_VENDOR_ID, RX_6600_XT_DEVICE_ID, "32.0.99999.0"));
        assert!(!reader.matches_hardware(AMD_VENDOR_ID, 0x744c, DEFAULT_AMD_DRIVER_VERSION));

        assert_eq!(reader.get_key(&k1).unwrap(), p1);
        assert_eq!(reader.get_key(&k2).unwrap(), p2);
        assert!(reader.get_key(&k3).is_none());
        assert!(reader.contains_hex("00112233445566778899aabbccddeeff"));
        assert!(!reader.contains_hex("778899aabbccddeeff00112233445566"));

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn corrupt_or_truncated_blobs_anyxpso_fails_cleanly() {
        let path = temp_pack_path("corrupt");
        let mut b = PsoBlobPackBuilder::create(
            &path,
            AMD_VENDOR_ID,
            RX_6600_XT_DEVICE_ID,
            DEFAULT_AMD_DRIVER_VERSION,
            "policy-fp-1",
            "drawn",
        )
        .unwrap();
        let k1 = parse_hex_16("1234567890abcdef1234567890abcdef").unwrap();
        b.push(k1, &[0x55u8; 954]).unwrap();
        let hdr = b.finish().unwrap();

        // Corrupt a payload byte: full verify must fail.
        let mut raw = fs::read(&path).unwrap();
        let payload_byte = hdr.payload_offset as usize + 10;
        raw[payload_byte] ^= 0xff;
        fs::write(&path, &raw).unwrap();
        assert!(PsoBlobPackReader::open(&path, true).is_err());

        // Corrupt an index byte: even fast open() must reject immediately.
        raw[payload_byte] ^= 0xff;
        let index_byte = hdr.index_offset as usize + 2;
        raw[index_byte] ^= 0x01;
        fs::write(&path, &raw).unwrap();
        assert!(PsoBlobPackReader::open(&path, false).is_err());

        // Truncated file: rejected cleanly.
        fs::write(&path, &raw[..40]).unwrap();
        assert!(PsoBlobPackReader::open(&path, false).is_err());

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn pack_vodka_blobs_dir_strips_vicblob1_header_and_skips_damaged() {
        let dir = temp_pack_path("vicblob").parent().unwrap().to_path_buf();
        let src_blobs = dir.join("blobs");
        let bucket = src_blobs.join("ab");
        fs::create_dir_all(&bucket).unwrap();

        let payload = vec![0x42u8; 954];
        let mut valid_file = Vec::with_capacity(VICBLOB_HEADER_LEN + payload.len());
        valid_file.extend_from_slice(VICBLOB_TAG);
        valid_file.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        valid_file.extend_from_slice(&blake3::hash(&payload).as_bytes()[..16]);
        valid_file.extend_from_slice(&payload);
        fs::write(bucket.join("0123456789abcdef0123456789abcd"), &valid_file).unwrap();

        // Write a damaged blob in the same bucket.
        fs::write(bucket.join("ffffffffffffffffffffffffffffff"), b"BADHEADER").unwrap();

        let out_path = dir.join(PSO_BLOBS_FILENAME);
        let (hdr, stats) = pack_vodka_blobs_dir(
            &src_blobs,
            &out_path,
            AMD_VENDOR_ID,
            RX_6600_XT_DEVICE_ID,
            DEFAULT_AMD_DRIVER_VERSION,
            "policy-1",
            "drawn",
            2,
            None,
            None,
        )
        .unwrap();
        assert_eq!(hdr.entry_count, 1);
        assert_eq!(stats.packed_entries, 1);
        assert_eq!(stats.skipped_damaged, 1);

        let reader = PsoBlobPackReader::open(&out_path, true).unwrap();
        assert_eq!(
            reader.get_hex("ab0123456789abcdef0123456789abcd").unwrap(),
            payload
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn direct_filtered_packing_packs_exact_subset_without_scanning_extra_files() {
        let dir = temp_pack_path("direct-filter").parent().unwrap().to_path_buf();
        let src_blobs = dir.join("blobs");
        let b1 = src_blobs.join("11");
        let b2 = src_blobs.join("22");
        fs::create_dir_all(&b1).unwrap();
        fs::create_dir_all(&b2).unwrap();

        let make_blob = |fill: u8| {
            let payload = vec![fill; 954];
            let mut file = Vec::with_capacity(VICBLOB_HEADER_LEN + payload.len());
            file.extend_from_slice(VICBLOB_TAG);
            file.extend_from_slice(&(payload.len() as u64).to_le_bytes());
            file.extend_from_slice(&blake3::hash(&payload).as_bytes()[..16]);
            file.extend_from_slice(&payload);
            (file, payload)
        };
        let (f1, p1) = make_blob(0x11);
        let (f2, _p2) = make_blob(0x22);
        let (f3, p3) = make_blob(0x33);

        fs::write(b1.join("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"), &f1).unwrap();
        // Unselected blob in same bucket must NOT be scanned or packed.
        fs::write(b1.join("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"), &f2).unwrap();
        fs::write(b2.join("cccccccccccccccccccccccccccccc"), &f3).unwrap();

        let k1 = parse_hex_16("11aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap();
        let k3 = parse_hex_16("22cccccccccccccccccccccccccccccc").unwrap();
        let missing = parse_hex_16("ff000000000000000000000000000000").unwrap();
        let filter: HashSet<[u8; 16]> = [k1, k3, missing].into_iter().collect();

        let out_path = dir.join(PSO_BLOBS_FILENAME);
        let (hdr, stats) = pack_vodka_blobs_dir(
            &src_blobs,
            &out_path,
            AMD_VENDOR_ID,
            RX_6600_XT_DEVICE_ID,
            DEFAULT_AMD_DRIVER_VERSION,
            "policy-filter",
            "drawn",
            2,
            None,
            Some(&filter),
        )
        .unwrap();
        assert_eq!(hdr.entry_count, 2);
        assert_eq!(stats.files_scanned, 2);
        assert_eq!(stats.packed_entries, 2);
        assert_eq!(stats.skipped_damaged, 0);

        let reader = PsoBlobPackReader::open(&out_path, true).unwrap();
        assert_eq!(reader.get_hex("11aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap(), p1);
        assert_eq!(reader.get_hex("22cccccccccccccccccccccccccccccc").unwrap(), p3);
        assert!(reader.get_hex("11bbbbbbbbbbbbbbbbbbbbbbbbbbbbbb").is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn incremental_delta_merge_preserves_existing_and_appends_only_new_keys() {
        let dir = temp_pack_path("delta-merge").parent().unwrap().to_path_buf();
        let src_blobs = dir.join("blobs");
        let b1 = src_blobs.join("aa");
        let b2 = src_blobs.join("bb");
        fs::create_dir_all(&b1).unwrap();
        fs::create_dir_all(&b2).unwrap();

        let make_blob = |fill: u8| {
            let payload = vec![fill; 954];
            let mut file = Vec::with_capacity(VICBLOB_HEADER_LEN + payload.len());
            file.extend_from_slice(VICBLOB_TAG);
            file.extend_from_slice(&(payload.len() as u64).to_le_bytes());
            file.extend_from_slice(&blake3::hash(&payload).as_bytes()[..16]);
            file.extend_from_slice(&payload);
            (file, payload)
        };
        let (f1, p1) = make_blob(0x10);
        let (f2, p2) = make_blob(0x20);
        fs::write(b1.join("111111111111111111111111111111"), &f1).unwrap();
        fs::write(b2.join("222222222222222222222222222222"), &f2).unwrap();

        let k1 = parse_hex_16("aa111111111111111111111111111111").unwrap();
        let k2 = parse_hex_16("bb222222222222222222222222222222").unwrap();
        let out_path = dir.join(PSO_BLOBS_FILENAME);

        // Initial pack with only k1.
        let initial: HashSet<[u8; 16]> = [k1].into_iter().collect();
        let (h1, s1, reused1) = pack_vodka_blobs_incremental(
            &src_blobs,
            &out_path,
            AMD_VENDOR_ID,
            RX_6600_XT_DEVICE_ID,
            DEFAULT_AMD_DRIVER_VERSION,
            "policy-delta",
            "drawn",
            2,
            None,
            &initial,
            None,
        )
        .unwrap();
        assert_eq!(h1.entry_count, 1);
        assert_eq!(s1.files_scanned, 1);
        assert_eq!(reused1, 0);

        // Second pass with same key: zero NTFS reads, instant reuse.
        let (h_same, s_same, reused_same) = pack_vodka_blobs_incremental(
            &src_blobs,
            &out_path,
            AMD_VENDOR_ID,
            RX_6600_XT_DEVICE_ID,
            DEFAULT_AMD_DRIVER_VERSION,
            "policy-delta",
            "drawn",
            2,
            None,
            &initial,
            None,
        )
        .unwrap();
        assert_eq!(h_same.entry_count, 1);
        assert_eq!(s_same.files_scanned, 0);
        assert_eq!(reused_same, 1);

        // Delete k1 from NTFS to prove delta merge streams k1 from existing pack
        // and only opens k2 from NTFS!
        fs::remove_file(b1.join("111111111111111111111111111111")).unwrap();
        let expanded: HashSet<[u8; 16]> = [k1, k2].into_iter().collect();
        let (h2, s2, reused2) = pack_vodka_blobs_incremental(
            &src_blobs,
            &out_path,
            AMD_VENDOR_ID,
            RX_6600_XT_DEVICE_ID,
            DEFAULT_AMD_DRIVER_VERSION,
            "policy-delta",
            "drawn",
            2,
            None,
            &expanded,
            None,
        )
        .unwrap();
        assert_eq!(h2.entry_count, 2);
        assert_eq!(s2.files_scanned, 1);
        assert_eq!(reused2, 1);

        let reader = PsoBlobPackReader::open(&out_path, true).unwrap();
        assert_eq!(reader.get_hex("aa111111111111111111111111111111").unwrap(), p1);
        assert_eq!(reader.get_hex("bb222222222222222222222222222222").unwrap(), p2);
        let _ = fs::remove_dir_all(&dir);
    }
}
