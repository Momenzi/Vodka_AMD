# Vodka_AMD — Experimental AMD RDNA 2 Fork of VODKA

> **⚠️ Experimental / Single-Rig Tested Notice**
>
> This fork ports AMD RDNA 2 fixes from [`larpcity/larp`](https://github.com/larpcity/larp) into **VODKA** (by **skuza**) and adds additional RDNA 2 stability, rendering, and 8 GB VRAM optimizations.
>
> **Important:** So far this build has **only been tested on my personal PC** (specs below). Other AMD GPUs (RX 6000 / 7000 / 9000 series), driver versions, Windows builds, and presets (such as `--console series-x`) have **not** been tested yet — your mileage may vary. Feedback, logs, and PRs from other AMD setups are welcome!

## Tested Hardware & Software

| Component | Spec |
|---|---|
| **GPU** | AMD Radeon RX 6600 XT (8 GB VRAM, RDNA 2 / Navi 23, SM 6.6, Resource Binding Tier 3, Tiled Resources Tier 4) |
| **AMD Driver** | `32.0.21045.29003` (Windows D3D12 `amdxc64.dll`) |
| **CPU** | AMD Ryzen 5 5600X (6C / 12T) |
| **RAM** | 32 GB |
| **OS** | Windows 11 Pro x64 |
| **Preset / Settings** | `--console series-s`, `1920×1080`, FSR `3.1.6` Quality (`1280×720 → 1920×1080`), FSR `3.1.6` Frame Generation `2x`, CAS Sharpening `0.4`, `texture_detail = 1 level down` |

## Current Results (RX 6600 XT 8 GB @ 1080p FSR Quality)

- **Stability:** Long gameplay sessions with **zero crashes**, **zero `0x887A0006` GPU hangs**, and **clean visuals** (no RDNA 2 scalar-cache shadow/RT/geometry artifacts).
- **VRAM Usage:** Stays at **`5.9–6.1 GB`** under the **`6.3–6.4 GB`** Windows DXGI budget — **`alias pool, shared` dropped from `1,410 MB` → `352 MB`** (`~1.05 GB` saved!), eliminating the mid-session WDDM PCIe eviction cliff that previously cut FPS in half.
- **Measured Performance:**
  - **Open water / boat:** `31 FPS` native → **`62 FPS`** with FSR FG 2x (`1% low: 22 FPS`, `VRAM: 5.9 GB`)
  - **Binoculars / foliage / fog:** `26 FPS` native → **`52 FPS`** with FSR FG 2x (`VRAM: 5.9 GB`)
  - **Docks / Sunrise RV Park:** `25 FPS` native (`~50 FPS` with FSR FG 2x, `VRAM: 5.9 GB`)
  - **Open-world daytime neighborhood:** `27–30 FPS` native (`~54–60 FPS` with FSR FG 2x, `VRAM: 6.1 GB / 6.4 GB budget`)
  - **Heavy night driving (headlights + wet reflections):** `~15 FPS` native (`~30 FPS` with FSR FG 2x, `VRAM: 6.0 GB`)

### Screenshots (RX 6600 XT 8 GB, 1080p FSR 3.1.6 Quality)

| Open Water (`31 / 62 FPS`, `5.9 GB VRAM`) | Binoculars (`26 / 52 FPS`, `5.9 GB VRAM`) |
|---|---|
| ![Open water 62 FPS](docs/screenshots/boat-water-62fps.jpg) | ![Binoculars 52 FPS](docs/screenshots/binoculars-52fps.jpg) |

| Open World Daytime (`30 FPS` native, `6.1 GB VRAM`, `352 MB` AliasPool) | Sunrise RV Park (`25 FPS` native, `5.9 GB VRAM`) |
|---|---|
| ![Open world daytime 30 FPS](docs/screenshots/open-world-street-30fps.jpg) | ![Sunrise RV Park 25 FPS](docs/screenshots/docks-rvpark-25fps.jpg) |

| Night Driving (`15 FPS` native, `6.0 GB VRAM`) |
|---|
| ![Night driving 15 FPS](docs/screenshots/night-driving-15fps.jpg) |

## Key AMD RDNA 2 Fixes Included in This Fork

1. **Pixel Shader & DXIL Compiler Stability (`crates/larp-shader` & `crates/larp-gpu`):**
   - Ported `LARP_HEAP_FIRST_LANE` (`WaveReadLaneFirst` descriptor heap scalarization), `LARP_NO_LIVE_QUADS="all"`, and `LARP_JOIN_EDGES` (`skip_empty_edges`) active automatically on `VendorId == 0x1002`.
   - Disabled NVIDIA-only shader optimization passes on AMD (`shader_opt = 0x7f`, `f16_native = 0`, `mesh_exact = 0`, `interp_high_half = 0`) and ported SEH `compiler_guard` + `<= 8` PSO worker cap to prevent `amdxc64.dll` `0xC0000005` crashes.
2. **D3D12 Root Signature Volatility & Barrier Fixes (Eliminated RDNA 2 Visual Artifacts):**
   - Restored `larp-main`'s D3D12 volatility contract in `pipeline/host.rs`: title root CBVs, RTAS/TLAS SRVs, `SLOT_MEMORY`, title root SRVs/UAVs, and descriptor tables use `DATA_VOLATILE` / `DESCRIPTORS_VOLATILE`, while only read-only metadata SRVs (`SLOT_STRIDES`, `SLOT_SHIFTS`) use `DATA_STATIC_WHILE_SET_AT_EXECUTE`.
   - Disabled VODKA's `fold_barriers` / `can_park` and `LARP_BARRIER_MERGE` global barrier pruning by default on AMD (`VendorId == 0x1002`).
   - Auto-enabled lightweight hardware DRED (`dred_hw`, without per-draw `SetMarker` overhead) on native Windows AMD to prevent the `amdxc64.dll` first-3D-frame `0x887A0006` hang.
3. **8 GB VRAM Optimizations (Eliminated Mid-Session FPS Collapse):**
   - Enabled **64 KiB tiled AliasPool** (`LARP_ALIAS_TILED`) on native Windows AMD (`ResourceHeapTier 2` + `TiledResourcesTier 2+`), shrinking `AliasPool` from **`1,410 MB` → `352 MB`** (`~1.05 GB` VRAM saved).
   - Ported WDDM tiered **`SetResidencyPriority`** (`HIGH` for committed RT/DS/FrameGen surfaces & card heaps, `ELEVATED` for UAVs, `LOW` for upload/readback heaps) so WDDM never evicts active framebuffers over PCIe.
   - Defaulted `<= 9 GiB` AMD GPUs to `PreloadNoDepthMode::Drawn` (`~5,300` resident PSOs instead of `~16,800`, saving `~350–400 MB` VRAM) and ported 256 KiB `copyheaps` packing + 32 MiB compact `texheap` blocks.
4. **AMD FSR 3.1 & NVIDIA Subsystem Gating:**
   - Gated DLSS, Streamline, Reflex, `MFGUnlocker.dll`, and NVIDIA `drivercache` trimming behind `is_nvidia`.
   - Added `LARP_FSR_VERSION=3.1` selection (uses FSR `3.1.6` upscaler + FSR `3.1.6` Frame Generation `2x` cleanly on RDNA 2) and guarded `fsrfg.rs` against device-removed crashes.
   - Updated `vodka-launcher` PC Setup checks to recognize AMD RX 6000/7000+ GPUs and recommend `--console series-s` for 8 GB VRAM.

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
   frame_generation = 2x
   reflex = off
   ray_reconstruction = off
   texture_detail = 1 level down
   ```
   *(Switch `upscaler_mode = balanced` if you want higher base FPS in heavy night/city areas.)*
3. Launch via PowerShell:
   ```powershell
   $env:LARP_FSR_PATH = Join-Path $PWD.Path 'fsr'
   $env:LARP_FSR_VERSION = '3.1'
   $env:LARP_RESOLUTION = '1920x1080'
   $env:LARP_PRELOAD_NO_DEPTH = 'drawn'
   .\vodka.exe run "<PATH_TO_GAME>\game_scarlett_master.exe" --execute --console series-s
   ```

---
