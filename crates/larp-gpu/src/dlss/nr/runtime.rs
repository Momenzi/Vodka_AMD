//! Local, opt-in model discovery and ownership for both Feature 18 backends.
mod caller;
mod digest;
mod direct;

use super::{Host, Map, OnceLock, succeeded};
use crate::dlss::{self, CreateFeature, DestroyParams, EvaluateFeature, Ngx, ReleaseFeature};
use crate::vendor::Vendor;

include!("runtime/shared.rs");

fn card(vendor: Vendor, wine: bool, name: &str) -> Option<Card> {
    if vendor != Vendor::Nvidia || wine {
        return None;
    }
    architecture(name)
}

fn verify_copy(dir: &Path) -> Result<Option<LocalCopy>, &'static str> {
    let Some(copy) = local_copy(dir)? else {
        return Ok(None);
    };
    let path = dir.join(RUNTIME);
    // Do not expose paths or certificate details in diagnostics.
    crate::streamline::verify_signed_by(&path, SIGNER).map_err(|_| INVALID)?;
    copy.recheck(&path)?;
    Ok(Some(copy))
}

#[derive(Debug, PartialEq, Eq)]
enum Route {
    SignedNgx,
    OpenNrDirect,
    SignedDirect,
}

fn select(
    card: Card,
    signed: bool,
    driver: Option<u32>,
    caps: Capabilities,
) -> Result<Route, &'static str> {
    if driver.is_some_and(|v| v < MIN_DRIVER) || caps.needs_update() {
        return Err(UPDATE);
    }
    if signed && card == Card::Blackwell && caps.init_result.is_some_and(|result| !succeeded(result)) {
        return Err("NGX reported a DLSS 5 initialization error");
    }
    if signed && caps.available == Some(1) {
        return Ok(Route::SignedNgx);
    }
    if signed && card == Card::Blackwell && caps.silent() {
        // The floor was checked above. Unknown driver versions cannot
        // establish that initializing the signed model directly is safe.
        driver.ok_or("Cannot verify NVIDIA driver version for direct mode")?;
        return Ok(Route::SignedDirect);
    }
    if matches!(card, Card::Legacy | Card::Ada) {
        // A missing driver version cannot establish that direct mode is safe.
        driver.ok_or("Cannot verify NVIDIA driver version for openNR")?;
        return Ok(Route::OpenNrDirect);
    }
    Err(if !signed {
        MISSING
    } else {
        "NGX did not offer DLSS 5. Check driver and runtime"
    })
}

#[derive(Debug)]
pub(super) struct Evidence {
    model: String,
    card: Card,
    driver: Option<u32>,
    route: Route,
}

impl Evidence {
    pub(super) fn describe(&self) -> String {
        format!(
            "model={:?} card={:?} driver={:?} route={:?}",
            self.model, self.card, self.driver, self.route
        )
    }

    pub(super) fn blocked(&self) -> bool {
        self.conflict(
            super::DIRECT_LEGACY.load(std::sync::atomic::Ordering::Relaxed),
            crate::streamline::mfg_unlocker_resident(),
            || {
                dlss_fg_count(
                    crate::dlssfg::dlss_wanted_count(),
                    crate::dlssfg::running(),
                    crate::dlssfg::generated_each(),
                )
            },
        )
    }

    fn conflict(&self, allow: bool, resident: bool, generated: impl FnOnce() -> u32) -> bool {
        if self.route != Route::OpenNrDirect || allow || !resident {
            return false;
        }
        // PR #3790 (@HombaGay420): Ada generates one frame natively even
        // with MFG Unlocker resident. Only higher counts need the unlocker.
        match self.card {
            Card::Legacy => generated() > 0,
            Card::Ada => generated() > 1,
            Card::Blackwell => false,
        }
    }
}

// NR runs before the presenter applies a switch. Cover both sides of it.
fn dlss_fg_count(wanted: u32, running: Option<crate::dlssfg::Generator>, active: u32) -> u32 {
    if running == Some(crate::dlssfg::Generator::Dlss) {
        wanted.max(active)
    } else {
        wanted
    }
}

struct Selection {
    evidence: Evidence,
    _signed: Vec<Compatibility>,
    compat: Option<Compatibility>,
    ngx: &'static Ngx,
}

// Mirror dlss::prepare: NGX searches the program folder first, then the
// configured model and extra paths. Pin every copy, even after a match.
fn signed_copies<T>(
    program: &Path,
    model: Option<&str>,
    extra_dirs: &[String],
    mut verify: impl FnMut(&Path) -> Result<Option<T>, &'static str>,
) -> Result<Vec<T>, &'static str> {
    let mut copies = Vec::new();
    for dir in std::iter::once(program)
        .chain(model.map(Path::new))
        .chain(extra_dirs.iter().map(Path::new))
    {
        if let Some(copy) = verify(dir)? {
            copies.push(copy);
        }
    }
    Ok(copies)
}

fn discover(host: &Host) -> Result<Selection, &'static str> {
    let desc = host
        .nr_adapter()
        .ok_or("Cannot identify the selected GPU")?;
    let model = String::from_utf16_lossy(&desc.Description)
        .trim_end_matches('\0')
        .to_owned();
    let card = card(Vendor::from(desc.VendorId), crate::host::on_wine(), &model)
        .ok_or("Requires an eligible NVIDIA RTX GPU on native Windows")?;
    let ngx = crate::dlss::ngx().ok_or(NO_NGX)?;
    let exe = std::env::current_exe().map_err(|_| "Cannot locate the program folder")?;
    let program = exe.parent().ok_or("Cannot locate the program folder")?;
    // An absent signed model can permit compatibility. An invalid signature
    // or redirect anywhere NGX can search always stops both paths.
    let mut copies = signed_copies(
        program,
        ngx.model_dir.as_deref(),
        &ngx.extra_dirs,
        |dir| {
            Ok(verify_copy(dir)?.map(|copy| Compatibility {
                copy,
                path: dir.join(RUNTIME),
            }))
        },
    )?;
    let driver = crate::dlss::driver_version();
    if driver.is_some_and(|v| v < MIN_DRIVER) {
        return Err(UPDATE);
    }
    let caps = Parameters::new(ngx)?.probe();
    tracing::info!(
        ?card,
        ?driver,
        signed_copies = copies.len(),
        available = ?caps.available,
        needs_updated_driver = ?caps.needs_driver,
        feature_init_result = ?caps.init_result.map(|v| format!("{v:#x}")),
        "DLSS neural rendering: NGX capability probe"
    );
    let route = select(card, !copies.is_empty(), driver, caps)?;
    let compat = match route {
        Route::SignedNgx => None,
        Route::OpenNrDirect => Some(compatibility(program)?),
        // Reuse the first verified handle in NGX search order. Every other
        // copy stays pinned too, including across subsequent F10 toggles.
        Route::SignedDirect => Some(copies.remove(0)),
    };
    tracing::info!(?route, ?driver, "DLSS neural rendering: selected runtime");
    Ok(Selection {
        evidence: Evidence {
            model,
            card,
            driver,
            route,
        },
        _signed: copies,
        compat,
        ngx,
    })
}

fn selection(host: &Host) -> Result<&'static Selection, &'static str> {
    // Keep the checked paths pinned for delayed loads and subsequent toggles.
    // The direct device session, in contrast, lives only until fence retirement.
    static CHECK: OnceLock<Result<Selection, &'static str>> = OnceLock::new();
    CHECK
        .get_or_init(|| discover(host))
        .as_ref()
        .map_err(|e| *e)
}

pub(super) fn check(host: &Host) -> Result<&'static Evidence, &'static str> {
    selection(host).map(|s| &s.evidence)
}

impl Backend {
    // A change of FG while arming the marker is a reversible pause.
    pub(super) fn open(host: &Host) -> Result<Option<Self>, String> {
        let selection = selection(host)?;
        let ngx = selection.ngx;
        let signed_ngx = || Self::SignedNgx(Calls {
            create: ngx.create,
            evaluate: ngx.evaluate,
            release: ngx.release,
        });
        match &selection.compat {
            None => Ok(Some(signed_ngx())),
            Some(compat) => {
                if selection.evidence.blocked() {
                    return Ok(None);
                }
                // Selection is cached, but each new session owns a fresh
                // capability map. Honor changes before loading the DLL.
                let caps = Parameters::new(ngx)?;
                let probe = caps.probe();
                let evidence = &selection.evidence;
                if evidence.route == Route::SignedDirect {
                    if select(evidence.card, true, evidence.driver, probe)? == Route::SignedNgx {
                        return Ok(Some(signed_ngx()));
                    }
                } else if probe.needs_update() {
                    return Err(UPDATE.into());
                }
                let (calls, session) = direct::Session::open(compat, &host.device, caps)?;
                Ok(Some(Self::Direct(calls, session)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_index_fallback_only_for_unsupported_file_id_info() {
        // FAT32 / exFAT and filter drivers that lack FileIdInfo.
        for code in [1, 50, 87] {
            assert!(file_id_unsupported(Some(code)), "{code}");
        }
        // Access denied, invalid handle, sharing violation, no code: keep refusing.
        for code in [Some(5), Some(6), Some(32), Some(0), None] {
            assert!(!file_id_unsupported(code), "{code:?}");
        }
    }

    #[test]
    fn a_short_alias_names_the_same_location() {
        // Windows gives its long-named folders an 8.3 alias where the volume
        // has them on. Without one there is nothing to compare.
        let Some(drive) = std::env::var_os("SystemDrive") else { return };
        let root = PathBuf::from(drive).join(r"\");
        let (short, long) = (root.join("PROGRA~1"), root.join("Program Files"));
        if !short.is_dir() || !long.is_dir() {
            return;
        }
        let resolved = resolved_path(&open_component(&long, true).unwrap().unwrap()).unwrap();
        assert!(same_location(&short, &resolved));
        assert!(!same_location(&short.join("Common Files"), &resolved));
        assert!(!same_location(&root.join("Windows"), &resolved));
    }

    #[test]
    fn retired_handles_release_through_their_creator_before_shutdown() {
        use crate::dlss::{LAYOUTS, Params};
        use std::cell::RefCell;
        thread_local! { static EVENTS: RefCell<Vec<(&'static str, usize)>> = const { RefCell::new(Vec::new()) }; }
        fn event(name: &'static str, id: usize) {
            EVENTS.with_borrow_mut(|v| v.push((name, id)));
        }
        struct Owner;
        impl Drop for Owner {
            fn drop(&mut self) {
                event("shutdown", 0);
            }
        }
        unsafe extern "C" fn create(
            _: *mut c_void,
            _: i32,
            _: *mut Params,
            _: *mut *mut c_void,
        ) -> u32 {
            1
        }
        unsafe extern "C" fn eval(
            _: *mut c_void,
            _: *const c_void,
            _: *const Params,
            _: *const c_void,
        ) -> u32 {
            1
        }
        unsafe extern "C" fn signed(handle: *mut c_void) -> u32 {
            event("signed", handle as usize);
            1
        }
        unsafe extern "C" fn direct(handle: *mut c_void) -> u32 {
            event("direct", handle as usize);
            1
        }
        unsafe extern "C" fn destroy(map: *mut Params) -> u32 {
            event("destroy", map as usize);
            1
        }
        let calls = |release| Calls {
            create,
            evaluate: eval,
            release,
        };
        let ngx = Arc::new(Backend::<Owner>::SignedNgx(calls(signed)));
        let compat = Arc::new(Backend::Direct(calls(direct), Owner));
        // Opaque IDs, never dereferenced. The retirement queue owns the
        // last reference to both sessions after the presenter lets go.
        let feature = |session: &Arc<Backend<Owner>>, id: usize| Feature {
            session: session.clone(),
            handle: id,
            params: Parameters {
                map: Map {
                    params: (100 + id) as _,
                    layout: LAYOUTS[0],
                },
                destroy,
            },
        };
        let mut retiring = vec![
            (1, feature(&compat, 1)),
            (2, feature(&ngx, 2)),
            (3, feature(&compat, 3)),
        ];
        drop((ngx, compat));
        EVENTS.with_borrow(|v| assert!(v.is_empty()));
        retiring.retain(|(fence, _)| *fence > 2);
        EVENTS.with_borrow(|v| {
            assert_eq!(
                v,
                &[
                    ("direct", 1),
                    ("destroy", 101),
                    ("signed", 2),
                    ("destroy", 102)
                ]
            )
        });
        drop(retiring);
        EVENTS.with_borrow(|v| {
            assert_eq!(&v[4..], &[("direct", 3), ("destroy", 103), ("shutdown", 0)])
        });
    }

    #[test]
    fn compatibility_rejects_redirected_directory_and_dll() {
        // Exercise both kinds of final component without requiring permission
        // to create reparse points. The system junction test walks a real link.
        assert_eq!(check_component(0x410, true, true), Err(NOT_LOCAL));
        assert_eq!(check_component(0x420, false, false), Err(NOT_LOCAL));
        assert_eq!(check_component(0x10, true, false), Err(NOT_LOCAL));
        assert_eq!(check_component(0x20, false, true), Err(NOT_LOCAL));
        assert_eq!(check_component(0x10, true, true), Ok(()));
        assert_eq!(check_component(0x20, false, false), Ok(()));
    }

    #[test]
    fn dlss_count_covers_both_sides_of_a_presenter_switch() {
        use crate::dlssfg::Generator::{Dlss, Fsr};
        for (wanted, running, active, expected) in [
            (0, None, 0, 0), // Off or XeSS
            (1, None, 0, 1),
            (0, Some(Dlss), 1, 1),
            (1, Some(Dlss), 3, 3),
            (2, Some(Dlss), 1, 2),
            (1, Some(Fsr), 3, 1),
            (0, Some(Fsr), 3, 0),
        ] {
            assert_eq!(dlss_fg_count(wanted, running, active), expected);
        }
    }

    #[test]
    fn direct_conflict_requires_unlocker_generated_dlss_frames() {
        let allow = super::super::direct_override(Some("1"));
        // Off, 2x, 3x and 4x, respectively.
        let ada = [false, false, true, true];
        let legacy = [false, true, true, true];
        for (name, blocked) in [
            ("NVIDIA GeForce RTX 4060 Laptop GPU", ada),
            ("GeForce RTX 4070", ada),
            ("GeForce RTX 4070Ti", ada),
            ("nvidia geforce rtx 4070 Ti SUPER", ada),
            ("NVIDIA GeForce RTX 4080 SUPER", ada),
            ("GeForce RTX 4090D", ada),
            ("RTX 2000 Ada Generation Laptop GPU", ada),
            ("NVIDIA RTX 5000 Ada", ada),
            ("GeForce RTX 2080Ti", legacy),
            ("NVIDIA GeForce RTX 3070", legacy),
            ("RTX A4500", legacy),
            ("GeForce RTX 5090", [false; 4]),
            ("RTX PRO 5000 Blackwell", [false; 4]),
        ] {
            let mut evidence = Evidence {
                model: name.into(),
                card: card(Vendor::Nvidia, false, name).unwrap(),
                driver: Some(MIN_DRIVER),
                route: Route::OpenNrDirect,
            };
            for (count, expected) in (0..=3).zip(blocked) {
                assert_eq!(
                    evidence.conflict(false, true, || count),
                    expected,
                    "{name}, generated={count}"
                );
                // INT8 FG without the unlocker, and the explicit legacy override.
                assert!(!evidence.conflict(false, false, || count));
                assert!(!evidence.conflict(allow, true, || count));
            }
            evidence.route = Route::SignedNgx;
            assert!(!evidence.conflict(false, true, || 3));
        }
    }

    #[test]
    fn unrecognized_names_never_get_the_native_ada_exception() {
        for name in [
            "",
            "Ada",
            "RTX 40",
            "RTX 4000",
            "GeForce RTX 40é",
            "GeForce RTX 4090fake",
            "RTX A4000 Ada",
            "RTX 5000 AdaFake",
            "GeForce RTX 4090\0junk",
            "GeForce RTX 4011",
            "garbage GeForce RTX 4070",
            "GeForce RTX 4070 garbage",
        ] {
            assert_ne!(card(Vendor::Nvidia, false, name), Some(Card::Ada), "{name}");
        }
    }

    #[test]
    fn evidence_describes_the_selected_runtime() {
        let evidence = Evidence {
            model: "RTX A4500".into(),
            card: Card::Legacy,
            driver: Some(MIN_DRIVER),
            route: Route::OpenNrDirect,
        };
        let description = evidence.describe();
        for field in ["RTX A4500", "Legacy", "61088", "OpenNrDirect"] {
            assert!(description.contains(field));
        }
    }

    #[test]
    fn only_native_rtx_candidates_reach_the_ngx_probe() {
        for name in [
            "NVIDIA GeForce RTX 2050 Laptop GPU",
            "GeForce RTX 2080Ti",
            "nvidia geforce rtx 3060",
            "GeForce RTX 3070 Ti Laptop GPU",
            "NVIDIA GeForce RTX 4080 SUPER",
            "NVIDIA GeForce RTX 4090D",
            "NVIDIA GeForce RTX 5090 Laptop GPU",
            "GeForce RTX 5070 Ti",
            "NVIDIA GeForce RTX 5080\0",
        ] {
            assert!(card(Vendor::Nvidia, false, name).is_some());
            assert!(card(Vendor::Nvidia, true, name).is_none());
            assert!(card(Vendor::Amd, false, name).is_none());
            assert!(card(Vendor::Intel, false, name).is_none());
        }
        for name in [
            "NVIDIA GeForce GTX 1080 Ti",
            "GeForce GTX 1660 SUPER",
            "GeForce GTX 2080",
            "GeForce RTX 1090",
            "GeForce RTX 2000",
            "GeForce RTX 6090",
            "GeForce RTX 4090fake",
            "GeForce RTX 5000",
            "GeForce RTX 50900",
            "RTX 5000",
            "RTX 4000 SFF",
            "GeForce RTX 5000 Ada",
            "NVIDIA Quadro RTX 5000",
            "NVIDIA XRTX A4500",
            "RTX A4500fake",
            "RTX A45000",
            "RTX A9999",
            "RTX A4500 Laptop GPU extra",
            "RTX A4500 Blackwell",
            "RTX 5000 SFF Ada Generation",
            "RTX 5000 AdaFake",
            "RTX 5000 Ada GenerationX",
            "RTX 9000 Ada Generation",
            "RTX PRO 6000",
            "RTX PRO 6000 Ada Generation",
            "RTX PRO 6000 BlackwellFake",
            "RTX PRO 6000 Blackwell Server Edition",
            "RTX PRO 6000 Blackwell Workstation Edition Laptop GPU",
            "RTX PRO 60000 Blackwell",
            "RTX PRO 7000 Blackwell",
            "RTX 5000 Blackwell",
            "RTX PRO 5000 72 GB Blackwell",
            "RTX PRO 5000 96GB Blackwell",
            "RTX PRO 4000 72GB Blackwell",
            "",
        ] {
            assert_eq!(card(Vendor::Nvidia, false, name), None, "{name}");
        }
    }

    #[test]
    fn workstation_models_require_native_nvidia_and_identify_the_architecture() {
        let legacy = [
            "RTX A400",
            "RTX A500 Laptop GPU",
            "RTX A1000 6GB Laptop GPU",
            "RTX A2000",
            "RTX A2000 8GB Laptop GPU",
            "RTX A2000 12GB",
            "RTX A3000 12GB Laptop GPU",
            "RTX A4000 Mobile",
            "NVIDIA RTX A4500",
            "  nViDia  rTx\ta4500 Laptop GPU\0\0",
            "RTX A5000",
            "RTX A5500 Mobile GPU",
            "RTX A6000",
        ];
        let ada = [
            "RTX 2000 Ada Generation",
            "RTX 3000 Ada Generation Laptop GPU",
            "RTX 3500 Ada Laptop GPU",
            "NVIDIA RTX 4000 Ada Generation",
            "RTX 4000 SFF Ada Generation",
            "RTX 5000 Ada",
            "RTX 6000 ADA GENERATION",
        ];
        let blackwell = [
            "RTX PRO 500 Blackwell Generation Laptop GPU",
            "RTX PRO 1000 Blackwell Mobile",
            "RTX PRO 2000 Blackwell",
            "RTX PRO 3000 Blackwell Laptop GPU",
            "RTX PRO 4000 Blackwell SFF Edition",
            "RTX PRO 4500 Blackwell",
            " nvidia RTX pro  5000 Blackwell Generation Laptop GPU ",
            "NVIDIA RTX PRO 5000 48GB Blackwell",
            "NVIDIA RTX PRO 5000 72GB Blackwell",
            "NVIDIA RTX PRO 6000 Blackwell Workstation Edition",
            "RTX PRO 6000 Blackwell Max-Q Workstation Edition",
        ];
        for (names, expected) in [
            (&legacy[..], Card::Legacy),
            (&ada[..], Card::Ada),
            (&blackwell[..], Card::Blackwell),
        ] {
            for name in names {
                assert_eq!(card(Vendor::Nvidia, false, name), Some(expected), "{name}");
                assert_eq!(card(Vendor::Nvidia, true, name), None, "{name}");
                assert_eq!(card(Vendor::Amd, false, name), None, "{name}");
                assert_eq!(card(Vendor::Intel, false, name), None, "{name}");
            }
        }
    }

    #[test]
    fn signed_discovery_uses_only_ngx_search_paths_and_checks_every_copy() {
        let program = Path::new(r"F:\program");
        let model = r"F:\custom\models";
        let extra = [String::from(r"F:\latewarp"), String::from(r"F:\streamline")];
        let mut searched = Vec::new();
        let copies = signed_copies(program, None, &[], |dir| {
            searched.push(dir.to_owned());
            Ok((dir == program).then_some(()))
        })
        .unwrap();
        assert_eq!(searched, [program]);
        assert_eq!(copies.len(), 1);
        let ready = Capabilities {
            available: Some(1),
            ..Default::default()
        };
        assert_eq!(
            select(Card::Blackwell, !copies.is_empty(), Some(MIN_DRIVER), ready),
            Ok(Route::SignedNgx)
        );

        let copies =
            signed_copies(program, Some(model), &extra, |dir| Ok(Some(dir.to_owned()))).unwrap();
        assert_eq!(
            copies,
            [
                program,
                Path::new(model),
                Path::new(&extra[0]),
                Path::new(&extra[1])
            ]
        );
        assert_eq!(
            signed_copies(program, Some(model), &extra, |dir| {
                if dir == Path::new(&extra[1]) {
                    Err(INVALID)
                } else {
                    Ok(Some(()))
                }
            }),
            Err(INVALID)
        );
    }

    #[test]
    fn signed_ngx_wins_and_compatibility_is_limited_to_eligible_cards() {
        const UNSUPPORTED: u32 = 0xBAD0_0001;
        let ready = Capabilities {
            available: Some(1),
            ..Default::default()
        };
        for (name, expected) in [
            ("GeForce RTX 2080", Card::Legacy),
            ("GeForce RTX 3070", Card::Legacy),
            ("GeForce RTX 4090", Card::Ada),
            ("GeForce RTX 5090", Card::Blackwell),
            ("NVIDIA RTX A4500", Card::Legacy),
            ("RTX 5000 Ada Generation", Card::Ada),
            (
                "RTX PRO 6000 Blackwell Workstation Edition",
                Card::Blackwell,
            ),
            (
                "RTX PRO 5000 Blackwell Generation Laptop GPU",
                Card::Blackwell,
            ),
        ] {
            let adapter = card(Vendor::Nvidia, false, name).unwrap();
            assert_eq!(adapter, expected, "{name}");
            assert_eq!(
                select(adapter, false, Some(MIN_DRIVER), ready),
                match expected {
                    Card::Blackwell => Err(MISSING),
                    Card::Legacy | Card::Ada => Ok(Route::OpenNrDirect),
                },
                "{name}"
            );
            assert!(select(adapter, false, None, ready).is_err(), "{name}");
            assert_eq!(
                select(adapter, true, Some(61664), ready),
                Ok(Route::SignedNgx)
            );
            let unsupported = Capabilities {
                available: Some(0),
                init_result: Some(UNSUPPORTED),
                ..Default::default()
            };
            // NGX names an init error without reporting availability.
            let init_error = Capabilities {
                init_result: Some(UNSUPPORTED),
                ..Default::default()
            };
            for signed in [false, true] {
                for caps in [Capabilities::default(), unsupported, init_error] {
                    let fallback = select(adapter, signed, Some(61088), caps);
                    match (expected, signed) {
                        // Blackwell runs only the vendor-signed model: through
                        // NGX when offered, directly only when NGX is silent,
                        // never when NGX reports the feature unavailable.
                        (Card::Blackwell, true) if caps.silent() => {
                            assert_eq!(fallback, Ok(Route::SignedDirect), "{name}")
                        }
                        (Card::Blackwell, true) => {
                            assert!(fallback.is_err() && fallback != Err(MISSING), "{name}")
                        }
                        (Card::Blackwell, false) => assert_eq!(fallback, Err(MISSING), "{name}"),
                        (Card::Legacy | Card::Ada, _) => {
                            assert_eq!(fallback, Ok(Route::OpenNrDirect), "{name}")
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn signed_direct_requires_a_known_driver_and_complete_ngx_silence() {
        let choose = |driver, caps| select(Card::Blackwell, true, driver, caps);
        let silent = Capabilities::default();
        assert!(choose(None, silent).is_err());
        assert_eq!(choose(Some(61087), silent), Err(UPDATE));
        assert_eq!(choose(Some(61088), silent), Ok(Route::SignedDirect));
        assert_eq!(select(Card::Blackwell, false, Some(61088), silent), Err(MISSING));
        for available in [None, Some(0), Some(1)] {
            for needs_driver in [None, Some(0), Some(1)] {
                for init_result in [None, Some(0), Some(1), Some(0xBAD0_0001), Some(OUT_OF_DATE)] {
                    let caps = Capabilities { available, needs_driver, init_result };
                    let result = choose(Some(61664), caps);
                    if needs_driver == Some(1) || init_result == Some(OUT_OF_DATE) {
                        assert_eq!(result, Err(UPDATE));
                    } else if init_result == Some(0xBAD0_0001) {
                        assert!(result.is_err());
                    } else if available == Some(1) {
                        assert_eq!(result, Ok(Route::SignedNgx));
                        assert_eq!(choose(None, caps), Ok(Route::SignedNgx));
                    } else if available.is_none() && needs_driver.is_none() && init_result.is_none() {
                        assert_eq!(result, Ok(Route::SignedDirect));
                    } else {
                        assert!(result.is_err(), "{caps:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn invalid_signed_model_stops_discovery_even_with_a_silent_driver() {
        let root = std::env::temp_dir().join(format!("larp-nr-invalid-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let dll = root.join(RUNTIME);
        std::fs::write(&dll, b"not a signed model").unwrap();
        let result = signed_copies(&root, None, &[], verify_copy);
        std::fs::remove_file(dll).unwrap();
        std::fs::remove_dir(root).unwrap();
        assert!(matches!(result, Err(INVALID)));
    }

    #[test]
    fn old_drivers_never_reach_either_backend() {
        for adapter in [Card::Legacy, Card::Ada, Card::Blackwell] {
            for signed in [false, true] {
                for available in [Some(1), Some(0), None] {
                    let caps = Capabilities {
                        available,
                        ..Default::default()
                    };
                    for version in [57688, 61087] {
                        assert_eq!(select(adapter, signed, Some(version), caps), Err(UPDATE));
                    }
                    for driver in [None, Some(62147)] {
                        assert_eq!(
                            select(
                                adapter,
                                signed,
                                driver,
                                Capabilities {
                                    needs_driver: Some(1),
                                    ..caps
                                }
                            ),
                            Err(UPDATE)
                        );
                        assert_eq!(
                            select(
                                adapter,
                                signed,
                                driver,
                                Capabilities {
                                    init_result: Some(OUT_OF_DATE),
                                    ..caps
                                }
                            ),
                            Err(UPDATE)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn missing_or_tampered_compatibility_gives_f10_guidance() {
        let root = std::env::temp_dir().join(format!("larp-nr-compat-{}", std::process::id()));
        let compat = root.join("dlss-nr-compat");
        std::fs::create_dir_all(&compat).unwrap();
        assert!(matches!(compatibility(&root), Err(MISSING)));
        let dll = compat.join(RUNTIME);
        std::fs::write(&dll, b"not an allowlisted runtime").unwrap();
        // A compatibility copy next to a relocated model is never a
        // candidate for a program installed in a different directory.
        let program = root.join("bin");
        std::fs::create_dir(&program).unwrap();
        assert!(matches!(compatibility(&program), Err(MISSING)));
        std::fs::remove_dir(program).unwrap();
        assert!(matches!(compatibility(&root), Err(BAD_HASH)));
        for why in [MISSING, BAD_HASH] {
            let status = super::super::failure_status(why);
            assert!(status.contains("Get Runtimes") && status.len() <= 74);
        }
        std::fs::remove_file(dll).unwrap();
        std::fs::remove_dir(compat).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn reject_nonlocal_folders() {
        assert!(!local(Path::new(r"\\server\share")));
        assert!(!local(Path::new("relative")));
        assert!(!local(Path::new(r"F:\models\..\other")));
    }

    #[test]
    fn model_walk_rejects_redirected_paths() {
        let exe = std::env::current_exe().unwrap();
        let opened = open_component(&exe, false).unwrap().unwrap();
        let resolved = resolved_path(&opened).unwrap();
        assert!(same_location(&exe, &resolved));
        assert!(!same_location(&exe.with_file_name(RUNTIME), &resolved));
        assert!(!same_location(
            &exe,
            Path::new(r"\\?\UNC\server\share\nvngx_dlssnr.dll")
        ));
        // Windows normally supplies this compatibility junction. Exercise
        // it read-only, including systems denying directory listing on it.
        if let Some(drive) = std::env::var_os("SystemDrive") {
            let link = PathBuf::from(drive).join(r"\Users\All Users");
            if std::fs::symlink_metadata(&link).is_ok_and(|m| m.file_attributes() & 0x400 != 0) {
                assert!(local_copy(&link.join("missing-nr-child")).is_err());
                assert!(compatibility(&link).is_err());
            }
        }
    }

    #[test]
    fn model_pins_reject_a_file_as_a_directory_at_open_and_recheck() {
        let exe = std::env::current_exe().unwrap();
        assert!(matches!(open_component(&exe, true), Err(NOT_LOCAL)));

        // Supply a wrong-type handle after a valid one to exercise the second
        // check without racing a filesystem change or requiring symlink rights.
        let parent = open_component(exe.parent().unwrap(), true)
            .unwrap()
            .unwrap();
        let wrong = File::open(&exe).unwrap();
        assert!(matches!(
            open_pinned_model(&exe, &[parent, wrong]),
            Err(NOT_LOCAL)
        ));
    }

    #[test]
    fn pinned_directory_allows_bindings_replacement_but_keeps_the_model_read_only() {
        let root = std::env::temp_dir().join(format!("larp-nr-bindings-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let model = root.join(RUNTIME);
        let bindings = root.join("bindings.ini");
        let tmp = root.join("bindings.ini.new");
        std::fs::write(&model, b"test model").unwrap();
        std::fs::write(&bindings, b"old").unwrap();

        let parent = open_component(&root, true).unwrap().unwrap();
        let file = open_pinned_model(&model, std::slice::from_ref(&parent))
            .unwrap()
            .unwrap();
        // Match the F10 save path: replace the old file while NR still holds both handles.
        std::fs::write(&tmp, b"new").unwrap();
        std::fs::rename(&tmp, &bindings).unwrap();
        assert_eq!(std::fs::read(&bindings).unwrap(), b"new");
        assert!(OpenOptions::new().write(true).open(&model).is_err());
        assert!(std::fs::rename(&model, root.join("moved.dll")).is_err());
        drop(file);
        assert!(std::fs::rename(&root, root.with_extension("moved")).is_err());

        drop(parent);
        std::fs::remove_file(bindings).unwrap();
        std::fs::remove_file(model).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn ordinary_local_model_is_pinned_and_still_requires_a_signature() {
        let root = std::env::temp_dir().join(format!("larp-nr-path-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join(RUNTIME);
        std::fs::write(&path, b"unsigned model").unwrap();
        let direct = local_copy(&root).unwrap().unwrap();
        assert_eq!(
            file_id(&direct.model).unwrap(),
            file_id(&File::open(&path).unwrap()).unwrap()
        );
        let other = root.join("other.dll");
        std::fs::write(&other, b"unsigned model").unwrap();
        assert_eq!(direct.recheck(&other), Err(UNVERIFIED));
        std::fs::remove_file(other).unwrap();
        assert!(std::fs::rename(&root, root.with_extension("moved")).is_err());
        assert!(matches!(verify_copy(&root), Err(INVALID)));
        drop(direct);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn unsigned_executable_is_rejected_offline() {
        let unsigned = std::env::current_exe().unwrap();
        assert!(crate::streamline::verify_signed_by(&unsigned, SIGNER).is_err());
    }
}
