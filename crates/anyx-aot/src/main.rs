//! `anyx-aot`: Standalone offline AMD RDNA 2 (RX 6600 XT) shader & PSO
//! pre-compiler CLI for AnyX.
//!
//! Reads strictly read-only inputs from VODKA's `cache/pipelines/` and
//! `shader-replace/`, translates VSH5 console shaders to signed SM 6.6 DXIL
//! via the vendored `Vodka_AMD v0.9.0-amd.1` `larp-shader` snapshot, and
//! writes two-layer checksummed outputs strictly into `--out` (`G:\AnyX\out\aot`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use anyx_common::keys::{AotMode, LayerAInput, LayerAKey, LayerBInput, LayerBKey};
use anyx_common::policy::{
    AMD_VENDOR_ID, DEFAULT_AMD_DRIVER_VERSION, HostAdapterInfo, Rdna2Policy,
    probe_host_adapter, probe_refused_target_formats,
};
use anyx_common::pso_blobs::{
    PSO_BLOBS_FILENAME, PsoBlobPackReader, pack_vodka_blobs_dir_with_progress,
    pack_vodka_blobs_incremental,
};
use anyx_common::replace::{RELEASE_SHADER_PACK_SHA256, ShaderReplacePack};
use anyx_common::store::{
    AotStore, DxilArtifactMeta, DxilSourceKind, FailedShaderEntry, LayerAManifest,
    LayerAManifestEntry, LayerBEntry, LayerBManifest, MANIFEST_SCHEMA_VERSION,
    validate_dxil_container,
};
use anyx_common::vodka_cache::{
    PipelineRecord, load_pipeline_index, load_shader_containers, scan_shaders_catalog,
};
use clap::{Parser, Subcommand, ValueEnum};
use larp_shader::emit;
use serde::Serialize;

const UPSTREAM_VERSION: &str = "Vodka_AMD v1.1.5-amd.2";
const MAX_SAFE_THREADS: usize = 8;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliMode {
    Drawn,
    Full,
}

impl From<CliMode> for AotMode {
    fn from(m: CliMode) -> Self {
        match m {
            CliMode::Drawn => AotMode::Drawn,
            CliMode::Full => AotMode::Full,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum PackBlobsMode {
    All,
    Drawn,
    None,
}

#[derive(Parser, Debug)]
#[command(
    name = "anyx-aot",
    version,
    about = "AnyX offline AMD RDNA 2 (RX 6600 XT) shader & PSO pre-compiler CLI"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Read-only inventory of VODKA cache shaders, drawn vs full PSOs, and shader-replace pack.
    Scan {
        /// Read-only path to VODKA cache root (containing `pipelines/`).
        #[arg(long, default_value = r"G:\VODKA-AMD\cache")]
        cache_dir: PathBuf,
        /// Read-only path to `shader-replace/` directory.
        #[arg(long, default_value = r"G:\VODKA-AMD\shader-replace")]
        replace_dir: PathBuf,
        /// Emit machine-readable JSON summary.
        #[arg(long)]
        json: bool,
    },
    /// Multi-threaded offline Xbox->DXIL translation and two-layer AOT pack generation.
    Build {
        /// Read-only path to VODKA cache root (containing `pipelines/`).
        #[arg(long, default_value = r"G:\VODKA-AMD\cache")]
        cache_dir: PathBuf,
        /// Read-only path to `shader-replace/` directory.
        #[arg(long, default_value = r"G:\VODKA-AMD\shader-replace")]
        replace_dir: PathBuf,
        /// Writable AnyX output directory (must stay inside AnyX workspace).
        #[arg(long, default_value = r"G:\AnyX\out\aot")]
        out: PathBuf,
        /// Pipeline selection scope: `drawn` (8 GB VRAM default) or `full`.
        #[arg(long, value_enum, default_value_t = CliMode::Drawn)]
        mode: CliMode,
        /// Worker threads (bounded to 1..=8 to keep host RAM safe).
        #[arg(long, default_value_t = 4)]
        threads: usize,
        /// Optional cap on unique shader translation jobs (for bounded sample builds).
        #[arg(long)]
        limit: Option<usize>,
        /// Pack VODKA's read-only `pipelines/blobs/` into Layer B `blobs.anyxpso` (`all`, `drawn`, or `none`).
        #[arg(long, value_enum, default_value_t = PackBlobsMode::All)]
        pack_blobs: PackBlobsMode,
        /// Optional cap on PSO blobs packed into `blobs.anyxpso` (for bounded sample builds).
        #[arg(long)]
        blob_limit: Option<usize>,
        /// Compute and print build plan without writing any output files.
        #[arg(long)]
        dry_run: bool,
        /// Override GPU DeviceID (hex, e.g. 0x73ff). Defaults to live DXGI probe or 0x73ff.
        #[arg(long)]
        device_id: Option<String>,
        /// Override AMD UMD driver version (e.g. 32.0.21045.35002). Defaults to live DXGI probe.
        #[arg(long)]
        driver_version: Option<String>,
    },
    /// Verify generated Layer A / Layer B manifests, BLAKE3 checksums, SHADER_PACK_SHA256, and DXIL signatures.
    Verify {
        /// AnyX AOT output directory to verify.
        #[arg(long, default_value = r"G:\AnyX\out\aot")]
        out: PathBuf,
        /// Optional read-only `shader-replace/` directory to cross-check SHADER_PACK_SHA256.
        #[arg(long)]
        replace_dir: Option<PathBuf>,
    },
}

#[derive(Debug, Serialize)]
struct ScanReport {
    upstream_version: String,
    adapter: HostAdapterInfo,
    policy_fingerprint: String,
    translator_sources_digest: String,
    shader_replace: anyx_common::replace::ShaderReplaceSummary,
    cache_shaders_total_records: usize,
    cache_shaders_unique: usize,
    cache_shaders_container_mb: f64,
    pipelines_full_total: usize,
    pipelines_drawn_mode: usize,
    pipelines_compute: usize,
    pipelines_depth_only: usize,
    pipelines_drawn_graphics: usize,
    drawn_keys_file_count: usize,
    drawn_keys_matched: usize,
    quad_keys_file_count: usize,
    quad_pipelines_matched: usize,
    missing_shader_refs: usize,
    unique_shader_jobs_drawn: usize,
    unique_shader_jobs_full: usize,
    replaced_shader_jobs_drawn: usize,
    estimated_layer_a_drawn_mb: f64,
    estimated_layer_a_full_mb: f64,
    estimated_layer_b_drawn_mb: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ShaderJobKey {
    shader_hash: String,
    stage: String,
    quad_masked: bool,
}

struct ShaderJobResult {
    job: ShaderJobKey,
    layer_a_key: LayerAKey,
    entry: Result<LayerAManifestEntry, FailedShaderEntry>,
    reused: bool,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_target(false)
        .init();

    let cli = Cli::parse();
    match cli.command {
        Command::Scan {
            cache_dir,
            replace_dir,
            json,
        } => cmd_scan(&cache_dir, &replace_dir, json),
        Command::Build {
            cache_dir,
            replace_dir,
            out,
            mode,
            threads,
            limit,
            pack_blobs,
            blob_limit,
            dry_run,
            device_id,
            driver_version,
        } => cmd_build(
            &cache_dir,
            &replace_dir,
            &out,
            mode.into(),
            threads,
            limit,
            pack_blobs,
            blob_limit,
            dry_run,
            device_id.as_deref(),
            driver_version.as_deref(),
        ),
        Command::Verify { out, replace_dir } => cmd_verify(&out, replace_dir.as_deref()),
    }
}

fn resolve_adapter(device_override: Option<&str>, driver_override: Option<&str>) -> Result<HostAdapterInfo> {
    let mut info = probe_host_adapter().unwrap_or_else(HostAdapterInfo::rx_6600_xt_default);
    if let Some(raw) = device_override {
        let trimmed = raw.trim();
        let parsed = if let Some(hex) = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X")) {
            u32::from_str_radix(hex, 16)
        } else {
            u32::from_str_radix(trimmed, 16)
        }
        .with_context(|| format!("invalid --device-id '{raw}' (expected hex like 0x73ff)"))?;
        info.vendor_id = AMD_VENDOR_ID;
        info.device_id = parsed;
    }
    if let Some(drv) = driver_override {
        info.driver_version = drv.trim().to_owned();
    }
    if info.driver_version.is_empty() {
        info.driver_version = DEFAULT_AMD_DRIVER_VERSION.to_owned();
    }
    Ok(info)
}

/// Ensures `--out` never overwrites game binaries, `shader-replace/`, or raw
/// VODKA shader/pipeline cache directories. Dedicated subfolders such as
/// `<cache-dir>/anyx-aot` are permitted.
fn ensure_safe_output_dir(out: &Path, cache_dir: &Path, replace_dir: &Path) -> Result<()> {
    let normalize = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    let norm = normalize(out);
    if norm.is_empty() {
        bail!("--out directory must not be empty");
    }
    if out.join("game_scarlett_master.exe").is_file() {
        bail!(
            "isolation guard refused --out '{}': game directory must never be mutated",
            out.display()
        );
    }
    if let Some(parent) = out.parent() {
        if parent.join("game_scarlett_master.exe").is_file() {
            bail!(
                "isolation guard refused --out '{}': subfolder inside game directory must not be mutated",
                out.display()
            );
        }
    }
    let norm_replace = normalize(replace_dir);
    if !norm_replace.is_empty()
        && (norm == norm_replace || norm.starts_with(&format!("{norm_replace}\\")))
    {
        bail!(
            "isolation guard refused --out '{}': shader-replace directory must never be mutated",
            out.display()
        );
    }
    let norm_cache = normalize(cache_dir);
    if !norm_cache.is_empty() {
        let protected = [
            norm_cache.clone(),
            format!("{norm_cache}\\shaders"),
            format!("{norm_cache}\\pipelines"),
        ];
        for p in protected {
            if norm == p || (p != norm_cache && norm.starts_with(&format!("{p}\\"))) {
                bail!(
                    "isolation guard refused --out '{}': VODKA cache directory '{}' must not be overwritten directly (use a dedicated subfolder like <cache>/anyx-aot)",
                    out.display(),
                    p
                );
            }
        }
    }
    Ok(())
}

/// Mirrors `Vodka_AMD v0.9.0-amd.1`'s `PreloadNoDepthMode::Drawn`:
/// compute pipelines + depth-only pipelines + actually-drawn graphics pipelines.
fn selected_for_mode(p: &PipelineRecord, mode: AotMode) -> bool {
    match mode {
        AotMode::Full => true,
        AotMode::Drawn => p.is_compute || p.is_depth_only || p.is_drawn,
    }
}

fn collect_shader_jobs(pipelines: &[&PipelineRecord]) -> BTreeSet<ShaderJobKey> {
    let mut jobs = BTreeSet::new();
    for p in pipelines {
        for s in &p.stages {
            jobs.insert(ShaderJobKey {
                shader_hash: s.hash.clone(),
                stage: s.stage.to_owned(),
                quad_masked: false,
            });
            if p.needs_quad_mask && s.stage == "pixel" {
                jobs.insert(ShaderJobKey {
                    shader_hash: s.hash.clone(),
                    stage: s.stage.to_owned(),
                    quad_masked: true,
                });
            }
        }
    }
    jobs
}

fn cmd_scan(cache_dir: &Path, replace_dir: &Path, json: bool) -> Result<()> {
    let t0 = Instant::now();
    let adapter = resolve_adapter(None, None)?;
    let policy = Rdna2Policy::for_device(adapter.vendor_id, adapter.device_id);
    let refused_targets = probe_refused_target_formats();

    let replace_pack = ShaderReplacePack::load(replace_dir)?;
    let pipelines_dir = cache_dir.join("pipelines");
    let shader_catalog = scan_shaders_catalog(&pipelines_dir)?;
    let pipeline_index = load_pipeline_index(&pipelines_dir, refused_targets)?;

    let full_refs: Vec<&PipelineRecord> = pipeline_index.pipelines.iter().collect();
    let drawn_refs: Vec<&PipelineRecord> = pipeline_index
        .pipelines
        .iter()
        .filter(|p| selected_for_mode(p, AotMode::Drawn))
        .collect();

    let pipelines_compute = full_refs.iter().filter(|p| p.is_compute).count();
    let pipelines_depth_only = full_refs
        .iter()
        .filter(|p| !p.is_compute && p.is_depth_only)
        .count();
    let pipelines_drawn_graphics = full_refs
        .iter()
        .filter(|p| !p.is_compute && !p.is_depth_only && p.is_drawn)
        .count();
    let drawn_keys_matched = full_refs.iter().filter(|p| p.is_drawn).count();
    let quad_pipelines_matched = full_refs.iter().filter(|p| p.needs_quad_mask).count();

    let jobs_drawn = collect_shader_jobs(&drawn_refs);
    let jobs_full = collect_shader_jobs(&full_refs);

    let missing_shader_refs = jobs_full
        .iter()
        .filter(|j| !shader_catalog.sizes_by_hash.contains_key(&j.shader_hash))
        .count();
    let replaced_shader_jobs_drawn = jobs_drawn
        .iter()
        .filter(|j| !j.quad_masked && replace_pack.dxil_path_for(&j.shader_hash, &j.stage).is_some())
        .count();

    // Empirical sizing: signed SM 6.6 DXIL + metadata averages ~48 KiB per shader job;
    // Layer B PSO metadata index averages ~550 B per pipeline entry.
    let est_dxil_drawn_mb = (jobs_drawn.len() as f64 * 48.0) / 1024.0;
    let est_dxil_full_mb = (jobs_full.len() as f64 * 48.0) / 1024.0;
    let est_pso_drawn_mb = (drawn_refs.len() as f64 * 0.55) / 1024.0;

    let report = ScanReport {
        upstream_version: UPSTREAM_VERSION.to_owned(),
        adapter,
        policy_fingerprint: policy.policy_fingerprint(),
        translator_sources_digest: policy.translator_sources_digest.clone(),
        shader_replace: replace_pack.summary(),
        cache_shaders_total_records: shader_catalog.total_records,
        cache_shaders_unique: shader_catalog.sizes_by_hash.len(),
        cache_shaders_container_mb: shader_catalog.total_container_bytes as f64 / (1024.0 * 1024.0),
        pipelines_full_total: full_refs.len(),
        pipelines_drawn_mode: drawn_refs.len(),
        pipelines_compute,
        pipelines_depth_only,
        pipelines_drawn_graphics,
        drawn_keys_file_count: pipeline_index.drawn_keys.len(),
        drawn_keys_matched,
        quad_keys_file_count: pipeline_index.quad_keys.len(),
        quad_pipelines_matched,
        missing_shader_refs,
        unique_shader_jobs_drawn: jobs_drawn.len(),
        unique_shader_jobs_full: jobs_full.len(),
        replaced_shader_jobs_drawn,
        estimated_layer_a_drawn_mb: est_dxil_drawn_mb,
        estimated_layer_a_full_mb: est_dxil_full_mb,
        estimated_layer_b_drawn_mb: est_pso_drawn_mb,
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    println!("=== AnyX AOT Read-Only Scan ({:.2}s) ===", t0.elapsed().as_secs_f64());
    println!("Upstream snapshot : {}", report.upstream_version);
    println!(
        "Target GPU        : {} ({:#06x}:{:#06x}, {} MiB VRAM)",
        report.adapter.adapter_name,
        report.adapter.vendor_id,
        report.adapter.device_id,
        report.adapter.dedicated_vram_mb
    );
    println!("UMD driver        : {}", report.adapter.driver_version);
    println!("RDNA 2 policy key : {}", report.policy_fingerprint);
    println!("Translator digest : {}", report.translator_sources_digest);
    println!();
    println!("shader-replace/   : {}", report.shader_replace.root);
    println!(
        "  Files           : {} total ({} active, {} retired, {} active .dxil, {:.2} MiB)",
        report.shader_replace.total_files,
        report.shader_replace.active_files,
        report.shader_replace.retired_files,
        report.shader_replace.active_dxil_shaders,
        report.shader_replace.total_bytes as f64 / (1024.0 * 1024.0)
    );
    println!(
        "  Pack SHA-256    : {} ({})",
        report.shader_replace.pack_sha256,
        if report.shader_replace.matches_v090_pack {
            "MATCHES v1.1.5-amd.1"
        } else {
            "DIFFERS from v1.1.5-amd.1 pinned digest"
        }
    );
    println!();
    println!("cache/pipelines/  : {}", pipelines_dir.display());
    println!(
        "  Shaders stored  : {} unique ({} records, {:.2} MiB console containers)",
        report.cache_shaders_unique,
        report.cache_shaders_total_records,
        report.cache_shaders_container_mb
    );
    println!(
        "  Pipelines (full): {} total (compute: {}, depth-only: {}, drawn-graphics: {})",
        report.pipelines_full_total,
        report.pipelines_compute,
        report.pipelines_depth_only,
        report.pipelines_drawn_graphics
    );
    println!(
        "  Pipelines (drawn): {} selected (drawn-pipelines.txt: {}/{} matched; quad-pipelines.txt: {}/{} matched)",
        report.pipelines_drawn_mode,
        report.drawn_keys_matched,
        report.drawn_keys_file_count,
        report.quad_pipelines_matched,
        report.quad_keys_file_count
    );
    println!(
        "  Shader jobs     : {} (--mode drawn, {} via shader-replace) | {} (--mode full) | {} missing containers",
        report.unique_shader_jobs_drawn,
        report.replaced_shader_jobs_drawn,
        report.unique_shader_jobs_full,
        report.missing_shader_refs
    );
    println!(
        "  Est. AOT output : ~{:.1} MiB Layer A + ~{:.1} MiB Layer B index (--mode drawn) | ~{:.1} MiB Layer A (--mode full)",
        report.estimated_layer_a_drawn_mb,
        report.estimated_layer_b_drawn_mb,
        report.estimated_layer_a_full_mb
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_build(
    cache_dir: &Path,
    replace_dir: &Path,
    out_dir: &Path,
    mode: AotMode,
    threads: usize,
    limit: Option<usize>,
    pack_blobs: PackBlobsMode,
    blob_limit: Option<usize>,
    dry_run: bool,
    device_override: Option<&str>,
    driver_override: Option<&str>,
) -> Result<()> {
    ensure_safe_output_dir(out_dir, cache_dir, replace_dir)?;

    let t0 = Instant::now();
    let adapter = resolve_adapter(device_override, driver_override)?;
    let policy = Rdna2Policy::for_device(adapter.vendor_id, adapter.device_id);
    let policy_fp = policy.policy_fingerprint();
    let refused_targets = probe_refused_target_formats();

    let replace_pack = ShaderReplacePack::load(replace_dir)?;
    let pipelines_dir = cache_dir.join("pipelines");
    let pipeline_index = load_pipeline_index(&pipelines_dir, refused_targets)?;

    let selected_pipelines: Vec<&PipelineRecord> = pipeline_index
        .pipelines
        .iter()
        .filter(|p| selected_for_mode(p, mode))
        .collect();
    let all_jobs: Vec<ShaderJobKey> = collect_shader_jobs(&selected_pipelines).into_iter().collect();
    let jobs: Vec<ShaderJobKey> = match limit {
        Some(n) => all_jobs.into_iter().take(n).collect(),
        None => all_jobs,
    };

    let hw_threads = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4);
    let worker_count = threads.clamp(1, hw_threads.min(MAX_SAFE_THREADS));

    println!("=== AnyX AOT Build ({}) ===", mode.as_str());
    println!(
        "Target GPU        : {} ({:#06x}:{:#06x}, driver {})",
        adapter.adapter_name, adapter.vendor_id, adapter.device_id, adapter.driver_version
    );
    println!("RDNA 2 policy key : {policy_fp}");
    println!("Output directory  : {}", out_dir.display());
    println!(
        "Work scope        : {} pipelines -> {} shader jobs{} on {} worker threads",
        selected_pipelines.len(),
        jobs.len(),
        limit.map_or(String::new(), |n| format!(" (bounded --limit {n})")),
        worker_count
    );

    if dry_run {
        let replaced = jobs
            .iter()
            .filter(|j| !j.quad_masked && replace_pack.dxil_path_for(&j.shader_hash, &j.stage).is_some())
            .count();
        let blobs_dir = pipelines_dir.join("blobs");
        let blobs_note = match pack_blobs {
            PackBlobsMode::None => "disabled (--pack-blobs none)".to_owned(),
            _ if !blobs_dir.is_dir() => format!("skipped ({} not found)", blobs_dir.display()),
            PackBlobsMode::All => format!(
                "all valid VICBLOB1 entries from {}{}",
                blobs_dir.display(),
                blob_limit.map_or(String::new(), |n| format!(" (capped at --blob-limit {n})"))
            ),
            PackBlobsMode::Drawn => format!(
                "drawn/available VICBLOB1 entries from {}{}",
                blobs_dir.display(),
                blob_limit.map_or(String::new(), |n| format!(" (capped at --blob-limit {n})"))
            ),
        };
        println!(
            "Dry run complete  : {} to translate, {} from shader-replace, ~{:.1} MiB estimated Layer A output; Layer B blobs: {}. Zero files written.",
            jobs.len().saturating_sub(replaced),
            replaced,
            (jobs.len() as f64 * 48.0) / 1024.0,
            blobs_note,
        );
        return Ok(());
    }

    let needed_hashes: HashSet<String> = jobs.iter().map(|j| j.shader_hash.clone()).collect();
    let containers = load_shader_containers(&pipelines_dir, Some(&needed_hashes))?;
    let store = AotStore::new(out_dir);

    let next_idx = AtomicUsize::new(0);
    let completed_jobs = AtomicUsize::new(0);
    let total_jobs = jobs.len();
    let results: Mutex<Vec<ShaderJobResult>> = Mutex::new(Vec::with_capacity(jobs.len()));

    println!("ANYX_PROGRESS layer_a 0/{total_jobs} Translating shaders");

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| loop {
                let i = next_idx.fetch_add(1, Ordering::Relaxed);
                if i >= jobs.len() {
                    break;
                }
                let report_progress = || {
                    let done = completed_jobs.fetch_add(1, Ordering::Relaxed) + 1;
                    if done == total_jobs || done % 64 == 0 {
                        println!("ANYX_PROGRESS layer_a {done}/{total_jobs} Translating shaders");
                    }
                };
                let job = &jobs[i];
                let replace_digest = if job.quad_masked {
                    None
                } else {
                    replace_pack
                        .digest_for(&job.shader_hash, &job.stage)
                        .map(str::to_owned)
                };
                let layer_a_key = LayerAKey::derive(&LayerAInput {
                    shader_hash: job.shader_hash.clone(),
                    stage: job.stage.clone(),
                    quad_masked: job.quad_masked,
                    translator_sources_digest: policy.translator_sources_digest.clone(),
                    policy_fingerprint: policy_fp.clone(),
                    replace_shader_sha256: replace_digest.clone(),
                });

                // Incremental hit check: reuse already-verified Layer A entry.
                if let Some(existing) = store.try_load_dxil(&layer_a_key) {
                    let pack_path = store.dxil_entry_path(&layer_a_key);
                    let pack_blake3 = fs::read(&pack_path)
                        .map(|b| blake3::hash(&b).to_hex().to_string())
                        .unwrap_or_default();
                    let entry = LayerAManifestEntry {
                        layer_a_key: layer_a_key.as_str().to_owned(),
                        shader_hash: job.shader_hash.clone(),
                        stage: job.stage.clone(),
                        quad_masked: job.quad_masked,
                        source_kind: existing.meta.source_kind,
                        replace_shader_sha256: replace_digest,
                        rel_file: AotStore::dxil_entry_rel(&layer_a_key),
                        dxil_bytes: existing.dxil.len(),
                        pack_blake3,
                    };
                    results.lock().unwrap().push(ShaderJobResult {
                        job: job.clone(),
                        layer_a_key,
                        entry: Ok(entry),
                        reused: true,
                    });
                    report_progress();
                    continue;
                }

                let outcome = compile_and_store_job(
                    &store,
                    job,
                    &layer_a_key,
                    &containers,
                    &replace_pack,
                    replace_digest,
                );
                results.lock().unwrap().push(ShaderJobResult {
                    job: job.clone(),
                    layer_a_key,
                    entry: outcome,
                    reused: false,
                });
                report_progress();
            });
        }
    });

    let results = results.into_inner().unwrap();
    let mut layer_a_entries: BTreeMap<String, LayerAManifestEntry> = BTreeMap::new();
    let mut job_to_layer_a: BTreeMap<ShaderJobKey, String> = BTreeMap::new();
    let mut failed_shaders = Vec::new();
    let mut translated_count = 0usize;
    let mut replaced_count = 0usize;
    let mut reused_count = 0usize;
    let mut total_dxil_bytes = 0u64;

    for r in results {
        match r.entry {
            Ok(entry) => {
                if r.reused {
                    reused_count += 1;
                } else if entry.source_kind == DxilSourceKind::Replaced {
                    replaced_count += 1;
                } else {
                    translated_count += 1;
                }
                total_dxil_bytes += entry.dxil_bytes as u64;
                job_to_layer_a.insert(r.job, r.layer_a_key.as_str().to_owned());
                layer_a_entries.insert(r.layer_a_key.as_str().to_owned(), entry);
            }
            Err(fail) => {
                failed_shaders.push(fail);
            }
        }
    }
    failed_shaders.sort_by(|a, b| {
        (&a.shader_hash, &a.stage, a.quad_masked).cmp(&(&b.shader_hash, &b.stage, b.quad_masked))
    });

    let layer_a_manifest = LayerAManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        upstream_version: UPSTREAM_VERSION.to_owned(),
        translator_sources_digest: policy.translator_sources_digest.clone(),
        policy_fingerprint: policy_fp.clone(),
        policy: policy.clone(),
        shader_pack_sha256: replace_pack.pack_sha256.clone(),
        shader_pack_matches_v090: replace_pack.matches_v090_pack(),
        entries: layer_a_entries,
        failed_shaders: failed_shaders.clone(),
    };
    let manifest_a_path = store.write_layer_a_manifest(&layer_a_manifest)?;

    // Build Layer B PSO pack index for every selected pipeline whose stages are all ready in Layer A.
    let mut layer_b_entries: BTreeMap<String, LayerBEntry> = BTreeMap::new();
    for p in &selected_pipelines {
        let mut stage_a_keys = Vec::with_capacity(p.stages.len());
        let mut all_present = true;
        for s in &p.stages {
            let job_key = ShaderJobKey {
                shader_hash: s.hash.clone(),
                stage: s.stage.to_owned(),
                quad_masked: p.needs_quad_mask && s.stage == "pixel",
            };
            if let Some(a_key) = job_to_layer_a.get(&job_key) {
                stage_a_keys.push((s.stage.to_owned(), a_key.clone()));
            } else {
                all_present = false;
                break;
            }
        }
        if !all_present {
            continue;
        }
        let b_key = LayerBKey::derive(&LayerBInput {
            pipeline_key: p.key.clone(),
            stage_layer_a_keys: stage_a_keys.clone(),
            mode,
            vendor_id: adapter.vendor_id,
            device_id: adapter.device_id,
            driver_version: adapter.driver_version.clone(),
            state_hash: p.state_hash.clone(),
        });
        layer_b_entries.insert(
            b_key.as_str().to_owned(),
            LayerBEntry {
                layer_b_key: b_key.as_str().to_owned(),
                pipeline_key: p.key.clone(),
                stage_layer_a_keys: stage_a_keys,
                is_compute: p.is_compute,
                is_drawn: p.is_drawn,
                needs_quad_mask: p.needs_quad_mask,
                state_hash: p.state_hash.clone(),
                cached_blob_rel: None,
            },
        );
    }

    // Optionally pack read-only VODKA `pipelines/blobs/` into Layer B `blobs.anyxpso`.
    let pso_dir = store.pso_pack_dir(
        adapter.vendor_id,
        adapter.device_id,
        &adapter.driver_version,
        mode,
    );
    let blobs_src_dir = pipelines_dir.join("blobs");
    let mut blobs_pack_file = None;
    let mut blobs_pack_entries = 0usize;
    let mut blobs_pack_payload_blake3 = None;
    let mut blobs_pack_bytes = 0u64;
    let mut blobs_damaged = 0usize;

    if pack_blobs != PackBlobsMode::None && blobs_src_dir.is_dir() {
        let allowed_filter = if pack_blobs == PackBlobsMode::Drawn {
            let mut mapped = load_anyx_used_blobs(&pipelines_dir);
            let used_count = mapped.len();
            let warm_mapped = load_warm_manifest_drawn_blobs(&pipelines_dir, &pipeline_index.drawn_keys);
            let warm_count = warm_mapped.len();
            mapped.extend(warm_mapped);
            if mapped.is_empty() {
                println!(
                    "Layer B blobs note: no anyx-used-blobs.txt or warm-manifest-v2-*.bin found in {} to filter --pack-blobs drawn; packing all valid blobs instead (play one session first to enable fast drawn-only packing)",
                    pipelines_dir.display()
                );
                None
            } else {
                println!(
                    "Layer B blobs     : fast O(K) filtered mode using {} active blob keys ({} from anyx-used-blobs.txt, {} from warm-manifest)",
                    mapped.len(),
                    used_count,
                    warm_count
                );
                Some(mapped)
            }
        } else {
            None
        };
        let blobs_out_path = pso_dir.join(PSO_BLOBS_FILENAME);
        let t_blobs = Instant::now();
        println!("ANYX_PROGRESS layer_b 0/256 Packing AMD PSO blobs");
        let progress_cb = |done: usize, total: usize, packed: usize| {
            println!("ANYX_PROGRESS layer_b {done}/{total} packed={packed}");
        };
        let (hdr, stats, reused_existing) = if let Some(ref filter) = allowed_filter {
            pack_vodka_blobs_incremental(
                &blobs_src_dir,
                &blobs_out_path,
                adapter.vendor_id,
                adapter.device_id,
                &adapter.driver_version,
                &policy_fp,
                mode.as_str(),
                worker_count,
                blob_limit,
                filter,
                Some(&progress_cb),
            )?
        } else {
            let (hdr, stats) = pack_vodka_blobs_dir_with_progress(
                &blobs_src_dir,
                &blobs_out_path,
                adapter.vendor_id,
                adapter.device_id,
                &adapter.driver_version,
                &policy_fp,
                mode.as_str(),
                worker_count,
                blob_limit,
                None,
                Some(&progress_cb),
            )?;
            (hdr, stats, 0)
        };
        println!(
            "Layer B blobs     : packed {} AMD tokens ({} reused + {} new, {:.2} MiB, {} damaged skipped) into {} in {:.2}s",
            stats.packed_entries,
            reused_existing,
            stats.packed_entries.saturating_sub(reused_existing),
            stats.total_file_bytes as f64 / (1024.0 * 1024.0),
            stats.skipped_damaged,
            blobs_out_path.display(),
            t_blobs.elapsed().as_secs_f64()
        );
        blobs_pack_file = Some(PSO_BLOBS_FILENAME.to_owned());
        blobs_pack_entries = stats.packed_entries;
        blobs_pack_payload_blake3 = Some(hdr.payload_blake3);
        blobs_pack_bytes = stats.total_file_bytes;
        blobs_damaged = stats.skipped_damaged;
    } else if pack_blobs == PackBlobsMode::None {
        // Preserve existing valid blobs.anyxpso metadata on fast DXIL-only rebuilds.
        let existing_blobs = pso_dir.join(PSO_BLOBS_FILENAME);
        if existing_blobs.is_file() {
            if let Ok(reader) = PsoBlobPackReader::open(&existing_blobs, false) {
                if reader.matches_hardware(
                    adapter.vendor_id,
                    adapter.device_id,
                    &adapter.driver_version,
                ) {
                    blobs_pack_file = Some(PSO_BLOBS_FILENAME.to_owned());
                    blobs_pack_entries = reader.len();
                    blobs_pack_payload_blake3 = Some(reader.header().payload_blake3.clone());
                    blobs_pack_bytes = fs::metadata(&existing_blobs).map_or(0, |m| m.len());
                }
            }
        }
    }

    let ready_pipelines = layer_b_entries.len();
    let layer_b_manifest = LayerBManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        mode,
        vendor_id: adapter.vendor_id,
        device_id: adapter.device_id,
        adapter_name: adapter.adapter_name,
        driver_version: adapter.driver_version,
        policy_fingerprint: policy_fp,
        translator_sources_digest: policy.translator_sources_digest,
        shader_pack_sha256: replace_pack.pack_sha256,
        pack_index_blake3: String::new(),
        total_pipelines_indexed: selected_pipelines.len(),
        ready_pipelines,
        blobs_pack_file,
        blobs_pack_entries,
        blobs_pack_payload_blake3,
        entries: layer_b_entries,
    };
    let manifest_b_path = store.write_layer_b_pack(layer_b_manifest)?;

    println!();
    println!("Build complete in {:.2}s:", t0.elapsed().as_secs_f64());
    println!(
        "  Layer A DXIL    : {} ready ({} translated, {} replaced, {} reused), {} failed ({:.2} MiB DXIL)",
        layer_a_manifest.entries.len(),
        translated_count,
        replaced_count,
        reused_count,
        failed_shaders.len(),
        total_dxil_bytes as f64 / (1024.0 * 1024.0)
    );
    println!("  Layer A manifest: {}", manifest_a_path.display());
    println!(
        "  Layer B PSO pack: {} pipelines ready / {} selected in --mode {}, {} packed blobs ({:.2} MiB, {} damaged skipped)",
        ready_pipelines,
        selected_pipelines.len(),
        mode.as_str(),
        blobs_pack_entries,
        blobs_pack_bytes as f64 / (1024.0 * 1024.0),
        blobs_damaged
    );
    println!("  Layer B manifest: {}", manifest_b_path.display());
    Ok(())
}

/// Loads active 16-byte `blobs::name` keys recorded by live gameplay in
/// `<cache>/pipelines/anyx-used-blobs.txt` so `--pack-blobs drawn` can pack
/// only used AMD PSO tokens directly in O(K) without scanning ~900k NTFS files.
fn load_anyx_used_blobs(pipelines_dir: &Path) -> HashSet<[u8; 16]> {
    let mut out = HashSet::new();
    let path = pipelines_dir.join("anyx-used-blobs.txt");
    let Ok(text) = fs::read_to_string(path) else {
        return out;
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(key) = anyx_common::pso_blobs::parse_hex_16(trimmed) {
            out.insert(key);
        }
    }
    out
}

/// Optional helper for `--pack-blobs drawn`: reads any `warm-manifest-v2-*.bin`
/// files in `<cache>/pipelines/` to map `drawn-pipelines.txt` 16-byte keys to
/// their 16-byte `blobs::name` identifiers.
fn load_warm_manifest_drawn_blobs(
    pipelines_dir: &Path,
    drawn_keys: &HashSet<String>,
) -> HashSet<[u8; 16]> {
    let mut drawn_raw = HashSet::with_capacity(drawn_keys.len());
    for k in drawn_keys {
        if let Some(raw) = anyx_common::pso_blobs::parse_hex_16(k) {
            drawn_raw.insert(raw);
        }
    }
    let mut out = HashSet::new();
    let Ok(entries) = fs::read_dir(pipelines_dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        if !s.starts_with("warm-manifest-v2-") || !s.ends_with(".bin") {
            continue;
        }
        let Ok(bytes) = fs::read(entry.path()) else {
            continue;
        };
        // Header: 8-byte VICMAN02 + 32-byte identity; records: 32 bytes each; trailer: 32-byte BLAKE3.
        if bytes.len() < 72 || &bytes[..8] != b"VICMAN02" {
            continue;
        }
        let body_len = bytes.len() - 32;
        if blake3::hash(&bytes[..body_len]).as_bytes() != &bytes[body_len..] {
            continue;
        }
        let records = &bytes[40..body_len];
        if !records.len().is_multiple_of(32) {
            continue;
        }
        for rec in records.chunks_exact(32) {
            let pkey: [u8; 16] = rec[0..16].try_into().unwrap();
            let bname: [u8; 16] = rec[16..32].try_into().unwrap();
            if drawn_raw.contains(&pkey) {
                out.insert(bname);
            }
        }
    }
    out
}

fn compile_and_store_job(
    store: &AotStore,
    job: &ShaderJobKey,
    layer_a_key: &LayerAKey,
    containers: &std::collections::HashMap<String, Vec<u8>>,
    replace_pack: &ShaderReplacePack,
    replace_digest: Option<String>,
) -> Result<LayerAManifestEntry, FailedShaderEntry> {
    let make_err = |msg: String| FailedShaderEntry {
        shader_hash: job.shader_hash.clone(),
        stage: job.stage.clone(),
        quad_masked: job.quad_masked,
        error: msg,
    };

    // Case 1: Active replacement `.dxil` exists for this (hash, stage).
    if !job.quad_masked {
        if let Some(dxil_path) = replace_pack.dxil_path_for(&job.shader_hash, &job.stage) {
            let dxil_bytes = fs::read(dxil_path)
                .map_err(|e| make_err(format!("reading replacement {}: {e}", dxil_path.display())))?;
            let header_digest = validate_dxil_container(&dxil_bytes)
                .map_err(|e| make_err(format!("invalid replacement DXIL: {e}")))?;

            // Optionally extract root binding metadata from the console container if translatable.
            let translated_meta = containers
                .get(&job.shader_hash)
                .and_then(|c| emit::translate(c).ok());
            let meta = DxilArtifactMeta {
                shader_hash: job.shader_hash.clone(),
                stage: job.stage.clone(),
                quad_masked: false,
                source_kind: DxilSourceKind::Replaced,
                replace_shader_sha256: replace_digest.clone(),
                user_data_dwords: translated_meta
                    .as_ref()
                    .map_or(0, emit::HostShader::user_data_dwords),
                root_dwords: translated_meta
                    .as_ref()
                    .map_or(0, emit::HostShader::root_dwords),
                root_cbvs: translated_meta
                    .as_ref()
                    .map_or_else(Vec::new, |h| h.root_cbvs.clone()),
                root_srvs: translated_meta
                    .as_ref()
                    .map_or_else(Vec::new, |h| h.root_srvs.clone()),
                root_uavs: translated_meta
                    .as_ref()
                    .map_or_else(Vec::new, |h| h.root_uavs.clone()),
                static_sampler_count: translated_meta
                    .as_ref()
                    .map_or(0, |h| h.static_samplers.len()),
                dxil_size_bytes: dxil_bytes.len(),
                dxil_header_digest_hex: header_digest,
                host_shader_wire: translated_meta
                    .as_ref()
                    .map(anyx_common::host_shader_codec::encode_bindings),
            };
            let (rel_file, pack_blake3) = store
                .write_dxil(layer_a_key, &dxil_bytes, &meta)
                .map_err(|e| make_err(e.to_string()))?;
            return Ok(LayerAManifestEntry {
                layer_a_key: layer_a_key.as_str().to_owned(),
                shader_hash: job.shader_hash.clone(),
                stage: job.stage.clone(),
                quad_masked: false,
                source_kind: DxilSourceKind::Replaced,
                replace_shader_sha256: replace_digest,
                rel_file,
                dxil_bytes: dxil_bytes.len(),
                pack_blake3,
            });
        }
    }

    // Case 2: Translate VSH5 console shader via vendored `larp-shader` under RDNA 2 policy.
    let Some(container) = containers.get(&job.shader_hash) else {
        return Err(make_err("missing console container in created-shaders.bin".to_owned()));
    };
    let host_shader = if job.quad_masked {
        emit::translate_quad_masked(container)
    } else {
        emit::translate(container)
    }
    .map_err(|e| make_err(e.to_string()))?;

    let header_digest = validate_dxil_container(&host_shader.dxil)
        .map_err(|e| make_err(format!("translated DXIL failed container validation: {e}")))?;

    let host_shader_wire = Some(anyx_common::host_shader_codec::encode_bindings(&host_shader));
    let meta = DxilArtifactMeta {
        shader_hash: job.shader_hash.clone(),
        stage: job.stage.clone(),
        quad_masked: job.quad_masked,
        source_kind: DxilSourceKind::Translated,
        replace_shader_sha256: None,
        user_data_dwords: host_shader.user_data_dwords(),
        root_dwords: host_shader.root_dwords(),
        root_cbvs: host_shader.root_cbvs,
        root_srvs: host_shader.root_srvs,
        root_uavs: host_shader.root_uavs,
        static_sampler_count: host_shader.static_samplers.len(),
        dxil_size_bytes: host_shader.dxil.len(),
        dxil_header_digest_hex: header_digest,
        host_shader_wire,
    };

    let (rel_file, pack_blake3) = store
        .write_dxil(layer_a_key, &host_shader.dxil, &meta)
        .map_err(|e| make_err(e.to_string()))?;

    Ok(LayerAManifestEntry {
        layer_a_key: layer_a_key.as_str().to_owned(),
        shader_hash: job.shader_hash.clone(),
        stage: job.stage.clone(),
        quad_masked: job.quad_masked,
        source_kind: DxilSourceKind::Translated,
        replace_shader_sha256: None,
        rel_file,
        dxil_bytes: host_shader.dxil.len(),
        pack_blake3,
    })
}

fn cmd_verify(out_dir: &Path, replace_dir: Option<&Path>) -> Result<()> {
    let t0 = Instant::now();
    let store = AotStore::new(out_dir);
    let manifest_a = store.read_layer_a_manifest()?;

    if let Some(dir) = replace_dir {
        let live_pack = ShaderReplacePack::load(dir)?;
        if live_pack.pack_sha256 != manifest_a.shader_pack_sha256 {
            bail!(
                "SHADER_PACK_SHA256 mismatch: manifest={} vs live {}={}",
                manifest_a.shader_pack_sha256,
                dir.display(),
                live_pack.pack_sha256
            );
        }
    }

    let mut verified_dxil = 0usize;
    let mut verified_bytes = 0u64;
    for (key_str, entry) in &manifest_a.entries {
        let key = LayerAKey(key_str.clone());
        let path = store.dxil_entry_path(&key);
        let raw_pack = fs::read(&path)
            .with_context(|| format!("missing Layer A file {}", path.display()))?;
        let actual_blake3 = blake3::hash(&raw_pack).to_hex().to_string();
        if actual_blake3 != entry.pack_blake3 {
            bail!(
                "Layer A BLAKE3 mismatch for {}: expected {}, got {}",
                key_str,
                entry.pack_blake3,
                actual_blake3
            );
        }
        let loaded = store
            .try_load_dxil(&key)
            .with_context(|| format!("Layer A container/signature validation failed for {key_str}"))?;
        if loaded.dxil.len() != entry.dxil_bytes {
            bail!(
                "Layer A DXIL size mismatch for {}: manifest={} vs file={}",
                key_str,
                entry.dxil_bytes,
                loaded.dxil.len()
            );
        }
        verified_dxil += 1;
        verified_bytes += raw_pack.len() as u64;
    }

    let pso_packs = store.list_layer_b_packs()?;
    let mut verified_packs = 0usize;
    let mut verified_pipelines = 0usize;
    let mut verified_blobs = 0usize;
    let mut verified_blobs_bytes = 0u64;
    for pack_dir in pso_packs {
        let raw_manifest = fs::read_to_string(pack_dir.join("manifest-pso.json"))?;
        let m: LayerBManifest = serde_json::from_str(&raw_manifest)?;
        let reloaded = store
            .try_load_layer_b_manifest(m.vendor_id, m.device_id, &m.driver_version, m.mode)
            .with_context(|| format!("Layer B pack verification failed for {}", pack_dir.display()))?;
        if reloaded.policy_fingerprint != manifest_a.policy_fingerprint {
            bail!(
                "Layer B pack {} policy fingerprint mismatch ({} vs {})",
                pack_dir.display(),
                reloaded.policy_fingerprint,
                manifest_a.policy_fingerprint
            );
        }
        for (b_key, entry) in &reloaded.entries {
            for (_stage, a_key) in &entry.stage_layer_a_keys {
                if !manifest_a.entries.contains_key(a_key) {
                    bail!(
                        "Layer B entry {b_key} references missing Layer A key {a_key}"
                    );
                }
            }
            verified_pipelines += 1;
        }
        if let Some(ref blobs_name) = reloaded.blobs_pack_file {
            let blobs_path = pack_dir.join(blobs_name);
            let reader = PsoBlobPackReader::open(&blobs_path, true)
                .with_context(|| format!("Layer B blobs pack verification failed for {}", blobs_path.display()))?;
            let hdr = reader.header();
            if !reader.matches_hardware(reloaded.vendor_id, reloaded.device_id, &reloaded.driver_version) {
                bail!(
                    "Layer B blobs.anyxpso hardware/driver mismatch in {}",
                    blobs_path.display()
                );
            }
            if hdr.policy_key != reloaded.policy_fingerprint {
                bail!(
                    "Layer B blobs.anyxpso policy mismatch ({} vs {})",
                    hdr.policy_key,
                    reloaded.policy_fingerprint
                );
            }
            if hdr.entry_count as usize != reloaded.blobs_pack_entries {
                bail!(
                    "Layer B blobs.anyxpso count mismatch ({} vs manifest {})",
                    hdr.entry_count,
                    reloaded.blobs_pack_entries
                );
            }
            if reloaded.blobs_pack_payload_blake3.as_deref() != Some(hdr.payload_blake3.as_str()) {
                bail!("Layer B blobs.anyxpso payload_blake3 does not match manifest-pso.json");
            }
            verified_blobs += reader.len();
            verified_blobs_bytes += fs::metadata(&blobs_path)?.len();
        }
        verified_packs += 1;
    }

    println!("=== AnyX AOT Verify PASSED ({:.2}s) ===", t0.elapsed().as_secs_f64());
    println!("Store root        : {}", out_dir.display());
    println!(
        "SHADER_PACK_SHA256: {} ({})",
        manifest_a.shader_pack_sha256,
        if manifest_a.shader_pack_sha256 == RELEASE_SHADER_PACK_SHA256 {
            "matches v1.1.5-amd.1"
        } else {
            "custom shader-replace pack"
        }
    );
    println!("RDNA 2 policy key : {}", manifest_a.policy_fingerprint);
    println!(
        "Layer A verified  : {} signed DXIL packs ({:.2} MiB, {} recorded failures)",
        verified_dxil,
        verified_bytes as f64 / (1024.0 * 1024.0),
        manifest_a.failed_shaders.len()
    );
    println!(
        "Layer B verified  : {} PSO pack(s), {} pipeline entries, {} packed AMD blobs ({:.2} MiB)",
        verified_packs,
        verified_pipelines,
        verified_blobs,
        verified_blobs_bytes as f64 / (1024.0 * 1024.0)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolation_guard_blocks_read_only_directories() {
        let cache = Path::new(r"G:\VODKA-AMD\cache");
        let replace = Path::new(r"G:\VODKA-AMD\shader-replace");
        assert!(ensure_safe_output_dir(cache, cache, replace).is_err());
        assert!(ensure_safe_output_dir(&cache.join("shaders"), cache, replace).is_err());
        assert!(ensure_safe_output_dir(&cache.join("pipelines"), cache, replace).is_err());
        assert!(ensure_safe_output_dir(replace, cache, replace).is_err());
        assert!(ensure_safe_output_dir(&cache.join("anyx-aot"), cache, replace).is_ok());
        assert!(ensure_safe_output_dir(Path::new(r"G:\AnyX\out\aot"), cache, replace).is_ok());
    }

    #[test]
    fn cli_defaults_to_drawn_mode_and_pack_blobs_all() {
        let cli = Cli::try_parse_from(["anyx-aot", "build", "--dry-run"]).unwrap();
        match cli.command {
            Command::Build {
                mode,
                threads,
                pack_blobs,
                dry_run,
                ..
            } => {
                assert_eq!(AotMode::from(mode), AotMode::Drawn);
                assert_eq!(threads, 4);
                assert_eq!(pack_blobs, PackBlobsMode::All);
                assert!(dry_run);
            }
            _ => panic!("expected build command"),
        }
    }
}
