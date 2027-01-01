<p align="center">
  <img src="docs/screenshots/vodka-amd-banner.jpg" alt="VODKA_AMD - GPU Compatibility Runtime & Shader Layer" width="100%" />
</p>

# Vodka_AMD — Experimental AMD RDNA 2 Fork of VODKA (`v1.1.5-amd.2` · Early Experimental Build)

> **⚠️ Early Experimental Build — Vodka Continued 1.1.5 Base, 8 GB Pool Floor Trim in Launcher, AnyX Incremental Delta Merge & 40–42 FPS @ 5.4 GB VRAM**
>
> **`v1.1.5-amd.2`** exposes the opt-in **Pool floor trim (8 GB)** (`LARP_POOL_FLOOR_TRIM_MB`) directly in the Launcher under **Settings → Advanced → Memory** (all 13 locales, Auto by default), updates **AnyX** to `v1.1.5`'s 185-file shader pack with fast **incremental delta merge** for `blobs.anyxpso`, compiles `vodka.exe` with the verified **FidelityFX SDK v2.4.0 FSR 3.1 Frame Generation patches**, and adds `scripts/amd-fps-probe.ps1` for A/B FPS/VRAM/GPU-pass profiling. See "What's New in `v1.1.5-amd.2`" below.
>
> **`v1.1.5-amd.1`** moved the runtime to the **Vodka Continued 1.1.5** base (the version number now follows that base), removed the grain the title's output dither left on flat surfaces, and introduced `LARP_POOL_FLOOR_TRIM_MB` to keep 8 GB cards under their memory target.
>
> **Important:**
> - **Early build notice:** Expect rough edges while AnyX is still under active development. All AnyX features are **opt-in** and fall back silently to classic VODKA compilation on any miss or AMD driver update.
> - **Standalone AnyX Repository:** **AnyX** is now also available as its own standalone open-source repository at **[Momenzi/AnyX](https://github.com/Momenzi/AnyX)** so other AMD/RDNA developers and community contributors can inspect, test, and contribute to it independently.
> - **Storage recommendation:** Building the AnyX offline pack is **strongly recommended on an SSD**. Running a full Layer B PSO pack on an **HDD takes ~4 to 4.5 hours** due to NTFS metadata overhead across ~900k tiny blob files (paid once offline; in-game reads become single-file O(1) lookups).
> - Primarily developed and tested on **AMD Radeon RX 6600 XT (8 GB, RDNA 2)** (plus community verification on **RX 6600 8 GB non-XT**). Feedback, `vram-observed.json`, and launcher logs are welcome via [GitHub Issues](https://github.com/Momenzi/Vodka_AMD/issues)!
>
> **This repository and its release ZIP contain no original game files, game code, game assets, saves, caches, or proprietary SDK binaries.** Supply your own copy of the Xbox Series title.

## Tested Hardware & Software

| Component | Spec |
|---|---|
| **GPU** | AMD Radeon RX 6600 XT (8 GB VRAM, RDNA 2 / Navi 23, SM 6.6, Resource Binding Tier 3, Tiled Resources Tier 4) |
| **AMD Driver** | `32.0.21045.35002` (Windows D3D12 `amdxc64.dll`) |
| **CPU** | AMD Ryzen 5 5600X (6C / 12T) |
| **RAM** | 32 GB |
| **OS** | Windows 11 Pro x64 |
| **Preset / Settings** | `--console series-s`, `1920×1080`, FSR `3.1.6` Quality (`1280×720 → 1920×1080`), Native (`frame_generation = off`) or optional FSR FG `2x`, `rt_local_shadows = low`, `rt_lod_light_shadows = off`, `bvh_quality = low` |

## Current Results (`v1.1.5-amd.2` · Early Build + AnyX, RX 6600 XT 8 GB @ 1080p FSR, Native / Frame Gen OFF)

- **Measured Live Performance (`v1.1.5-amd.2`, RX 6600 XT 8 GB, Frame Generation OFF, `1120×624 → 1920×1080` FSR):**
  - **Poolside Mansion (Daytime):** **`40 FPS` native** (`25.1 ms`, **`1% low: 24 FPS`**, `0.1% low: 20 FPS`, **`5.4 / 6.0 GB VRAM`**, `RT 0.4 GB`, `Geometry 0.7 GB`, **`RAM 7.0 GB`**, `0.1 MB/frame` copied, `9,139 pipelines ready`)
  - **Sunny Park & Coquette (Daytime):** **`42 FPS` native** (`24.0 ms`, **`1% low: 21 FPS`**, `0.1% low: 20 FPS`, **`5.4 / 6.0 GB VRAM`**, `RT 0.5 GB`, `Geometry 0.7 GB`, **`RAM 6.8 GB`**, `0.1 MB/frame` copied, `9,139 pipelines ready`)
- **8 GB VRAM Headroom (`5.4 / 6.0 GB`):** Keeps dense scenes well under the `6.3 GB` Windows DXGI budget with opt-in **Pool floor trim (8 GB)** in the Launcher (`Settings → Advanced → Memory`), `16 MiB` D3D12MA texture blocks, `512 KiB` RT small-tile heaps, proactive RT compaction, and low residency priority for cold textures.
- **AnyX Offline AOT Cache & Incremental Delta Merge (Experimental):** Single-file `blobs.anyxpso` with in-RAM sorted index (`~2,800×` faster disk read than NTFS per-file opens — verified **8,902 PSO hits, 129.2 s saved** on live `v1.1.5` gameplay), plus incremental delta merges so subsequent `--pack-blobs drawn` updates read only newly discovered keys.
- **Stability:** **`0` dropped host pipelines**, zero `0x887A0006` GPU hangs, automatic 16-rejection Layer B circuit-breaker fallback.

### Present Performance — `v1.1.5-amd.2` (RX 6600 XT 8 GB, 1080p FSR, Native / Frame Gen OFF)

| Poolside Mansion (`40 FPS` · `25.1 ms` · `1% low: 24` · `5.4 / 6.0 GB VRAM` · `RAM 7.0 GB`) | Sunny Park & Coquette (`42 FPS` · `24.0 ms` · `1% low: 21` · `5.4 / 6.0 GB VRAM` · `RAM 6.8 GB`) |
|---|---|
| ![Poolside mansion 40 FPS native 5.4 GB VRAM](docs/screenshots/v115-amd2-pool-40fps-54gb.jpg) | ![Sunny park Coquette 42 FPS native 5.4 GB VRAM](docs/screenshots/v115-amd2-coquette-42fps-54gb.jpg) |

### Previous `v0.9.0-amd.2` Screenshot (RX 6600 XT 8 GB, 1080p FSR 3.1.6 Quality, Native / Frame Gen OFF)

| Daytime Open World (`36 FPS` native · `27.7 ms` · `5.4 / 6.0 GB VRAM` · `RT 0.4 GB` · `RAM 8.8 GB`) |
|---|
| ![Daytime open world 36 FPS native 5.4 GB VRAM AnyX](docs/screenshots/v090-amd2-anyx-36fps-54gb.jpg) |

### AnyX (Experimental) — Architecture & Benchmark Comparison

> **Note:** AnyX is currently shipped inside `Vodka_AMD v0.9.0-amd.2` as an **early experimental preview** (**Launcher → System → Health → AnyX AOT Cache** and **Settings → Advanced → AnyX (Experimental)**). In upcoming builds, **AnyX will move to its own dedicated standalone open-source repository** so other developers and community members can collaborate on it directly.

<p align="center">
  <img src="docs/screenshots/anyx-architecture.jpg" alt="AnyX Architecture — Offline AOT Shader Pre-Compiler & VRAM Optimizer for AMD RDNA 2" width="100%" />
</p>

<p align="center">
  <img src="docs/screenshots/anyx-vs-classic-benchmark.jpg" alt="AnyX vs Classic Vodka — Offline AOT Cache & 8 GB VRAM Optimization Benchmark" width="100%" />
</p>

### Previous `v0.9.0-amd.1` Screenshots (RX 6600 XT 8 GB, 1080p FSR 3.1.6 Quality, Native / Frame Gen OFF)

| Daytime Open World (`32 FPS` native · `31.6 ms` · `5.8 GB VRAM` · `RT 0.4 GB`) | Night Neon Street (`35 FPS` native · `28.8 ms` · `1% low: 19`) |
|---|---|
| ![Daytime open world 32 FPS native 5.8 GB VRAM](docs/screenshots/v090-amd1-day-apartments-32fps.jpg) | ![Night neon street 35 FPS native](docs/screenshots/v090-amd1-night-hotel-35fps.jpg) |

| Night Bus Depot (`41 FPS` native · `24.3 ms` · `1% low: 20` · `1280×720 → 1080p`) |
|---|
| ![Night bus depot 41 FPS native](docs/screenshots/v090-amd1-night-depot-41fps.jpg) |

### Previous `v0.8.1-amd.5` Screenshots (RX 6600 XT 8 GB, 1080p FSR 3.1.6 Quality, Native / Frame Gen OFF)

| Downtown Street (`34 FPS` native · `29.1 ms` · `1280×720 → 1080p`) | The Vault Interior (`35 FPS` native · `28.7 ms` · `1280×720 → 1080p`) |
|---|---|
| ![Downtown street 34 FPS native](docs/screenshots/v081-amd5-downtown-street-34fps.jpg) | ![The Vault interior 35 FPS native](docs/screenshots/v081-amd5-vault-interior-35fps.jpg) |

| Downtown Plaza (`32 FPS` native · `31.6 ms` · `1280×720 → 1080p`) | Downtown Skyline (`30 FPS` native · `33.3 ms` · `1280×720 → 1080p`) |
|---|---|
| ![Downtown plaza 32 FPS native](docs/screenshots/v081-amd5-downtown-plaza-32fps.jpg) | ![Downtown skyline 30 FPS native](docs/screenshots/v081-amd5-downtown-skyline-30fps.jpg) |

### Previous `v0.8.1-amd.1` Screenshots (RX 6600 XT 8 GB, 1080p FSR 3.1.6 Quality, Native / Frame Gen OFF)

| Daytime City Street — Taco Bomb (`34 FPS` native · `1% low: 19` · `5.6 GB VRAM` · `RT 0.3 GB`) | Daytime Highway — Alpha Gas Station (`32 FPS` native · `1% low: 21` · `5.7 GB VRAM` · `RT 0.3 GB`) |
|---|---|
| ![Taco Bomb 34 FPS native 5.6 GB VRAM](docs/screenshots/v081-day-tacobomb-34fps.jpg) | ![Alpha Gas Station 32 FPS native 5.7 GB VRAM](docs/screenshots/v081-day-alpha-32fps.jpg) |

### Previous `v0.7.7-amd.1` Screenshots & 2-Hour Telemetry

| Dusk Shoreline (`45 FPS` native · `1% low: 27 FPS` · `5.4 GB VRAM`) | Night Bridge (`42 FPS` native · `1% low: 27 FPS` · `5.6 GB VRAM`) |
|---|---|
| ![Dusk shoreline 45 FPS native](docs/screenshots/v077-dusk-shoreline-45fps.jpg) | ![Night bridge 42 FPS native](docs/screenshots/v077-night-bridge-42fps.jpg) |

| Night City Skyline (`37 FPS` native · `1% low: 28 FPS` · `5.6 GB VRAM`) |
|---|
| ![Night city skyline 37 FPS native](docs/screenshots/v077-night-skyline-37fps.jpg) |

<p align="center">
  <img src="docs/screenshots/v077-telemetry-rx6600xt.png" alt="Vodka_AMD — RX 6600 XT 8 GB 2-Hour Gameplay Telemetry" width="100%" />
</p>

*(Generated directly from a real 116-minute continuous gameplay log via [`scripts/telemetry-chart.ps1`](scripts/telemetry-chart.ps1): `1,203` 5-second windows, `29.6 / 30.2 FPS` avg/median, `51.4% ≥ 30 FPS`, `5.95 GB` avg VRAM, `4.73 ms` avg CPU prep, `0` crashes.)*

## What's New in `v1.1.5-amd.2` (Early Experimental Build)

1. **Launcher Control for `Pool floor trim (8 GB)` (`LARP_POOL_FLOOR_TRIM_MB`):** Added under **Settings → Advanced → Memory** across all 13 locales (`1–1024 MiB`, blank = Auto). Setting `512` or `640` on 8 GB Radeon cards keeps VRAM safely below the Windows target (`5.4 / 6.0 GB` observed at **40–42 FPS native**, `1% low: 21–24 FPS`, `RAM: 6.8–7.0 GB`) so ray-traced hit shading stays fast instead of collapsing to 12–22 ms/frame.
2. **AnyX Updated for `v1.1.5` + Fast Incremental Layer B Delta Merge:** `anyx-aot` now validates the 185-file `v1.1.5` shader pack (`dbd3be96...`) and streams existing blobs directly from `blobs.anyxpso` while reading only newly added keys from `anyx-used-blobs.txt` (0 disk writes when already up to date). Synced to standalone **[Momenzi/AnyX](https://github.com/Momenzi/AnyX)**.
3. **FidelityFX SDK v2.4.0 FSR 3.1 Frame Generation Patches Compiled In:** Release `vodka.exe` now includes the verified FidelityFX SDK v2.4.0 frame-interpolation shader patches.
4. **AMD FPS & GPU/CPU Profiler Script (`scripts/amd-fps-probe.ps1`):** Read-only PowerShell log analyzer supporting `LARP_CARD_TIMES=all`, `LARP_LOG_HITCH_DETAIL=1`, VRAM pressure summaries, AnyX hit/miss reports, and `-Compare` A/B diffs.

## What's New in `v1.1.5-amd.1` (Early Experimental Build)

Measured on one PC: RX 6600 XT 8 GB, Core i9-10900K, Normal renderer, ray tracing on, 2560x1080 output with FSR quality. Full notes: [CHANGELOG.md](CHANGELOG.md).

1. **Vodka Continued 1.1.5 base.** The runtime moves from the 0.9.0 base to 1.1.5 with this fork's RDNA 2 changes on top, and the version number follows that base from now on. The launcher shows the 1.1.5 settings in all 13 locales.
2. **Picture.** The grain on flat surfaces is gone: the title added its output dither twice, and both passes are now clamped by replacement shaders. Dots on hair and cloth in motion come from XeSS upscaling on RDNA 2; use FSR upscaling, which was clean by day and at night. Signs next to the player can stay soft on 8 GB cards while frame generation is on.
3. **Frame rate and memory.** `LARP_POOL_FLOOR_TRIM_MB=640` (opt-in) keeps an 8 GB card under its memory target: a night street with fog went from 17.6 to 22.4 real fps without frame generation. A mod can no longer switch DRED back on (list translation wait 14.3 ms down to between 10.5 and 12.3 ms). The busiest daytime streets stay at 24 to 25 real fps; they are limited by the title's own code on the CPU.
4. **Issues.** For the frame rate collapse on 8 GB cards ([#5](https://github.com/Momenzi/Vodka_AMD/issues/5), [#1](https://github.com/Momenzi/Vodka_AMD/issues/1)) the frame generation reserve is 128 MiB instead of 384 MiB on cards under 10 GiB, and the pool switch above prevents the over-target state. XeSS 3x and 4x ([#11](https://github.com/Momenzi/Vodka_AMD/issues/11)) is not in this release.

## What's New in `v0.9.0-amd.3` (Early Experimental Build)

1. **Fast O(K) AnyX Layer B Packing + Standalone Repository ([Momenzi/AnyX](https://github.com/Momenzi/AnyX)):**
   - **Direct O(K) Filtered Blob Packing (`anyx-common::pso_blobs`):** When packing active drawn PSOs (`--pack-blobs drawn`), `anyx-aot` now opens only the active blob files directly instead of enumerating ~908k NTFS directory entries — slashing HDD Layer B build times from **~4–4.5 hours down to a few minutes** (and **< 2 seconds** on SSD).
   - **Automatic Active Blob Tracker (`larp-gpu::pipeline::blobs`):** `vodka.exe` now records active 32-hex blob keys loaded or compiled during gameplay into `<cache>/pipelines/anyx-used-blobs.txt` so subsequent `--pack-blobs drawn` builds pack only the PSOs your sessions actually use (verified **7,998 / 7,998 hits, 0 misses, 116.4 s saved** on live RX 6600 XT gameplay).
   - **Launcher Default (`vodka-launcher.exe`, all 13 locales):** Added **`Active Drawn PSOs (Fast O(K) · Recommended)`** as the default Layer B option under **System → Health → AnyX AOT Cache**, alongside full-pack (`all`) and Layer A DXIL-only (`none`) modes.
   - **Standalone AnyX Repo Live:** AnyX is now published separately at **[https://github.com/Momenzi/AnyX](https://github.com/Momenzi/AnyX)** so community contributors can work on it independently.
2. **Smoother `1% low` FPS & Lower `thin_wait_ms` Wake Jitter (`crates/larp-gpu/src/list/thin.rs`):**
   - Enabled a modest **`32 µs`** default adaptive spin ceiling (`LARP_THIN_SPIN_US`, previously `0`) for thin command-list translators (capped at `SPINNERS_MOST = 2` workers, halving on misses and sleeping via `Spin::REST` when idle; set `LARP_THIN_SPIN_US=0` to disable), cutting Windows Condvar wake latency spikes on 6C/12T CPUs.
3. **Tighter 8 GB VRAM Heap Granularity (`crates/larp-gpu/src/texheap.rs`, `crates/larp-gpu/src/heaps.rs`):**
   - **`512 KiB` single RT tile heaps by default on `< 10 GiB` GPUs (`heaps.rs`):** Halves stranded free slack inside `CardTilesSmall` heaps (previously ~86 MiB free in 1 MiB heaps on RX 6600 XT; `LARP_RT_SMALL_HEAP_KIB=1024` restores 1 MiB).
   - **`16 MiB` D3D12MA texture blocks by default on 8 GB DXGI budgets (`texheap.rs`):** Automatically selects `16 MiB` top blocks when `budget < 8 GiB` (leaving 10–16 GB GPUs untouched at `32 / 64 / 128 MiB`; `LARP_TEX_BLOCK_MB=<8..256>` overrides) to reduce empty-block slack inside texture pools.

## What's New in `v0.9.0-amd.2` (Early Experimental Build + AnyX)

1. **AnyX Offline AOT Shader & AMD PSO Pre-Compiler (`anyx-aot.exe`, `crates/anyx-common`, `crates/anyx-aot`, `larp-gpu::anyx_aot`):**
   - **Two-Layer AOT Store:**
     - **Layer A (`aot_dxil`):** Driver-independent pre-translated & signed DXIL packs (`9,835` drawn shaders) keyed by RDNA 2 policy + per-shader `shader-replace` hash, so AMD Adrenalin driver updates do not require re-translating Xbox shaders.
     - **Layer B (`blobs.anyxpso`):** Packs ~908k tiny AMD driver PSO tokens into a single contiguous binary file with an in-RAM sorted index, eliminating NTFS per-file open bottlenecks (`~2,800×` faster cache reads; verified **4,996/4,996 hits + 50,412 skipped in 2.4 s**).
   - **Automatic Safety Circuit Breaker:** Validates GPU DeviceID and `amdxc64.dll` UMD version before loading Layer B; retries cleanly with `CachedPSO = null` on any driver rejection and automatically disables Layer B after 16 consecutive rejections while keeping Layer A active.
   - **Standalone Roadmap:** AnyX is bundled here for early testing and will be spun out into its own standalone open-source project in upcoming builds so the community can contribute directly.
2. **Launcher Integration (`vodka-launcher.exe`, all 13 locales):**
   - Added **System → Health → AnyX AOT Cache (`EXPERIMENTAL`)** and **Settings → Advanced → AnyX (Experimental)** controls (`Use AnyX AOT cache`, `8 GB selective mip cap`, `Scope: Drawn/Full`, `Layer B PSO Pack: Pack AMD PSOs / Layer A DXIL only`, live progress bar + ETA, `Verify`, `Cancel`, `Open folder`, `Delete pack`).
   - Built-in **Windows SSD vs HDD detection** (`IOCTL_STORAGE_QUERY_PROPERTY`) with clear storage guidance (**SSD strongly recommended**; HDD builds take **~4 to 4.5 hours**).
3. **8 GB VRAM Headroom & Interior Spill Prevention (`pager.rs`, `rt.rs`, `residency.rs`, `resource/idle.rs`, `anyx_mip_cap.rs`):**
   - **Retuned `< 10 GiB` auto streaming pool (`pager.rs`, `vram.rs`, `vram-model.json`):** Lowered 8 GB auto streaming target from `3/8` (`2,800 MiB` cap) to **`3/10` (`2,150 MiB` cap)** so boot-time transient DXGI budgets (`~7.3 GB`) no longer over-stream past a `6.1–6.4 GB` in-game WDDM budget (verified **`5.4 / 6.0 GB VRAM`** in open world at **`36 FPS` native**).
   - **Proactive RT Slab Compaction & Churn Guard (`rt.rs`):** Age-gates rapid `< 30`-frame BLAS rebuilds, proactively compacts `own` slabs once `SLABS_BYTES >= 256 MiB` (`largest_first`), and guards against abandoned compaction storms during interior/cutscene transitions.
   - **WDDM Idle-Low Default & Faster Spill Recovery (`resource/idle.rs`, `residency.rs`):** Enables `LARP_RESIDENCY_IDLE_LOW` by default on `< 10 GiB` GPUs and relaxes post-spill recovery to 2 s / `level <= 1` so transient spikes recover cleanly without sticking at 11 FPS.
   - **Opt-In 8 GB Selective Mip-Cap (`ANYX_MIP_CAP_8GB=1`, `anyx_mip_cap.rs`):** Optionally skips mip 0 on oversized `>= 2048px` static/streamed BC1/BC3/BC7 textures while strictly protecting UI/HUD, fonts, LUTs, cubemaps, RT/DS/UAV targets, and BC5/BC4 normal & mask maps.

## What's New in `v0.9.0-amd.1`

1. **Full Rebase onto Upstream VODKA `v0.9.0` (+ 183 Rebuilt `shader-replace/` Shaders):**
   - **Visual & Rendering Improvements:** Rebuilt all 183 `v0.9.0` replacement shaders (matching `SHADER_PACK_SHA256`), including improved reflections, specular/road shading, lighting & shadow fixes, finite Ultra GI range repair, and **16× Anisotropic Filtering** support.
   - **Streaming, Memory & Launcher `v0.9.0`:** Upgraded DirectStorage (zlib-off + new worker topology), non-blocking heap release queue, drastically lower system RAM footprint (`~8–10.6 GB`), and `v0.9.0` Desktop Launcher with built-in Benchmark tab, System/PC Setup health checks, and `shader-replace/` integrity verification (wired exclusively to `Momenzi/Vodka_AMD` in Radeon Red).
2. **RDNA 2 Native FPS & Frame-Time Tuning (`framepace.rs`, `vendor.rs`, `settings.rs`):**
   - **Smooth Frame Pacing (`frame_pacing`) defaults to `Off`:** Prevents adaptive blocking flips from throttling ~30 FPS RDNA 2 gameplay down to 22–25 FPS while remaining available as a live toggle in Launcher **Settings → Display** and F10.
   - **Removed redundant `v0.9.0` RDNA 2 RT serialization overhead on native Windows:** Keeps incremental TLAS refits (`full_tlas_builds = false`), unbounded disjoint BLAS/TLAS build batches (`rt_max_concurrent_builds = 0`), and `order_rt_position_copies = false` on native Windows RDNA 2 (where `rt_global_barriers`, `bvh_fences`, and `stage_post_build_in_vram` already maintain zero-hang stability), restoring full **32–41 FPS** native performance while keeping `LARP_RT_*` overrides available.
3. **Preserved All `Vodka_AMD` 8 GB RDNA 2 Optimizations & Features:**
   - **Tiled `AliasPool`** and **`compact_prebuilt_rt`** enabled by default on native Windows RDNA 2 (`Ray tracing: 0.4 GB`), `< 10 GiB` auto streaming target (`3/8`, `2,800 MiB` cap) synchronized between runtime pager, in-game advisor, and launcher VRAM model, `< 10 GiB` safety margin `(budget / 24).max(224 MiB)`, auto `PreloadNoDepthMode::Drawn`, `Kind::CardTransient` & `Kind::CardTilesSmall` heap isolation, `LARP_HEAP_TRIM`, **WDDM residency priorities + automatic post-spill recovery**, `F1` English Cash Mod Menu, and **`VODKA - AMD · by Momenzi`** Radeon Red overlay & launcher.

## What's New in `v0.8.1-amd.5`

- **WDDM Residency Priority Hierarchy (`LARP_RESIDENCY_HOT_HEAPS`, default on):** Pins critical per-frame GPU heaps and committed render textures (`FedHeap`, `AliasPool`, `Bind`, local copy slabs, D3D12MA RT/DS targets, and committed RT/DS/UAV textures) at `HIGH` D3D12 residency priority while keeping streamed textures and geometry/RT tiles at `NORMAL`, preventing WDDM from demoting hot per-frame buffers over PCIe during transient VRAM spikes or preemptively demoting textures while headroom is still positive.
- **Automatic Post-Spill WDDM Residency Recovery (`LARP_RESIDENCY_RECOVERY`, default on):** After a transient DXGI over-budget or level-3+ pressure spike followed by sustained free VRAM headroom (`>= 384 MiB` below budget at pressure level `0`), automatically re-asserts rising residency priorities across hot heaps, committed textures, geometry/RT tiles, and live D3D12MA texture pools so WDDM migrates demoted allocations back into local GDDR6 VRAM without restarting the game.
- FSR treats copied reactive and transparency masks as readable and omits a mask when its alias copy fails. Loose buffer windows reuse their existing 128 KiB of padding to align early 12-byte typed views.
- Ray tracing checks once more for a published top-level build before skipping an unready dispatch. The Radeon glass and unbuilt-structure guards stay enabled.
- Short command-list batches use inline storage. Texture compaction indexes sparse heaps before taking the handles lock and stores one owner inline.
- The launcher and in-game advisor now use the same automatic category target as the pager on 8 GB Radeon cards.
- For isolated tests, `LARP_RT_SMALL_HEAP_KIB=512` selects 512 KiB heaps only for individual 64 KiB ray-tracing tiles on adapters below 10 GiB. The default stays 1 MiB. The separate, existing `LARP_TEX_BLOCK_MB=16` override changes texture allocation sizes. Test one at a time and compare memory use, frame times and visuals before adopting either. No cache reset is required.

## What's New in `v0.8.1-amd.4`

- **Auto `< 10 GiB` `PreloadNoDepthMode::Drawn` default (`pipeline/make.rs`):** 8 GB GPUs now automatically default to `PreloadNoDepthMode::Drawn` even when launched via `vodka-launcher.exe` (no manual `LARP_PRELOAD_NO_DEPTH=drawn` env var needed), cutting resident PSOs from **`~23,576` → `~8,730`** (`-300 to -400 MB` VRAM, ~3× faster startup, eliminating the launcher-only WDDM spillover cliff that locked sessions at 12 FPS).
- **Retuned 8 GB VRAM pressure thresholds (`cardmem.rs`):** Adjusted `< 10 GiB` target margin from `budget / 16` (`384 MiB` min) to **`(budget / 24).max(224 MiB)`** (`~6.15–6.20 GB` target on a `6.4 GB` Windows budget) and `NEAR_BUDGET_MARGIN` from `224 MiB` → **`128 MiB`**, stopping false `VRAM is full` / `level = 3` background mip-relocation thrashing (`17,000+` moves) at `6.0–6.1 GB` and improving CPU headroom & `1% low` stability toward steady 30+ FPS.

## What's New in `v0.8.1-amd.3`

- **English F1 Cash Mod Menu:** Translated all in-game F1 Cash Mod Menu UI labels, mode badges (`ADD` / `REMOVE`), status messages, and key hints (`Amount`, `Apply`, `+/-`, `Close`) to English.

## What's New in `v0.8.1-amd.2`

1. **Dedicated `VODKA - AMD · by Momenzi` Desktop Launcher (`vodka-launcher.exe`):**
   - Full GUI launcher themed in Radeon Red (`#E11D25`), paired by build stamp with `vodka.exe`, and wired exclusively to **`Momenzi/Vodka_AMD`** for one-click GitHub Releases updates, version rollback (`v0.8.1-amd.*`), automatic session log capture (`launcher.log` + live Logs tab), diagnostics export, and direct GitHub Issue reporting.
   - Automatically verifies runtimes (`D3D12`, `FSR`, `SDL3`), shader packs (`shader-replace/`), and saves backups without touching upstream mirrors.
2. **8 GB Dense-City VRAM Overflow & RT Compaction Pressure Storm Fixes (`pager.rs`, `cardmem.rs`, `rt.rs`):**
   - **Lowered `< 10 GiB` auto streaming target (`pager.rs`):** changed 8 GB GPU auto streaming pool from `avail / 2` (cap `3,600 MiB`) to `(avail * 3) / 8` (cap `2,800 MiB`), trimming `450–650 MB` of Geometry + Streamed VRAM in dense city blocks before WDDM starts evicting buffers over PCIe.
   - **Wider proactive 8 GB VRAM headroom (`cardmem.rs`):** increased tight-GPU safety margin to `(budget / 16).max(384 MiB)` and `NEAR_BUDGET_MARGIN` from `96 MiB` → `224 MiB` so far/near texture eviction kicks in well ahead of the `6.4–6.5 GB` DXGI cliff.
   - **Eliminated concurrent RT BLAS compaction thrashing (`rt.rs`):** added non-blocking `COMPACT_SERIALIZE.try_lock()` serialization in `compact_prebuilt()`, capped per-frame compaction budgets on `< 10 GiB` GPUs (`48`/`64` BLASes, `32/48/16 MiB/frame`), and increased `!rehydrate` `TITLE_BUILD_COMPACT_DELAY` (`8 → 60` frames), fixing the `compactions_abandoned` storm that previously dropped dense-city sessions to `10–11 FPS`.
3. **Built-In `F1` Cash Mod Menu (`larp-overlay`, `larp-hle`, `larp-gpu`):**
   - Press **`F1`** in-game to open a lightweight AMD-red cash menu (`Add` / `Remove` custom dollar amounts or quick presets `$100`–`$10,000`), backed by live retail 1.0.2.1 (`b99f876b`) prologue verification and MSVC SEH-guarded wallet read/write helpers with native HUD cash notifications.

## What's New in `v0.8.1-amd.1`

1. **Rebased onto VODKA `v0.8.1` (full upstream + all 196 rebuilt `shader-replace` DXIL shaders):**
   - **AMD RDNA visual & stability fixes:** global plain-branch rewrite (`#3969`, fixes black ground/terrain on RDNA), DXR `COMMITTED_TRIANGLE_HIT` ray-query hit guards in translator (`#2060`) and 13 updated HLSL/DXIL compute shaders (`#3699`), distant streetlamp lighting (`cube_arrays.rs`), bathroom/full-length mirrors (`#3543`), Format 26 (`R11G11B10_FLOAT`) alias-pool isolation, underwater volumetric lighting, HDR-preserving RCAS/CAS + NIS sharpening, and unified DRED `fail_hr` / `DredGate`.
   - **CPU & streaming overhaul:** parallel subrender lighting/post splits (`#3051`, `#3186`), per-block descriptor `RwLock`, worker command-list closing (`#3579`), fast recycled `HostList` reset (`#4111`), single-pass CPU mip-0 detiling + direct plain-file DirectStorage reads, bounded 1,024-shard `texture_layout` cache, AVX2 Opus SILK FIR, and new `larp-overlay` HUD + VRAM advisor.
2. **New RX 6600 XT 8 GB VRAM & Heap Isolation Architecture (`-750 to -1,000 MB` VRAM savings):**
   - **`Kind::CardTransient` heap isolation (`heaps.rs`, `rt.rs`):** separates short-lived RT Scratch/Decoded/Instances bursts from permanent `Pool::Bind` (`HostList`) / `detile_gpu` buffers, dropping stranded `placed_card_free_mb` from **`421 MB` → `45 MB`** immediately after world-load bursts.
   - **RDNA 2 prebuilt BLAS compaction enabled by default (`vendor.rs`):** enables `compact_prebuilt_rt` on native Windows RDNA 2 (`RX 6000`, keeping it off on RX 9000 / Wine), slashing `Ray tracing` VRAM from **`1.1–1.45 GB` → `0.3 GB`** (`-300 to -450+ MB` saved).
   - **`Kind::CardTilesSmall` (`1 MiB` heaps) + `4 MiB` `CardGeometryTiles` on `< 10 GiB` GPUs (`heaps.rs`):** isolates `64 KiB` RT structure block chunks from `4 MiB` `CardTilesFixed` heaps and halves geometry tile heap granularity (`8 MiB → 4 MiB`), eliminating hundreds of megabytes of tile-heap fragmentation.
   - **Proactive 8 GB VRAM pressure & compaction guard (`cardmem.rs`, `mips.rs`, `mips/maintenance.rs`):** 96 MiB pre-cliff `level 3` guard on tight `< 10 GiB` GPUs, escalating `NoFit` backoff (`16 → 64 → 240` frames), and bounded `at_budget` compaction slices.
   - **3-second `HitchGate` log coalescing (`host.rs`, `LARP_HITCH_COOLDOWN_MS`)** and once-only `0x887A0005` buffer error logging.
3. **Custom Red `VODKA - AMD / by Momenzi` Overlay (`crates/larp-overlay`):**
   - Radeon Red (`#E11D25`) accent theme with WCAG-compliant crisp white (`#FFFFFF`) glyphs, `VODKA - AMD` + `by Momenzi` F9 HUD header, and updated F10 settings footer.
4. **Preserved AMD RDNA 2 & Streaming Fixes:**
   - **64 KiB tiled `AliasPool`** (`LARP_ALIAS_TILED=1` default on native Windows AMD), **periodic empty-block D3D12MA/heap VRAM trim (`LARP_HEAP_TRIM`)**, **zero-overhead auto hardware DRED (`hw`, no per-object `SetName`)**, `fold_barriers = false`, `async_compute_default = false`, default-ON `LARP_CBV_SCRATCH_REUSE`, 4 `BELOW_NORMAL` DirectStorage burst workers on 6C/12T 32 GB+, expanded 12-shader `BAKE_PIXEL_SHADERS`, `written_too` (`coherent_views`), Darner `first_thread_init`, and optional `LARP_NO_RT=1`.

## Quick Start (Launcher or CLI — RX 6600 XT / 8 GB RDNA 2)

### Option A: `VODKA - AMD` Launcher (Recommended)
1. Extract the full **`vodka-win64.zip`** release archive into one folder (e.g. `G:\VODKA-AMD\`). Keep `vodka-launcher.exe`, `vodka.exe`, and the `shader-replace/` folder together.
2. Run **`vodka-launcher.exe`**, select your game folder (`game_scarlett_master.exe`), install recommended runtimes (`D3D12`, `FSR`, `SDL3`) in **System → Runtimes**, and click **Play**.
3. The launcher automatically records session logs (accessible in **System → Logs**), checks `Momenzi/Vodka_AMD` for new `v*-amd.*` updates, and lets you configure graphics/controls without editing `.ini` files by hand.

### Option B: Direct PowerShell CLI
1. Download required runtimes (no NVIDIA SDKs needed):
   ```powershell
   .\scripts\get-runtimes.ps1 -Components D3D12,FSR,SDL3
   ```
2. Recommended `settings.ini`:
   ```ini
   [picture]
   frame_rate = 60
   upscaler = fsr
   upscaler_mode = quality
   upscaler_sharpener = rcas
   upscaler_sharpening = 0.1
   texture_detail = default
   frame_generator = fsr
   frame_generation = off
   reflex = off
   ray_reconstruction = off
   rt_local_shadows = low
   rt_lod_light_shadows = off

   [untested]
   bvh_quality = low
   shadow_long_shadows = off
   ```
   *(Set `frame_generation = 2x` if you want FSR 3.1.6 Frame Generation. Avoid cycling `upscaler_mode` repeatedly live in F10 on 8 GB GPUs — pick your mode before loading in.)*
3. Launch via PowerShell (do **not** set `LARP_D3D12_DRED=1` — lightweight hardware DRED activates automatically on native Windows AMD):
   ```powershell
   Remove-Item Env:LARP_D3D12_DRED, Env:LARP_RT_COMPACT_PREBUILT, Env:LARP_NO_RT -ErrorAction SilentlyContinue
   $env:LARP_FSR_PATH = Join-Path $PWD.Path 'fsr'
   $env:LARP_FSR_VERSION = '3.1'
   $env:LARP_RESOLUTION = '1920x1080'
   $env:LARP_PRELOAD_NO_DEPTH = 'drawn'
   $env:LARP_ARENA_KEEP = '0'
   .\vodka.exe run "<PATH_TO_GAME>\game_scarlett_master.exe" --execute --console series-s
   ```
