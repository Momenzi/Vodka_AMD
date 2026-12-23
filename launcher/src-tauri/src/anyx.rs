use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::config::Config;

pub const ANYX_DIR_NAME: &str = "anyx-aot";
const ANYX_EXE_NAME: &str = if cfg!(windows) {
    "anyx-aot.exe"
} else {
    "anyx-aot"
};

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnyxStatus {
    pub exe_found: bool,
    pub exe_path: String,
    pub out_dir: String,
    /// `"ssd"`, `"hdd"`, or `"unknown"` for the drive holding `cache_dir`.
    pub storage_kind: String,
    pub source_cache_ready: bool,
    pub source_blobs_ready: bool,
    pub layer_a_ready: bool,
    pub layer_a_shaders: usize,
    pub layer_a_bytes: u64,
    pub layer_a_policy: String,
    pub layer_b_ready: bool,
    pub layer_b_blobs: u64,
    pub layer_b_bytes: u64,
    pub layer_b_driver: String,
    pub layer_b_mode: String,
    pub layer_b_driver_matches: bool,
    pub live_driver: String,
    pub busy: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnyxProgress {
    pub active: bool,
    pub stage: String,
    pub done: Option<u64>,
    pub total: Option<u64>,
    pub message: String,
    pub failed: bool,
    pub cancelled: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnyxBuildRequest {
    pub mode: String,
    pub pack_blobs: String,
}

#[derive(Default)]
pub struct Controller {
    active: AtomicBool,
    cancelled: AtomicBool,
    child_pid: Mutex<Option<u32>>,
}

impl Controller {
    pub fn busy(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(pid) = *self.child_pid.lock().unwrap_or_else(|e| e.into_inner()) {
            kill_pid(pid);
        }
    }

    fn try_acquire(self: &Arc<Self>) -> Result<RunGuard> {
        ensure!(
            !self.active.swap(true, Ordering::AcqRel),
            "An AnyX AOT operation is already running."
        );
        self.cancelled.store(false, Ordering::Release);
        *self.child_pid.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(RunGuard(Arc::clone(self)))
    }
}

struct RunGuard(Arc<Controller>);

impl Drop for RunGuard {
    fn drop(&mut self) {
        *self.0.child_pid.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.0.active.store(false, Ordering::Release);
    }
}

pub fn aot_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join(ANYX_DIR_NAME)
}

pub fn resolve_anyx_exe(config: &Config) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(parent) = config.paths.larp_exe.parent() {
        if !parent.as_os_str().is_empty() {
            candidates.push(parent.join(ANYX_EXE_NAME));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join(ANYX_EXE_NAME));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn resolve_replace_dir(config: &Config) -> Option<PathBuf> {
    if !config.paths.shader_replace.as_os_str().is_empty() && config.paths.shader_replace.is_dir() {
        return Some(config.paths.shader_replace.clone());
    }
    if let Ok(root) = crate::process::runtime_dir(&config.paths.larp_exe) {
        if let Some(dir) = crate::pcsetup::resolve_shader_replace_dir(config, &root) {
            return Some(dir);
        }
        let bundled = root.join("shader-replace");
        if bundled.is_dir() {
            return Some(bundled);
        }
    }
    None
}

#[derive(Deserialize)]
struct ManifestAProbe {
    policy_fingerprint: String,
    entries: std::collections::HashMap<String, ManifestAEntryProbe>,
}

#[derive(Deserialize)]
struct ManifestAEntryProbe {
    dxil_bytes: usize,
}

#[derive(Deserialize)]
struct ManifestBProbe {
    mode: String,
    driver_version: String,
    #[serde(default)]
    blobs_pack_file: Option<String>,
    #[serde(default)]
    blobs_pack_entries: u64,
    #[serde(default)]
    blobs_pack_bytes: u64,
}

pub fn inspect_status(config: &Config, controller: &Controller) -> AnyxStatus {
    let hw = crate::hardware::detect();
    let live_driver = hw.driver_version.unwrap_or_default();
    let exe = resolve_anyx_exe(config);
    let cache_dir = &config.paths.cache_dir;
    let out = aot_dir(cache_dir);
    let storage_kind = if cache_dir.as_os_str().is_empty() {
        "unknown".to_owned()
    } else {
        detect_storage_kind(cache_dir).to_owned()
    };
    let pipelines_dir = cache_dir.join("pipelines");
    let source_cache_ready = pipelines_dir.is_dir();
    let source_blobs_ready = pipelines_dir.join("blobs").is_dir();

    let mut status = AnyxStatus {
        exe_found: exe.is_some(),
        exe_path: exe
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
        out_dir: if cache_dir.as_os_str().is_empty() {
            String::new()
        } else {
            out.display().to_string()
        },
        storage_kind,
        source_cache_ready,
        source_blobs_ready,
        live_driver: live_driver.clone(),
        busy: controller.busy(),
        ..Default::default()
    };

    // Inspect Layer A manifest if present.
    let manifest_a_path = out.join("aot_dxil").join("manifest-dxil.json");
    if let Ok(raw) = fs::read_to_string(&manifest_a_path) {
        if let Ok(m) = serde_json::from_str::<ManifestAProbe>(&raw) {
            status.layer_a_ready = !m.entries.is_empty();
            status.layer_a_shaders = m.entries.len();
            status.layer_a_bytes = m.entries.values().map(|e| e.dxil_bytes as u64).sum();
            status.layer_a_policy = m.policy_fingerprint;
        }
    }

    // Inspect Layer B packs (prefer one matching live driver, otherwise newest/largest).
    let pso_root = out.join("aot_pso");
    if let Ok(entries) = fs::read_dir(&pso_root) {
        let mut best: Option<(bool, ManifestBProbe, u64)> = None;
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let mf_path = entry.path().join("manifest-pso.json");
            let Ok(raw) = fs::read_to_string(&mf_path) else {
                continue;
            };
            let Ok(m) = serde_json::from_str::<ManifestBProbe>(&raw) else {
                continue;
            };
            let blobs_file = m
                .blobs_pack_file
                .as_deref()
                .map(|f| entry.path().join(f))
                .filter(|p| p.is_file());
            let Some(blobs_path) = blobs_file else {
                continue;
            };
            let actual_bytes = fs::metadata(&blobs_path)
                .map(|meta| meta.len())
                .unwrap_or(m.blobs_pack_bytes);
            let matches = !live_driver.is_empty() && m.driver_version == live_driver;
            let replace = match &best {
                None => true,
                Some((prev_match, prev_m, _)) => {
                    (matches && !*prev_match)
                        || (matches == *prev_match && m.blobs_pack_entries > prev_m.blobs_pack_entries)
                }
            };
            if replace {
                best = Some((matches, m, actual_bytes));
            }
        }
        if let Some((matches, m, bytes)) = best {
            status.layer_b_ready = m.blobs_pack_entries > 0;
            status.layer_b_blobs = m.blobs_pack_entries;
            status.layer_b_bytes = bytes;
            status.layer_b_driver = m.driver_version;
            status.layer_b_mode = m.mode;
            status.layer_b_driver_matches = matches;
        }
    }

    status
}

pub fn parse_progress_line(line: &str) -> Option<(String, u64, u64, String)> {
    let rest = line.strip_prefix("ANYX_PROGRESS ")?;
    let mut parts = rest.splitn(3, ' ');
    let stage = parts.next()?.trim().to_owned();
    let ratio = parts.next()?.trim();
    let detail = parts.next().unwrap_or("").trim().to_owned();
    let (done_s, total_s) = ratio.split_once('/')?;
    let done = done_s.parse::<u64>().ok()?;
    let total = total_s.parse::<u64>().ok()?;
    Some((stage, done, total, detail))
}

fn emit_progress(app: &AppHandle, progress: AnyxProgress) {
    let _ = app.emit("anyx-progress", progress);
}

fn emit_log(app: &AppHandle, text: String) {
    let batch = [crate::process::Line {
        source: "anyx",
        text,
    }];
    let _ = app.emit("process-log", batch);
}

fn spawn_hidden(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub fn start_build(
    app: AppHandle,
    controller: Arc<Controller>,
    config: Config,
    request: AnyxBuildRequest,
) -> Result<()> {
    let mode = match request.mode.as_str() {
        "full" => "full",
        _ => "drawn",
    };
    let pack_blobs = match request.pack_blobs.as_str() {
        "none" => "none",
        "drawn" => "drawn",
        _ => "all",
    };
    let exe = resolve_anyx_exe(&config).context(
        "anyx-aot.exe was not found next to vodka.exe. Make sure the complete Vodka_AMD release is installed.",
    )?;
    ensure!(
        !config.paths.cache_dir.as_os_str().is_empty(),
        "Configure the Shader Cache Directory before building an AnyX AOT pack."
    );
    ensure!(
        config.paths.cache_dir.join("pipelines").is_dir(),
        "No VODKA pipeline cache found yet. Run Prepare Shaders or play the game briefly first so cache/pipelines exists."
    );
    let replace_dir = resolve_replace_dir(&config).context(
        "shader-replace folder not found. Select a valid VODKA core or Shader Replacements Folder first.",
    )?;
    let out_dir = aot_dir(&config.paths.cache_dir);
    let guard = controller.try_acquire()?;
    let threads = thread::available_parallelism()
        .map(|n| (n.get() / 2).clamp(2, 8))
        .unwrap_or(4);

    let mut cmd = spawn_hidden(&exe);
    cmd.args(["build", "--cache-dir"])
        .arg(&config.paths.cache_dir)
        .arg("--replace-dir")
        .arg(&replace_dir)
        .arg("--out")
        .arg(&out_dir)
        .args([
            "--mode",
            mode,
            "--pack-blobs",
            pack_blobs,
            "--threads",
            &threads.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    emit_progress(
        &app,
        AnyxProgress {
            active: true,
            stage: "starting".into(),
            done: None,
            total: None,
            message: format!("Starting AnyX AOT build ({mode}, blobs: {pack_blobs})…"),
            failed: false,
            cancelled: false,
        },
    );
    emit_log(
        &app,
        format!(
            "[anyx-aot] build --mode {mode} --pack-blobs {pack_blobs} --threads {threads} --out {}",
            out_dir.display()
        ),
    );

    let mut child = cmd
        .spawn()
        .with_context(|| format!("Failed to start {}", exe.display()))?;
    *controller.child_pid.lock().unwrap_or_else(|e| e.into_inner()) = Some(child.id());

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let app_err = app.clone();

    thread::spawn(move || {
        let _guard = guard;
        let stderr_handle = stderr.map(|err| {
            thread::spawn(move || {
                let mut last_err = String::new();
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    if !line.trim().is_empty() {
                        last_err = line.clone();
                        emit_log(&app_err, format!("[anyx-aot] {line}"));
                    }
                }
                last_err
            })
        });

        let mut last_summary = String::new();
        if let Some(out) = stdout {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if let Some((stage, done, total, detail)) = parse_progress_line(&line) {
                    let message = match stage.as_str() {
                        "layer_a" => format!("Layer A: Translating DXIL shaders ({done} / {total})"),
                        "layer_b" => {
                            if detail.is_empty() {
                                format!("Layer B: Packing AMD PSO blobs ({done} / {total} buckets)")
                            } else {
                                format!("Layer B: Packing AMD PSO blobs ({done} / {total} buckets, {detail})")
                            }
                        }
                        _ => detail,
                    };
                    emit_progress(
                        &app,
                        AnyxProgress {
                            active: true,
                            stage,
                            done: Some(done),
                            total: Some(total),
                            message,
                            failed: false,
                            cancelled: false,
                        },
                    );
                } else if !line.trim().is_empty() {
                    if line.starts_with("Build complete") || line.starts_with("Layer B blobs") {
                        last_summary = line.clone();
                    }
                    emit_log(&app, format!("[anyx-aot] {line}"));
                }
            }
        }

        let status = child.wait();
        let last_err = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let cancelled = controller.cancelled.load(Ordering::Acquire);

        if cancelled {
            emit_progress(
                &app,
                AnyxProgress {
                    active: false,
                    stage: "cancelled".into(),
                    done: None,
                    total: None,
                    message: "AnyX AOT build canceled.".into(),
                    failed: false,
                    cancelled: true,
                },
            );
            return;
        }

        match status {
            Ok(exit) if exit.success() => {
                emit_progress(
                    &app,
                    AnyxProgress {
                        active: false,
                        stage: "done".into(),
                        done: Some(100),
                        total: Some(100),
                        message: if last_summary.is_empty() {
                            "AnyX AOT pack built successfully.".into()
                        } else {
                            last_summary
                        },
                        failed: false,
                        cancelled: false,
                    },
                );
            }
            Ok(exit) => {
                let code = exit.code().unwrap_or(-1);
                let msg = if last_err.is_empty() {
                    format!("AnyX AOT build failed (exit code {code}). Check Logs for details.")
                } else {
                    format!("AnyX AOT build failed: {last_err}")
                };
                emit_progress(
                    &app,
                    AnyxProgress {
                        active: false,
                        stage: "error".into(),
                        done: None,
                        total: None,
                        message: msg,
                        failed: true,
                        cancelled: false,
                    },
                );
            }
            Err(e) => {
                emit_progress(
                    &app,
                    AnyxProgress {
                        active: false,
                        stage: "error".into(),
                        done: None,
                        total: None,
                        message: format!("AnyX AOT build failed: {e}"),
                        failed: true,
                        cancelled: false,
                    },
                );
            }
        }
    });

    Ok(())
}

pub fn run_verify(app: &AppHandle, controller: &Arc<Controller>, config: &Config) -> Result<String> {
    let exe = resolve_anyx_exe(config).context(
        "anyx-aot.exe was not found next to vodka.exe.",
    )?;
    let replace_dir = resolve_replace_dir(config).context(
        "shader-replace folder not found.",
    )?;
    let out_dir = aot_dir(&config.paths.cache_dir);
    ensure!(
        out_dir.is_dir(),
        "No AnyX AOT pack found at {}. Build one first.",
        out_dir.display()
    );
    let _guard = controller.try_acquire()?;
    let output = spawn_hidden(&exe)
        .args(["verify", "--out"])
        .arg(&out_dir)
        .arg("--replace-dir")
        .arg(&replace_dir)
        .output()
        .with_context(|| format!("Failed to run {}", exe.display()))?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    for line in stdout.lines().chain(stderr.lines()) {
        if !line.trim().is_empty() {
            emit_log(app, format!("[anyx-aot] {line}"));
        }
    }
    if !output.status.success() {
        bail!(
            "{}",
            if !stderr.is_empty() {
                stderr
            } else if !stdout.is_empty() {
                stdout
            } else {
                "AnyX AOT verification failed.".to_owned()
            }
        );
    }
    let summary = stdout
        .lines()
        .next()
        .unwrap_or("AnyX AOT Verify PASSED")
        .to_owned();
    Ok(summary)
}

pub fn clear_pack(controller: &Arc<Controller>, config: &Config) -> Result<()> {
    let _guard = controller.try_acquire()?;
    ensure!(
        !config.paths.cache_dir.as_os_str().is_empty(),
        "Shader Cache Directory is not configured."
    );
    let out_dir = aot_dir(&config.paths.cache_dir);
    ensure!(
        out_dir.file_name().and_then(|s| s.to_str()) == Some(ANYX_DIR_NAME),
        "Refusing to delete unexpected AnyX directory path."
    );
    if out_dir.exists() {
        fs::remove_dir_all(&out_dir)
            .with_context(|| format!("Failed to remove {}", out_dir.display()))?;
    }
    Ok(())
}

#[cfg(windows)]
fn kill_pid(pid: u32) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(windows))]
fn kill_pid(_pid: u32) {}

/// Probes whether the volume holding `path` incurs a seek penalty (HDD vs SSD)
/// via Windows `IOCTL_STORAGE_QUERY_PROPERTY` (`StorageDeviceSeekPenaltyProperty`).
#[cfg(windows)]
pub fn detect_storage_kind(path: &Path) -> &'static str {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{
        DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
        STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty,
    };
    use windows::core::PCWSTR;

    let Some(drive) = extract_windows_drive(path) else {
        return "unknown";
    };
    let vol_path = format!(r"\\.\{drive}:");
    let wide: Vec<u16> = OsStr::new(&vol_path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: valid null-terminated UTF-16 device path; handle closed immediately below.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
    };
    let Ok(handle) = handle else {
        return "unknown";
    };
    if handle == INVALID_HANDLE_VALUE {
        return "unknown";
    }
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut desc = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut returned: u32 = 0;
    // SAFETY: valid open volume handle and properly sized input/output structs.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw const query).cast()),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some((&raw mut desc).cast()),
            std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            Some(&raw mut returned),
            None,
        )
    };
    unsafe {
        let _ = CloseHandle(handle);
    }
    if ok.is_ok() && returned as usize >= std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() {
        if desc.IncursSeekPenalty {
            "hdd"
        } else {
            "ssd"
        }
    } else {
        "unknown"
    }
}

#[cfg(not(windows))]
pub fn detect_storage_kind(_path: &Path) -> &'static str {
    "unknown"
}

fn extract_windows_drive(path: &Path) -> Option<char> {
    let s = path.to_string_lossy();
    let trimmed = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let mut chars = trimmed.chars();
    let letter = chars.next()?;
    let colon = chars.next()?;
    if letter.is_ascii_alphabetic() && colon == ':' {
        Some(letter.to_ascii_uppercase())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_structured_anyx_progress_lines() {
        assert_eq!(
            parse_progress_line("ANYX_PROGRESS layer_a 128/9835 Translating shaders"),
            Some((
                "layer_a".to_owned(),
                128,
                9835,
                "Translating shaders".to_owned()
            ))
        );
        assert_eq!(
            parse_progress_line("ANYX_PROGRESS layer_b 64/256 packed=210000"),
            Some(("layer_b".to_owned(), 64, 256, "packed=210000".to_owned()))
        );
        assert_eq!(parse_progress_line("Build complete in 10.0s"), None);
    }

    #[test]
    fn extracts_drive_letter_from_standard_and_extended_paths() {
        assert_eq!(extract_windows_drive(Path::new(r"G:\VODKA-AMD\cache")), Some('G'));
        assert_eq!(extract_windows_drive(Path::new(r"\\?\c:\cache")), Some('C'));
        assert_eq!(extract_windows_drive(Path::new(r"\\server\share\cache")), None);
    }
}
