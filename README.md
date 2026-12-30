# BOBA

**BOBA** is a custom, offline-hardened Windows x64 **Native PC Engine** and Direct3D 12 runtime (`boba.exe` / `vodka.exe`) with a matching desktop launcher (`boba-launcher.exe`) for running the title natively on Windows.

Built on the open-source **GPL-3.0-or-later** **Hustler / Darner / Tequila Native** PC-program & PC-renderer architecture (`native/`), **BOBA v2.0.0** combines **Tequila v1.0.0**'s Native + Classic workspace (RenoDX.4, 515+ optimized shaders, 22 Native optimizations, RTX 50 Blackwell fixes, hybrid-CPU streaming worker cap, full-detail reflections & anti-pop-in improvements, full Ultrawide HUD) with **15 zero-visual-loss PengVIn `v0.3.3` Native Title-CPU engines** (AVX-512F/AVX2+FMA software occlusion + 14 CPU passes), **Direct NGX DLSS Frame Generation overlap & flush pacing**, **8 GB VRAM full-resolution texture preservation**, **Darner**'s spare-heap retention (`738fa44`), async background texture heap residency (`529881d`), NVIDIA **Prefer Maximum Performance** driver profile (`0x1057_EB71`), `LARP_CARD_RESERVE_MB` headroom tuning, 80 ms async audio decode-ahead, and retail crash guards — defaulting straight to **Native** with automatic Classic fallback (`LARP_ENGINE=classic`).

> **Legal Notice:** This repository and its release archives contain **no original game files, game code, game assets, keys, saves, shader caches, or proprietary SDK binaries**. Supply your own legally obtained copy of the title and download official vendor runtimes (D3D12 Agility SDK, SDL3, DLSS, FSR, XeSS) via the launcher's SHA-256-verified runtime installer. BOBA is independent of the title's developer and publisher.

---

## Why BOBA v2.0.0 (Native)?

- **Native PC Program & Direct D3D12 Renderer (Default Engine)**
  - Patches a local copy of the title's executable with native Windows imports and hooks the engine renderer entry points straight into Windows Direct3D 12 (SM 6.6 + mesh shaders) via pre-built `render.pack` + `render.pipelines`.
  - Eliminates Classic's CPU D3D12.X command-buffer translation (`prep_ms`), TLS rewriting, and HLE thunk overhead for dramatically higher downtown frame rates and tighter 1% lows, while keeping **Classic** as an automatic or manual fallback (`LARP_ENGINE=classic`).
- **15 Zero-Visual-Loss Native Title-CPU Engines (PengVIn `v0.3.3` Port)**
  - Runs an AVX-512F / AVX2+FMA software occlusion rasterizer plus 14 retail-verified Title-CPU engines (`visibility`, `draw_order` O(n) radix sort & hash join, `native_jobs`, `sweeps_spheres`, `claims`, `contention`, `simulation`, `chores`, `batches`, `mixer`, `mixer_chains`, `texture_table`, `ccd_pair_lookup`, `skeleton_bone_lookup`) directly in Native with zero visual degradation and zero shader invalidation.
- **Smooth Direct NGX Frame Generation & Audio Pacing**
  - Enables overlapped frame-generation pacing (`patient = true`) for Direct NGX `Generator::Dlss` and spaces generated frames cleanly after flushed real frames, cutting FG 2x step-to-step frame-time jitter under dense downtown load.
  - Uses 80 ms async audio decode-ahead (`LARP_AUDIO_BUFFER_MS=0` reverts) to stop streaming-load voice underruns with zero added playback latency, and restricts short-job `THREAD_PRIORITY_HIGHEST` boosts to `> 16`-thread CPUs so 8C/16T laptops keep OS/present/audio threads responsive.
- **8 GB Laptop & Desktop GPU Optimizations (Tequila v1.0.0 + Darner + BOBA)**
  - **8 GB full-resolution texture preservation (`pressure.rs`):** Separates 6 GB vs 8 GB VRAM curves to follow real DXGI budget with a 96 MiB warm texture floor while `>= 512 MiB` is free, avoiding unnecessary texture mip-thinning and WDDM demotions.
  - **5-second spare empty texture heap retention (`738fa44` + `URGENT` OOM safety valve):** Keeps one emptied standard-size texture heap alive for 5 seconds on full cards instead of thrashing Windows WDDM ~200x/min, draining immediately if VRAM headroom drops below `URGENT`.
  - **Async background texture heap residency (`529881d`, `LARP_PC_ASYNC_HEAP`):** Creates GPU-local texture heaps with `D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT` and queues `EnqueueMakeResident` asynchronously on the copy queue to eliminate main-thread WDDM paging hitches during fast driving.
  - **NVIDIA Driver Profile (`driver_profile.rs` + `boba nvprofile`):** Configures **Prefer Maximum Performance** (`0x1057_EB71=1`), **Shader Heap** (`0x001A_BC0F`, 1-2 GiB), **Resizable BAR**, and isolated 16 GiB DXCache.
  - **Tequila v1.0.0 Fixes & Visual Polish:** Includes RenoDX.4 & Native LUT support, RTX 50 Blackwell shadow/sky/cloud fixes, hybrid-CPU read-worker cap, full-detail reflections upscale fix, tree reach / 16-step rotating LOD crossfade / 250 ms mip fade, map FPS fix, file texture heap compaction, D3DSCache truncation retention, plus pre-launch fixes for DLSS FG 15-FPS lock (`Ememas07#74`), AMD Radeon RT local-shadow hangs (`Ememas07#73`), Max RT reflection hit list in VRAM (`Ememas07#75`), Low-RT crowd BLAS room (`#450`), RT file-structure pacing (`Darner#1407`), deep texture-queue pacing (`#449`), AVX-512F buffer diff (`#404`), 32-shard `textures::live` (`#406`), O(1) `SlotIndex` (`#398`), missing-part crash guard (`#455`), and `Darner#1383/#1384/#1385` stability guards.
- **Offline-Hardened BOBA Launcher & Auto-Updater (`boba-launcher.exe`)**
  - Defaults to **Native**, checks [`GattoOwO/boba`](https://github.com/GattoOwO/boba/releases) only, verifies `SHA256SUMS.txt`, strips upstream donation/third-party redirect links, and disables unrequested remote Discord config fetches.
  - Preserves your existing saves and `settings.ini` under `%LOCALAPPDATA%\larp\data\7952987A` untouched (accepting retired BOBA 1.x keys cleanly without warnings).

---

## Quick Start

1. Download **`boba-win64.zip`** and **`SHA256SUMS.txt`** from the [**Latest Release**](https://github.com/GattoOwO/boba/releases/latest) (or build from source below).
2. Extract into a writable folder **outside** your game directory.
3. Run **`boba-launcher.exe`** (or launch `vodka.exe` / `boba.exe` via your preferred launcher):
   - *(Recommended once on NVIDIA GPUs)* Run `boba.exe nvprofile` from an Administrator PowerShell window (or click **Apply NVIDIA profile** in Launcher -> PC Setup) to apply **Prefer Maximum Performance** + **Shader Heap** + isolated DXCache.
   - First Native start builds `native\render.pack` once from your own title files and warms driver pipelines automatically using your existing pipeline history. All subsequent starts boot straight into Native.
   - To force Classic mode for comparison or on GPUs without mesh shaders, set `LARP_ENGINE=classic` or select **Classic** in BOBA Launcher.

---

## Requirements

- **OS**: Windows 10 or Windows 11 x64.
- **GPU (Native)**: Direct3D 12 GPU with **Mesh Shaders**, Shader Model 6.6, Enhanced Barriers, and 8 GB+ VRAM (NVIDIA GTX 16 / RTX 20/30/40/50, AMD RX 6000+, Intel Arc). Older GPUs fall back automatically to Classic.
- **Runtimes**: Microsoft Direct3D 12 Agility SDK 1.620.2 (`D3D12\D3D12Core.dll`, embedded inside `boba.exe` and auto-deployed beside it), plus official vendor DLSS/FSR/XeSS/SDL3 DLLs via the launcher.

---

## Building from Source

```powershell
# 1. Build the embedded Native PC engine library & program builder (separate lib and bin invocations)
cargo build --manifest-path native/Cargo.toml --release --locked -p tequila-game --lib
cargo build --manifest-path native/Cargo.toml --release --locked -p tequila-game --bin tequila-native

# 2. Build boba.exe with Native embedded (+ pipeline list and Agility SDK D3D12Core.dll if present)
$env:TEQUILA_NATIVE_DIR = "$PWD\native\target\release"
$env:TEQUILA_NATIVE_LIST = "$PWD\apps\larp\src\native\more.pipelines"
# Optional: $env:TEQUILA_NATIVE_D3D12 = "$PWD\path\to\D3D12Core.dll"
cargo build --release --locked --bin boba

# 3. Build boba-launcher.exe
Push-Location launcher
npm.cmd run build
cargo build --release --manifest-path src-tauri\Cargo.toml
Pop-Location
```
