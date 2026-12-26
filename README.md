# BOBA

**BOBA** is a custom, offline-hardened Windows x64 Direct3D 12 compatibility runtime (`boba.exe`) and desktop launcher (`boba-launcher.exe`) for running an Xbox Series title natively on PC.

Built on the open-source **VODKA** (`v0.9.1`) codebase and enhanced with curated **GPL-3.0-or-later** stability, 8 GB VRAM, frame-pacing, CPU, and quality-of-life improvements from **larp-more-better (LMB)**, **PengVIn**, **Tequila**, **VIctory Bogdy**, **LarpCity**, and the wider community — engineered for smooth gameplay, fast warm starts, and zero-rebuild updates.

> **Legal Notice:** This repository and its release archives contain **no original game files, game code, game assets, keys, saves, shader caches, or proprietary SDK binaries**. Supply your own legally obtained copy of the title and download official vendor runtimes (D3D12 Agility SDK, SDL3, DLSS, FSR, XeSS) via the launcher's SHA-256-verified runtime installer. BOBA is independent of the title's developer and publisher.

---

## Why BOBA?

- **Built-in 1-click GitHub Auto-Updater & Rollback (`boba-launcher.exe`)**
  - Checks [`GattoOwO/boba`](https://github.com/GattoOwO/boba/releases) on startup (with a rate-limit-free `github.com` web & Atom fallback so updates still work behind VPNs or CGNAT).
  - Verifies `SHA256SUMS.txt`, paired `BOBA-BUILD-ID` stamps, and `VS_VERSION_INFO` before atomically updating `boba.exe`, `boba-launcher.exe`, and `shader-replace/`.
  - Preserves your saves, settings, shader cache, vendor DLLs, and game files, and supports rolling back to any earlier BOBA release (`v1.0.0+`).
  - All discontinued third-party update/telemetry endpoints are completely removed.
- **Zero-Rebuild Updates & Faster Warm Shader Loading**
  - `warm-manifest-v2` is keyed to a compile-time SHA-256 hash of shader translation and pipeline ABI sources (`BOBA_PIPELINE_ABI_HASH`) rather than the entire executable, so non-shader BOBA updates reuse your existing shader cache (`shader-key` `50b0c247e2849ec4`) and warm manifest immediately.
  - Warm-start pipeline loading unlocks 6–8+ workers on 16 GB PCs (parking gracefully under RAM pressure), `DiskIndex::scan` scales up to 16 threads, and late post-warmup translated shader DXIL is shed in the background at lowest priority to keep RAM usage flat on long sessions.
- **8 GB GPU & Frame-Time Focus**
  - Direct command-list recording baked in by default (`LARP_DEFER_LISTS=0`, eliminating `thin_wait_ms` stalls) with in-order `raw_reflections` DLSS Ray Reconstruction and glass/water surface guides.
  - Reuses the replaced alias-pool `ID3D12Heap` on settings changes instead of allocating a second 400–950 MB heap beside a still-live one (preventing 3–5 FPS WDDM system-RAM spill on 8 GB cards).
  - Gentler `FgReserve` mip thinning (level 1 instead of 2 while VRAM still has headroom) and chunked 1,024-slot mip-compaction scanning with off-lock drops to prevent streaming lock hitches.
  - Scales the title's 16-byte pool at boot (`LARP_SMALLPOOL_SCALE`, ≤512 KiB) to prevent the ~1-hour `0x80000003` crash at `+0x3e425da`.
- **Universal High-Throughput CPU & Media Builds**
  - Compiled as universal **`x86-64-v3` + Fat-LTO** with runtime **AVX-512F / AVX2+FMA+POPCNT** dispatch across modern AMD and Intel CPUs.
  - Integrates **PengVIn** CPU/audio/visibility/contention passes (`LARP_PENGVIN_*`), AVX-512/AVX2 software occlusion rasterization, `T_Update` HLE, lean join-wake, high-resolution timer sleeps, and single-copy linear Bink video uploads.
- **Everyday Quality of Life**
  - Native **ESC Pause Menu → Exit to Desktop** with Yes/No confirmation, active-save protection, and confirmation-dialog input gating (`LARP_ESC_EXIT`).
  - Built-in ultrawide & any-resolution support (**VI-Ultrawide**), full **DLSS / DLAA / Ray Reconstruction / DLSS Frame Generation (RTX 20/30/40/50) / XeSS / FSR**, 1:1 mouse & keyboard + instant multi-controller support, Photo Mode PNG export, and live **F9** / **F10** overlays.

---

## Quick Start

1. Download **`boba-win64.zip`** and **`SHA256SUMS.txt`** from the [**Latest Release**](https://github.com/GattoOwO/boba/releases/latest).
2. *(Optional)* Verify the archive in PowerShell:
   ```powershell
   Get-FileHash -Algorithm SHA256 .\boba-win64.zip
   ```
3. Extract `boba-win64.zip` into a writable folder **outside** your game directory.
   - *(Optional Portable Mode)* Create an empty file named `boba-portable.txt` next to `boba-launcher.exe` before first launch to keep launcher settings beside the executable.
4. Run **`boba-launcher.exe`**:
   - Point **Settings → Launcher → Folders** at your game directory.
   - Let the launcher automatically install the verified vendor runtimes (**D3D12 Agility SDK**, **DLSS / Streamline / FSR / XeSS**, **SDL3**) under **System → Runtimes**.
   - Pick your console profile & graphics preset under **Settings → Graphics** and resolution/cap under **Settings → Display**, then click **Play**.
5. **Updating & Rollback**: Whenever a new BOBA release drops, `boba-launcher.exe` shows a 1-click **Update & Restart** banner. You can also roll back anytime under **Settings → Launcher → Version → Other versions** — your saves, settings, and shader cache stay untouched.

---

## Requirements

- **OS**: Windows 10 or Windows 11 x64 (Microsoft Edge WebView2 Runtime for `boba-launcher.exe`; `boba.exe` CLI works without WebView2).
- **CPU**: Modern x64 CPU with **AVX2 / `x86-64-v3`** (AVX-512F automatically enabled at runtime where supported).
- **GPU**: Direct3D 12 GPU with Enhanced Barriers, Shader Model 6.6, Resource Binding Tier 3, 32-lane waves, and **8 GB+ VRAM**:
  - **NVIDIA GeForce RTX** (RTX 20 / 30 / 40 / 50 series — primary tested Windows target; DXR hardware ray tracing + DLSS / RR / FG).
  - **AMD Radeon RX 6000+ (RDNA 2+)** — experimental on Windows; start with FSR and Frame Generation off. Selected RX 7000 cards enable the car glass shader by default (`LARP_AMD_GLASS_PREPASS=0` disables it on cards that hang during compilation).
- **Runtimes**: Microsoft Direct3D 12 Agility SDK 1.620.2 beside `boba.exe` (installed automatically by `boba-launcher.exe` or via `scripts/get-runtimes.ps1`).

---

## Controls & In-Game Shortcuts

| Shortcut | Action |
| --- | --- |
| **F9** | Cycle performance overlay (**Off → Compact → Full** frame-time graph & hitch markers) |
| **F10** | Open live in-game settings menu (**Graphics, Display, Controls, Key bindings, Advanced**) — also **View + Menu** on controller |
| **ESC → Exit to Desktop** | Native pause-menu exit with confirmation dialog & active-save guard |
| **F7** | Toggle first-person camera (when enabled in **F10 → Display → Camera**) |
| **F8** | Cycle vehicle camera auto-center (**Auto 1.5 s / Off / Original**) |
| **F6** | Lock / unlock mouse cursor |
| **F5** | Temporarily force on-foot controls |
| **F11** | Dismiss or toggle performance alerts |
| **`[` / `]`** | Decrease / increase mouse aim sensitivity |
| **Alt + Enter** | Toggle borderless fullscreen |

### Mouse, Keyboard & Controllers
- **Extra PC keys**: `H` headlights, `G` quick throw / detonation / landing gear, `X` switch shoulders, `Ctrl` crouch / lean / dive, `RMB` aim from vehicle without braking, `Shift` sprint, `Space` jump / handbrake, `N` horn, `Enter` confirm.
- **Partial trigger pressure (minigames)**: Hold **`U`** (LT) or **`O`** (RT) — add **`Alt`** when needed — and adjust pressure with **`7`/`8`** (LT) or **`9`/`0`** (RT).
- **Slow walk**: Add `Walk = LAlt` (and optional `WalkScale = 0.3`) to `bindings.ini`.
- **Aircraft flight**: Enable **Aircraft bumper yaw** under **F10 → Controls → Aircraft** for classic PC flight keys (`A`/`D` yaw, `Num8`/`Num5` pitch, `Num4`/`Num6` roll, `Space` fire, `G` gear) or controller bumper yaw (`LB`/`RB` or `L1`/`R1`).
- **Controllers**: BOBA merges host slots (XInput / SDL3) and native DualSense / DualShock 4 HID into a single seamless virtual pad — picking up any controller switches immediately (including active-pad rumble routing) and keeps a briefly disconnected controller bound without dropping input.
- **Photo Mode**: Triggering the in-game Photo Mode shutter saves a full-resolution SDR PNG into `<data_dir>\screenshots\` (run `boba.exe config` to print your active data & cache folders).

---

## Graphics, Upscaling, Frame Gen & Mods

- **Upscaling**: Supports **DLSS** (with **DLAA / Native**, Quality, Balanced, Performance, Ultra Performance, plus selectable DLSS model presets), **FSR**, **XeSS**, and the game's native **TAAU**.
- **Ray Reconstruction & Raw Reflections**: Enable **Ray Reconstruction** and optionally **Raw reflections** (`raw_reflections = on`) + **Full-detail reflections** (`full_reflections = on`) on RTX GPUs for cleaner glass/water reflections under BOBA's in-order direct-list path.
- **Frame Generation**:
  - **DLSS Frame Generation (2×–4×) + NVIDIA Reflex**: works natively on RTX 40/50 and on RTX 20/30 via the launcher's SHA-256-verified Streamline + Universal MFG-Unlocker integration.
  - **XeSS Frame Generation (2×)** and **FSR Frame Generation (2×)** are also available under **Settings → Graphics**.
- **Ultrawide**: Built-in **VI-Ultrawide** applies aspect and HUD fixes automatically for 24 aspect-grouped resolutions (16:9, 16:10, 21:9, 32:9, 3:2, 4:3) or custom `ultrawide\uw-options.ini` (`LARP_ULTRAWIDE=1`).
- **HDR**: Enable HDR in Windows and **Settings → Display**, then tune **Peak brightness**, **Black level**, **Picture brightness**, and **HUD brightness** live in **F10 → Display → Brightness and HDR**.
- **Effects**: Live toggles for **Motion blur**, **Depth of field**, **Colour filter** (0–100%), **Vignette**, **Aim & speed vignette**, **Dark screen edges**, **Heat haze**, and **Rain fix**.
- **Mods**: Drop trusted `.dll` / `.asi` files into `mods\` beside `boba.exe` and toggle them in **Mods → Folders** (or use `LARP_MODS_DIR` / `LARP_NO_MODS=1`).

---

## Command-Line Usage & Useful Environment Variables

Run directly from PowerShell in your extracted BOBA folder:

```powershell
# Download verified official vendor runtimes (or use boba-launcher.exe -> System -> Runtimes)
.\scripts\get-runtimes.ps1 -Components D3D12,DLSS,Streamline,MFG,FSR,SDL3

# Inspect active data/cache paths or verify shader-cache compatibility key
.\boba.exe config
.\boba.exe shader-key

# Optional: pre-translate shaders offline before launching
.\boba.exe prepare-shaders 'F:\Games\Xbox Series Title' --prepare-mode full

# Launch directly
$env:LARP_DLSS_PATH = Join-Path $PWD.Path 'dlss'
$env:LARP_STREAMLINE_DIR = Join-Path $PWD.Path 'streamline'
$env:LARP_RESOLUTION = '1920x1080'
$env:LARP_FRAME_RATE = '60'
.\boba.exe run 'F:\Games\Xbox Series Title\game_scarlett_master.exe' --execute --console series-s
```

### Key BOBA & Troubleshooting Switches
All of the switches below preserve your shader cache and `warm-manifest-v2`:

| Variable | Default | Effect |
| --- | --- | --- |
| `LARP_DEFER_LISTS` | `0` | Direct command-list recording (`0`, avoids `thin_wait_ms` spikes); set `1` for legacy deferred thin lists. |
| `LARP_SMALLPOOL_SCALE` | `4` | Scales the title's 16-byte pool (`2`–`64`, `0`/`1`/`off` disables) to prevent the ~1-hour `+0x3e425da` crash. |
| `LARP_ESC_EXIT` | `1` | Native ESC pause-menu **Exit to Desktop** with confirmation dialog (`0` disables). |
| `LARP_STREAM_OUTPUT_DETAIL` | auto (`≥11 GiB`) | Stream textures for output resolution behind an upscaler (`1` forces on for 8 GB cards at extra VRAM cost). |
| `LARP_REFLEX_MIN_QUEUE` | `0` | Opt-in NVAPI `bUseMinQueueTime` intra-frame submission sleep weighting (`1` enables for A/B testing on NVIDIA). |
| `LARP_PENGVIN_MIXER` / `_JOBS` / `_VISIBILITY` / `_CONTENTION` | `1` | Independently toggle BOBA's ported PengVIn audio/CPU/visibility/contention fast paths (`0` disables). |
| `LARP_TUPDATE_HLE` / `LARP_JOIN_WAKE_LEAN` / `LARP_HIRES_SLEEP` | `1` | Independently toggle BOBA's baked-in smoothness fast paths (`0` disables). |
| `LARP_HITCH_MS` | `65` | Frame-interval threshold (ms) logged in `game.log`; set `0` to silence hitch logs (`LARP_LOG_HITCH_DETAIL=1` adds phase breakdowns). |
| `LARP_D3D12_DRED` | off (`hw` after crash) | Set `hw` to collect GPU hardware crash breadcrumbs on repeatable device-removed crashes. |
| `LARP_DATA_DIR` / `LARP_CACHE_DIR` | `%LOCALAPPDATA%\larp\...` | Override data (saves/settings/screenshots) and shader-cache directories. |

---

## Building from Source

### Prerequisites
- Rust toolchain (pinned in `rust-toolchain.toml`) via `rustup`
- Visual Studio Build Tools (Desktop development with C++ x64 + Windows 10/11 SDK)
- x64 DirectX Shader Compiler (`dxc.exe`, auto-detected from Windows Kits or override via `$env:DXC`)
- Node.js + npm (for building the Tauri v2 launcher UI)

### Build Commands (PowerShell)

```powershell
# Run workspace tests
cargo test -p larp-game --lib
cargo test -p larp-hle --lib
cargo test -p larp-gpu --lib
cargo test -p larp

# Build universal x86-64-v3 + Fat-LTO runtime & launcher with paired BOBA-BUILD-ID
$env:RUSTFLAGS = '-C target-cpu=x86-64-v3'
$env:VODKA_BUILD_ID = "$(git rev-parse --short=12 HEAD)-$(Get-Date -Format 'yyyyMMddHHmmss')"

Push-Location launcher; npm.cmd run build; Pop-Location
cargo build --release -p larp
Push-Location launcher\src-tauri; cargo build --release; Pop-Location
```

Outputs are written to `target\release\boba.exe`, `launcher\src-tauri\target\release\boba-launcher.exe`, and `target\shader-replace\`. Keep `shader-replace\` beside `boba.exe` whenever moving a build.

---

## License & Attribution

BOBA is licensed under the **GNU General Public License v3.0 or later** ([`LICENSE`](LICENSE)). Complete corresponding source code is published alongside every binary release in compliance with GPLv3 Section 6.

BOBA builds on and credits the open-source work of **VODKA** (`v0.9.1`), **larp-more-better (LMB)** (`v0.8.1` + community PRs), **PengVIn**, **Tequila**, **VIctory Bogdy**, **LarpCity**, **VIctory**, **XCL**, **Darner**, **VI-Ultrawide**, **Universal MFG-Unlocker**, **OceanDrive**, **GIMZZY**, **MiniXS**, **Boxon**, **Clancy**, **jaxe**, **LarpCeption**, **larp-frontier**, and all upstream contributors. See [**ATTRIBUTION.md**](ATTRIBUTION.md) for the complete attribution list.
