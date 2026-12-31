//! What the first minute in the world draws, made while the game loads on a
//! start whose driver cache is empty.
//!
//! With little RAM free a start passes over most of the pipelines drawn in
//! earlier runs: their blobs are on disk, and making one from its blob is
//! quick as long as the driver has it in a cache of its own. NVIDIA keeps that
//! cache by program, so it is empty in a new folder (every update) and after a
//! new driver. The world's first picture then waited 16 s for some 300
//! pipelines to be compiled (RTX 3060 Ti, 16 GB). On such a start they are made
//! with the others, before the world, and released again: no RAM is kept.
//!
//! Each run writes its list for the next. A cache folder without one takes
//! that of the build: two streets, one by day and one by night.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// This program and driver on the first line, then a pipeline's key a line.
const FILE: &str = "entry-pipelines.txt";
/// How long after the world's first picture they are taken down.
const FIRST: Duration = Duration::from_secs(60);
/// The build's own list, behind an empty line for the owner it has not.
const BUILT_IN: &str = concat!("\n", include_str!("entry.txt"));
/// A list is no longer than this: past it a start would wait for more than it
/// spares.
const MOST: usize = 1400;

/// What this run has drawn, in order, until the list is written.
static DRAWN: Mutex<Option<Vec<String>>> = Mutex::new(Some(Vec::new()));

fn path() -> Option<PathBuf> {
    super::blobs::dir().map(|dir| dir.join(FILE))
}

/// The program and the driver a cache is of.
fn owner() -> String {
    let program = std::env::current_exe().unwrap_or_default();
    let driver = crate::dlss::driver_version().unwrap_or(0);
    named(&program.to_string_lossy(), driver)
}

fn named(program: &str, driver: u32) -> String {
    let of = format!("{}|{driver}", program.to_lowercase());
    format!("cache {}", &blake3::hash(of.as_bytes()).to_hex()[..32])
}

/// The keys to make before the world: none where `owner` wrote the list.
fn read(list: &str, owner: &str) -> HashSet<String> {
    let mut lines = list.lines().map(str::trim);
    if lines.next() == Some(owner) {
        return HashSet::new();
    }
    lines
        .filter(|key| key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()))
        .take(MOST)
        .map(str::to_owned)
        .collect()
}

/// Those to make before the world: none where the driver knows this program.
fn first_ones() -> &'static HashSet<String> {
    static KEYS: OnceLock<HashSet<String>> = OnceLock::new();
    KEYS.get_or_init(|| {
        let Some(path) = path().filter(|_| crate::full_pt::enabled()) else { return HashSet::new() };
        let list = std::fs::read_to_string(path).ok();
        let keys = read(list.as_deref().unwrap_or(BUILT_IN), &owner());
        if !keys.is_empty() {
            tracing::info!(pipelines = keys.len(), "pipelines: made before the world, the driver's cache is new");
        }
        keys
    })
}

/// Whether the pipeline with `key` is to be made before the world, though its
/// blob is on disk.
pub(crate) fn awaited(key: &str) -> bool {
    first_ones().contains(key)
}

/// Whether the pipeline with `key` can wait until the first ones are made.
pub(crate) fn later(key: &str) -> bool {
    !first_ones().is_empty() && !awaited(key)
}

/// A draw asked for the graphics pipeline with `key`, for the first time in
/// this run.
pub(crate) fn drew(key: &str) {
    if !crate::full_pt::enabled() {
        return;
    }
    if let Some(drawn) = DRAWN.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
        && drawn.len() < MOST
    {
        drawn.push(key.to_owned());
    }
}

/// The world's first picture: a minute from now the list is written.
pub(crate) fn world() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let write = || {
            std::thread::sleep(FIRST);
            let Some(path) = path() else { return };
            let Some(drawn) = DRAWN.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
            let count = drawn.len();
            let list = std::iter::once(owner()).chain(drawn).collect::<Vec<_>>().join("\n");
            // Whole or not at all: a torn list would pass for this program's.
            let fresh = path.with_extension("new");
            match std::fs::write(&fresh, list).and_then(|()| std::fs::rename(&fresh, &path)) {
                Ok(()) => tracing::info!(count, "pipelines: the world's first ones listed"),
                Err(e) => tracing::warn!(error = %e, "pipelines: the world's first ones not listed"),
            }
        };
        if let Err(e) = std::thread::Builder::new().name("pt-entry".into()).spawn(write) {
            tracing::warn!(error = %e, "pipelines: no thread to list the world's first ones");
        }
    });
}

#[test]
fn a_list_counts_only_for_another_program_or_driver() {
    let (a, b) = ("0123456789abcdef0123456789abcdef", "fedcba9876543210fedcba9876543210");
    let here = named("C:\\New\\vodka.exe", 62101);
    let list = |owner: &str| format!("{owner}\r\n{a}\r\nnot a key\n{b}");
    assert!(read(&list(&here), &here).is_empty());
    assert_eq!(here, named("c:\\new\\VODKA.exe", 62101));
    for other in [named("C:\\Old\\vodka.exe", 62101), named("C:\\New\\vodka.exe", 59144)] {
        assert_eq!(read(&list(&other), &here), HashSet::from([a.to_owned(), b.to_owned()]));
    }
    assert!(read("", &here).is_empty());
    assert_eq!(read(BUILT_IN, &here).len(), include_str!("entry.txt").lines().count());
    let long = std::iter::once(String::new()).chain((0..MOST + 9).map(|n| format!("{n:032x}")));
    assert_eq!(read(&long.collect::<Vec<_>>().join("\n"), &here).len(), MOST);
}
