<p align="center">
  <img src="docs/screenshots/vodka-amd-banner.jpg" alt="VODKA_AMD — RDNA 2 · DirectX 12 · FSR 3.1" width="100%" />
</p>

# Vodka_AMD — Experimental AMD RDNA 2 Fork of VODKA (`v0.7.7-amd.1`)

> **⚠️ Experimental / Single-Rig Tested Notice**
>
> This fork rebases **Vodka_AMD** onto **VODKA v0.7.7** (by **skuza**) and adds dedicated **AMD RDNA 2 stability, 8 GB VRAM, CPU prep, and texture-streaming optimizations**.
>
> **Important:** So far this build has **only been tested on my personal PC** (specs below). Other AMD GPUs (RX 6000 / 7000 / 9000 series), driver versions, Windows builds, and presets (such as `--console series-x`) have **not** been tested yet — your mileage may vary. Feedback, logs, and PRs from other AMD setups are welcome!
>
> **This repository and its release ZIP contain no original game files, game code, game assets, saves, caches, or proprietary SDK binaries.** Supply your own copy of the Xbox Series title.

## Tested Hardware & Software

| Component | Spec |
|---|---|
| **GPU** | AMD Radeon RX 6600 XT (8 GB VRAM, RDNA 2 / Navi 23, SM 6.6, Resource Binding Tier 3, Tiled Resources Tier 4) |
| **AMD Driver** | `32.0.21045.29003` / `32.0.21045.35002` (Windows D3D12 `amdxc64.dll`) |
| **CPU** | AMD Ryzen 5 5600X (6C / 12T) |
| **RAM** | 32 GB |
| **OS** | Windows 11 Pro x64 |
| **Preset / Settings** | `--console series-s`, `1920×1080`, FSR `3.1.6` Quality (`1280×720 → 1920×1080`), Native (`frame_generation = off`) or optional FSR FG `2x`, `rt_local_shadows = low`, `rt_lod_light_shadows = off` |

## Current Results (`v0.7.7-amd.1`, RX 6600 XT 8 GB @ 1080p FSR Quality, Native / Frame Gen OFF)

- **Shadows & Lighting Fixed:** Eliminated the dark outdoor shadow veil and broken lighting artifacts on AMD RDNA 2 (cross-vendor sun-tile compute guard `#2571`, split-lighting / Phase 11 RT flag fix `#2784`, expanded `BAKE_PIXEL_SHADERS` for env BRDF / area light / decoration LUTs, cubemap `image_sample_d_cl` min-LOD clamp, and RT post-build UAV barriers).
- **Stability:** Long gameplay sessions with **zero crashes**, **zero `0x887A0006` GPU hangs**, and **`0` dropped host pipelines**.
- **VRAM Usage:** Stays at **`5.3–5.9 GB`** under the **`6.2–6.7 GB`** Windows DXGI budget — **64 KiB tiled `AliasPool`** shrinks `alias pool, shared` from **`~1.4 GB` → `492 MB`** (`~900 MB` saved), eliminating mid-session WDDM PCIe eviction stalls.
- **Measured Native Performance (Frame Generation OFF):**
  - **Standard open-world gameplay (2,800–7,600 draws/frame):** **`30–47.5 FPS` native** (`3.4–4.9 ms` CPU prep, `0.3–0.4 ms` per-frame copies)
  - **Heaviest dense scenes (8,200–9,243 draws/frame):** **`27.9–30 FPS` native** (`4.3–5.0 ms` CPU prep)
  - **Optional FSR 3.1.6 Frame Generation `2x`:** scales native `30–40 FPS` to `60+ FPS` smoothly

### Present Performance — `v0.7.7-amd.1` (RX 6600 XT 8 GB, 1080p FSR 3.1.6 Quality, Native / Frame Gen OFF)

| Dusk Shoreline (`45 FPS` native · `1% low: 27 FPS` · `5.4 GB VRAM`) | Night Bridge (`42 FPS` native · `1% low: 27 FPS` · `5.6 GB VRAM`) |
|---|---|
| ![Dusk shoreline 45 FPS native](docs/screenshots/v077-dusk-shoreline-45fps.jpg) | ![Night bridge 42 FPS native](docs/screenshots/v077-night-bridge-42fps.jpg) |

| Night City Skyline (`37 FPS` native · `1% low: 28 FPS` · `5.6 GB VRAM`) |
|---|
| ![Night city skyline 37 FPS native](docs/screenshots/v077-night-skyline-37fps.jpg) |

### 2-Hour Gameplay Telemetry (`v0.7.7-amd.1`, RX 6600 XT 8 GB, Native / Frame Gen OFF)

<p align="center">
  <img src="docs/screenshots/v077-telemetry-rx6600xt.png" alt="Vodka_AMD v0.7.7-amd.1 — RX 6600 XT 8 GB 2-Hour Gameplay Telemetry" width="100%" />
</p>

*(Generated directly from a real 116-minute continuous gameplay log via [`scripts/telemetry-chart.ps1`](scripts/telemetry-chart.ps1): `1,203` 5-second windows, `29.6 / 30.2 FPS` avg/median, `51.4% ≥ 30 FPS`, `5.95 GB` avg VRAM, `4.73 ms` avg CPU prep, `0` crashes.)*

### Earlier Reference Screenshots (`v0.6.3-amd.1`)

| Open Water (`31 / 62 FPS`, `5.9 GB VRAM`) | Binoculars (`26 / 52 FPS`, `5.9 GB VRAM`) |
|---|---|
| ![Open water 62 FPS](docs/screenshots/boat-water-62fps.jpg) | ![Binoculars 52 FPS](docs/screenshots/binoculars-52fps.jpg) |

| Open World Daytime (`30 FPS` native, `6.1 GB VRAM`) | Sunrise RV Park (`25 FPS` native, `5.9 GB VRAM`) |
|---|---|
| ![Open world daytime 30 FPS](docs/screenshots/open-world-street-30fps.jpg) | ![Sunrise RV Park 25 FPS](docs/screenshots/docks-rvpark-25fps.jpg) |

| Night Driving (`15 FPS` native, `6.0 GB VRAM`) |
|---|
| ![Night driving 15 FPS](docs/screenshots/night-driving-15fps.jpg) |

## What's New in `v0.7.7-amd.1`

1. **Rebased onto VODKA v0.7.7:**
   - Full CPU prep & frame-pacing overhaul: bounded async logger, bulk heap upload staging, pooled occlusion query chunks, batched GPU detiling (`detile_gpu.rs`), coalesced copy-queue batches, promoted descriptor & raw SRV caching, and Dekker-epoch priority inheritance (`pipeline::make` / `list/thin.rs`).
   - Cross-vendor sun-tile compute shader guard (`#2571`), split-lighting / Phase 11 RT flag fix (`#2784`), and `#1896`/`#2454` driving texture streaming & memory-lifetime hardening.
   - New 4-tab F10 overlay (`Picture`, `HDR & FX`, `Untested`, `Controls`), live HDR calibration, and live `Limiter:` readout in the F9 HUD.
2. **New Runtime Performance & Streaming Optimizations:**
   - **Zero AMD-only `ID3D12Object::SetName` overhead during gameplay (`host.rs`):** `names_on()` now activates only on explicit `LARP_D3D12_DRED=1` or `LARP_NAME_OBJECTS=1`, eliminating UTF-16 `format!()` + COM `SetName` lock overhead on every created texture, buffer, piece, heap, and PSO under `LARP_D3D12_DRED=hw`.
   - **Cross-epoch CBV scratch reuse enabled by default (`draw.rs`, `LARP_CBV_SCRATCH_REUSE`):** reuses unchanged promoted CBV/SRV scratch across `ExecuteIndirect` epochs (`prep_ms` reduced from `5.8–6.7 ms` → `3.4–5.1 ms`, per-frame copies reduced from `0.8–1.2 ms` → `0.3–0.4 ms`).
   - **Scoped UAV barriers on individual `rt::copy()` calls (`rt.rs`):** flushes only the copied AS/positions destination resources instead of stalling unrelated GPU waves with a global barrier (keeping batch-level global barriers on `post_build_uav_barriers`).
   - **2× faster DirectStorage burst texture streaming on 6C/12T (`dstorage.rs`):** increases `BELOW_NORMAL` burst workers from `2 → 4` on 32 GB+ 6C/12T systems (staying asleep at 0% CPU when idle, waking only on texture backlog without preempting frame/translator threads).
3. **Preserved AMD RDNA 2 & 8 GB VRAM Fixes:**
   - **64 KiB tiled `AliasPool`** (`LARP_ALIAS_TILED=1` default on native Windows AMD) + **periodic empty-block VRAM trim (`LARP_HEAP_TRIM`)** + fast pressure release in `heaps.rs` / `texheap.rs`.
   - **Auto lightweight hardware DRED (`LARP_D3D12_DRED=hw`)**, `fold_barriers = false`, `async_compute_default = false`, `PreloadNoDepthMode::Drawn`, SEH `compiler_guard`, and `<= 8` PSO worker cap on AMD.
   - **Rendering & RT toggles:** expanded `BAKE_PIXEL_SHADERS`, cubemap `image_sample_d_cl` min-LOD clamp, `LARP_RT_GLOBAL_BARRIERS`, and optional `LARP_NO_RT=1` runtime toggle.

## Recommended Settings & Launch Command (RX 6600 XT 8 GB)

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
   upscaler_sharpener = cas
   upscaler_sharpening = 0.4
   frame_generator = fsr
   frame_generation = off
   reflex = off
   ray_reconstruction = off
   rt_local_shadows = low
   rt_lod_light_shadows = off
   ```
   *(Set `frame_generation = 2x` if you want FSR 3.1.6 Frame Generation.)*
3. Launch via PowerShell:
   ```powershell
   $env:LARP_FSR_PATH = Join-Path $PWD.Path 'fsr'
   $env:LARP_FSR_VERSION = '3.1'
   $env:LARP_RESOLUTION = '1920x1080'
   $env:LARP_ALIAS_TILED = '1'
   $env:LARP_PRELOAD_NO_DEPTH = 'drawn'
   $env:LARP_D3D12_DRED = 'hw'
   .\vodka.exe run "<PATH_TO_GAME>\game_scarlett_master.exe" --execute --console series-s
   ```
