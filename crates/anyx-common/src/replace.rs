//! Read-only `shader-replace/` scanner and `SHADER_PACK_SHA256` verifier
//! matching `Vodka_AMD v0.9.0-amd.1` (`pcsetup.rs` + `retired_shaders.rs`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

include!("../../larp-gpu/src/retired_shaders.rs");

/// Pinned `Vodka_AMD v1.1.5-amd.1` release shader-replace pack fingerprint
/// (matches `launcher/src-tauri/src/pcsetup.rs::SHADER_PACK_SHA256`, 185 files).
pub const V115_SHADER_PACK_SHA256: &str =
    "dbd3be9689e84d6d625f31a98903659233c18b1975d076ce70726ae90ceb1c9a";
/// Active release shader-replace pack fingerprint.
pub const RELEASE_SHADER_PACK_SHA256: &str = V115_SHADER_PACK_SHA256;
/// Legacy `v0.9.0-amd.1` shader-replace pack fingerprint (kept for reference).
pub const V090_SHADER_PACK_SHA256: &str =
    "03e8773e743584e3a0e762ad6f9ba4a841188eb80fc4dfc84c0a62004b7a8744";

/// Whether a filename (`<hash>.<stage>.<ext>`) belongs to a retired replacement.
pub fn is_retired_filename(name: &str) -> bool {
    RETIRED
        .iter()
        .any(|r| name.strip_prefix(r).is_some_and(|rest| rest.starts_with('.')))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplaceFileEntry {
    pub rel_path: String,
    pub sha256_hex: String,
    pub size_bytes: u64,
    pub retired: bool,
    pub shader_stem: Option<String>,
    pub extension: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShaderReplaceSummary {
    pub root: String,
    pub pack_sha256: String,
    pub expected_v090_sha256: String,
    pub matches_v090_pack: bool,
    pub total_files: usize,
    pub active_files: usize,
    pub retired_files: usize,
    pub active_dxil_shaders: usize,
    pub total_bytes: u64,
}

/// Read-only inventory of a `shader-replace/` directory.
#[derive(Debug, Clone)]
pub struct ShaderReplacePack {
    pub root: PathBuf,
    /// Exact pack digest computed over sorted POSIX relative paths using
    /// `name_utf8 || 0x00 || raw_sha256_32bytes` (same formula as `pcsetup.rs`).
    pub pack_sha256: String,
    pub files: Vec<ReplaceFileEntry>,
    /// Per-shader (`"<hash16>.<stage>"`) composite SHA-256 over all non-retired
    /// files for that shader (`.dxil`, `.views`, `.interface`, `.cbvs`, `.srvs`,
    /// `.tsrvs`, `.tuavs`). Editing a single shader's replacement changes ONLY
    /// its entry here, preserving Layer A keys for every other shader.
    pub per_shader_sha256: BTreeMap<String, String>,
    /// Map of active `"<hash16>.<stage>"` -> relative path to its `.dxil` file.
    pub active_dxil: BTreeMap<String, PathBuf>,
    pub active_files: usize,
    pub retired_files: usize,
    pub total_bytes: u64,
}

impl ShaderReplacePack {
    /// Scans `dir` read-only and computes both the whole-pack `SHADER_PACK_SHA256`
    /// and per-shader digests.
    pub fn load(dir: &Path) -> Result<Self> {
        let mut rel_paths = Vec::new();
        collect_files(dir, dir, &mut rel_paths)
            .with_context(|| format!("scanning shader-replace directory {}", dir.display()))?;
        rel_paths.sort_unstable();

        let mut files = Vec::with_capacity(rel_paths.len());
        let mut pack_hasher = Sha256::new();
        let mut per_stem_files: BTreeMap<String, Vec<(String, [u8; 32])>> = BTreeMap::new();
        let mut active_dxil = BTreeMap::new();
        let mut active_files = 0usize;
        let mut retired_files = 0usize;
        let mut total_bytes = 0u64;

        for rel_path in rel_paths {
            let full = dir.join(rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
            let (raw_sha, size_bytes) = sha256_file(&full)
                .with_context(|| format!("hashing replacement file {}", full.display()))?;
            let sha256_hex = hex_lower(&raw_sha);
            total_bytes += size_bytes;

            let file_name = rel_path.rsplit('/').next().unwrap_or(&rel_path);
            let retired = !rel_path.contains('/') && is_retired_filename(file_name);
            if retired {
                retired_files += 1;
            } else {
                active_files += 1;
                // Match `pcsetup.rs::shader_fingerprint_with`:
                // `pack.update(name.as_bytes()); pack.update([0]); pack.update(digest.finalize());`
                pack_hasher.update(rel_path.as_bytes());
                pack_hasher.update([0]);
                pack_hasher.update(raw_sha);
            }

            let (shader_stem, extension) = if !rel_path.contains('/') {
                parse_shader_filename(file_name)
            } else {
                (None, full.extension().and_then(|e| e.to_str()).map(str::to_owned))
            };

            if !retired {
                if let Some(ref stem) = shader_stem {
                    per_stem_files
                        .entry(stem.clone())
                        .or_default()
                        .push((rel_path.clone(), raw_sha));
                    if extension.as_deref() == Some("dxil") {
                        active_dxil.insert(stem.clone(), full);
                    }
                }
            }

            files.push(ReplaceFileEntry {
                rel_path,
                sha256_hex,
                size_bytes,
                retired,
                shader_stem,
                extension,
            });
        }

        let pack_sha256 = hex_lower(&pack_hasher.finalize());
        let mut per_shader_sha256 = BTreeMap::new();
        for (stem, mut parts) in per_stem_files {
            parts.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            let mut h = Sha256::new();
            for (name, digest) in parts {
                h.update(name.as_bytes());
                h.update([0]);
                h.update(digest);
            }
            per_shader_sha256.insert(stem, hex_lower(&h.finalize()));
        }

        Ok(Self {
            root: dir.to_path_buf(),
            pack_sha256,
            files,
            per_shader_sha256,
            active_dxil,
            active_files,
            retired_files,
            total_bytes,
        })
    }

    pub fn matches_release_pack(&self) -> bool {
        self.pack_sha256.eq_ignore_ascii_case(RELEASE_SHADER_PACK_SHA256)
    }

    pub fn matches_v090_pack(&self) -> bool {
        self.matches_release_pack()
            || self.pack_sha256.eq_ignore_ascii_case(V090_SHADER_PACK_SHA256)
    }

    /// Returns the per-shader replacement digest for `(shader_hash, stage)` if
    /// an active replacement exists.
    pub fn digest_for(&self, shader_hash: &str, stage: &str) -> Option<&str> {
        let key = format!("{shader_hash}.{stage}");
        self.per_shader_sha256.get(&key).map(String::as_str)
    }

    /// Returns the path to an active replacement `.dxil` for `(shader_hash, stage)`.
    pub fn dxil_path_for(&self, shader_hash: &str, stage: &str) -> Option<&Path> {
        let key = format!("{shader_hash}.{stage}");
        self.active_dxil.get(&key).map(PathBuf::as_path)
    }

    pub fn summary(&self) -> ShaderReplaceSummary {
        ShaderReplaceSummary {
            root: self.root.display().to_string(),
            pack_sha256: self.pack_sha256.clone(),
            expected_v090_sha256: RELEASE_SHADER_PACK_SHA256.to_owned(),
            matches_v090_pack: self.matches_release_pack(),
            total_files: self.files.len(),
            active_files: self.active_files,
            retired_files: self.retired_files,
            active_dxil_shaders: self.active_dxil.len(),
            total_bytes: self.total_bytes,
        }
    }

    pub fn active_shader_hashes(&self) -> BTreeSet<String> {
        self.active_dxil
            .keys()
            .filter_map(|k| k.split('.').next().map(str::to_owned))
            .collect()
    }
}

fn collect_files(root: &Path, current: &Path, out: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            collect_files(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
    Ok(())
}

fn sha256_file(path: &Path) -> io::Result<([u8; 32], u64)> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    let out: [u8; 32] = hasher.finalize().into();
    Ok((out, total))
}

fn parse_shader_filename(name: &str) -> (Option<String>, Option<String>) {
    let mut parts = name.split('.');
    let Some(hash) = parts.next() else {
        return (None, None);
    };
    let Some(stage) = parts.next() else {
        return (None, None);
    };
    let Some(ext) = parts.next() else {
        return (None, None);
    };
    if parts.next().is_some() {
        return (None, None);
    }
    let valid_hash = hash.len() == 16 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let valid_stage = matches!(stage, "vertex" | "pixel" | "compute" | "mesh");
    if valid_hash && valid_stage {
        (Some(format!("{hash}.{stage}")), Some(ext.to_owned()))
    } else {
        (None, Some(ext.to_owned()))
    }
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

/// Pure-Rust FIPS 180-4 SHA-256 so `anyx-common` adds zero external crypto
/// crates to the workspace `Cargo.lock` (preserving `larp-shader`'s
/// `SOURCES_DIGEST` and embedded translation manifest parity).
struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bits: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0; 64],
            buf_len: 0,
            total_bits: 0,
        }
    }

    fn update(&mut self, data: impl AsRef<[u8]>) {
        let mut slice = data.as_ref();
        self.total_bits = self.total_bits.wrapping_add((slice.len() as u64).wrapping_mul(8));
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(slice.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&slice[..take]);
            self.buf_len += take;
            slice = &slice[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while slice.len() >= 64 {
            let block: [u8; 64] = slice[..64].try_into().unwrap();
            self.compress(&block);
            slice = &slice[64..];
        }
        if !slice.is_empty() {
            self.buf[..slice.len()].copy_from_slice(slice);
            self.buf_len = slice.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_bits;
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (chunk, word) in out.chunks_exact_mut(4).zip(self.state) {
            chunk.copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(Self::K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (s, v) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *s = s.wrapping_add(v);
        }
    }
}

#[cfg(test)]
mod sha256_tests {
    use super::*;

    #[test]
    fn matches_nist_vectors() {
        let mut empty = Sha256::new();
        empty.update([]);
        assert_eq!(
            hex_lower(&empty.finalize()),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let mut abc = Sha256::new();
        abc.update(b"abc");
        assert_eq!(
            hex_lower(&abc.finalize()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let mut multi = Sha256::new();
        multi.update(b"abcdbcdecdefdefgefghfghighijhijk");
        multi.update(b"ijkljklmklmnlmnomnopnopq");
        assert_eq!(
            hex_lower(&multi.finalize()),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }
}
