# BOBA — Attribution & License

**BOBA** is a custom, offline-hardened Windows x64 Native PC Engine, D3D12 compatibility runtime, and desktop launcher distributed under the **GNU General Public License v3.0 or later** ([`LICENSE`](LICENSE)). Complete corresponding source code is published alongside every binary release under GPLv3 Section 6.

No game files, copyrighted assets, keys, or proprietary vendor runtime DLLs are included in this repository or in BOBA packages. Users must supply their own legally obtained title directory and download official vendor runtimes (D3D12 Agility SDK, SDL3, DLSS, FSR, XeSS) via the launcher's verified SHA-256 runtime installer.

## Upstream Projects & Contributors

BOBA v2.0.0 is built upon and selectively adapts open-source GPL-3.0-or-later code from:

- **Hustler** (`CoinTosser`, GPL-3.0-or-later): foundational Native PC-program and direct D3D12 PC-renderer architecture (`native/`).
- **Darner** (`git.gtahub.st/TrustNo1/Darner`, `C-GDev`, `trustno1-coder`, `Baphomet's agent`, `Jesper`, `Scully`, `Avngr001`, `MochaMishu`, `relaymlg`, `hingeowl`, and contributors, GPL-3.0-or-later): Native PC-renderer & system evolution, 8 GB full-card 5-second spare empty texture heap retention (`738fa44`), short & long recording job priority raise (`878edf25`, Baphomet's agent), async background texture heap residency (`529881d`), NVIDIA driver profile `PREFERRED_PSTATE_PREFER_MAX` (`0x1057_EB71`) + shader heap (`nvprofile.rs`), `LARP_CARD_RESERVE_MB` VRAM headroom override (`b45c602`), retail shared-shader use-after-free guard (`shared_shader.rs`), streaming upload-queue empty-list guard (`uploads.rs`), and Native startup/packaging (`apps/darner/src/native.rs`).
- **Tequila** (`github.com/recompdev/tequila` v1.0.0 `4d901129a0`, `recompdev`, `Ememas07`, `albiiced`, `zadyma`, `Marc Mas`, `jorjanion`, `letilav0`, `Coalmeow`, `ALei2310`, and contributors, GPL-3.0-or-later): Native+Classic `larp` workspace integration, `crates/larp-archive`, `crates/larp-pack`, 515+ optimized replacement shaders + DXIL compiler passes (`mesh_fold_v2`, `cbv_remat`, `flm3`, `half_lanes`, `pressure`, `lds_preload`, `rt_opaque`, `ab5455fc6abb804f` 3× faster colored-caster sun shadows), RTX 50 Blackwell sky/cloud/fog block fix, hybrid-CPU streaming read-worker cap (`c174109b`), full-detail reflections upscale fix (`65f25c22`), map frame-rate fix (`53c46621`), Native engine CPU optimizations (`futex.rs`, `hotspots.rs`, `spins.rs`, `joinwake.rs`, `jobpool.rs`, `fast_startup.rs`), file texture heap compaction (`b08df173`), D3DSCache truncation retention (`ea419880`), Path Tracing & DLSS 5 Force On, XeSS/XeMFG, and Tauri v2 Liquid Glass launcher.
- **VODKA** (`v0.9.1` by `skuzadev` and community contributors): base D3D12 compatibility runtime, shader translator, Beer RR integration, and Tauri v2 launcher foundation.
- **BOBA contributors**: `Nandagopal-K` (PR `#1`).
- **larp-more-better (LMB)** (`larp-more-better/larp-more-better` v0.8.1 `82a3657af3`, built on **larp-frontier** by CuddlyBlanket, with contributors) & **PengVIn** (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b` v0.3.3 `868b0c82`, `joshdude`, `lobo` & contributors, GPL-3.0-or-later): AVX-512F/AVX2+FMA software occlusion rasterizer (`occlusion.rs`) and 14 zero-visual-loss Native Title-CPU engines (`pengvin_opt`: visibility, draw_order, native_jobs, sweeps_spheres, claims, contention, simulation, chores, batches, mixer, mixer_chains, texture_table, ccd_pair_lookup, skeleton_bone_lookup), plus Classic fallback engine optimizations.
- **VIctory Bogdy** (`ByBogdy`, `EmoIce`, `Habluer`), **VIctory** (`Marvisak/VIctory`), **XCL** (`ivall/xcl`), **LarpCity**, **LarpCeption**, **VI-Ultrawide**, **Universal MFG-Unlocker** (`dashdogy`), and **vodka-rdna**: Classic engine optimizations, shader passes, ultrawide support, and compatibility work preserved in the Classic fallback engine and `boba-classic-v1.1.2` branch.

## Third-Party Open-Source Libraries

- **D3D12 Memory Allocator (D3D12MA)** by AMD (MIT)
- **mimalloc** by Microsoft (MIT)
- **iced-x86**, **zlib-rs**, **blake3**, **opus-pure**, **fast-bcpack**, **flate2**, **Tauri** (MIT / Apache-2.0 / BSD-3-Clause / Zlib)

- **Tequila v1.0.0** community and team contributions (all GPL-3.0-or-later):
  - **recompdev**, **Marc Mas**, and **thefrizzynero**: RenoDX.4 & Native LUT integration, 22 Native LOD/anti-pop-in/VRAM governor/CPU/GPU/RT/15-shader optimizations (`tequila-dev#157`–`#178`), release engineering, cross-review hardening, Playtime toggles, multi-monitor `LARP_DISPLAY`, custom `WxH` resolutions, hardened Version Rollback, launch command preview, direct `--play` shortcut, and 15-locale polish.
  - **Kole** (`Ememas07/tequila` #43, #45, #46, #47, #50, #51, #52, #53, #54, #55): pause map `Space` stars and cursor markers, TrueKeys pressure bar lock preservation, RTX 50 616–620 shadow shader fallbacks, NVIDIA implicit shader cache probe fix, F9 panel side tooltip, VISE plugin conflict naming, vehicle radio keyboard prompts, aircraft flight key prompts, F9 non-turbo CPU readings, and F10 vibration/trigger strength controls.
  - **albiiced** (`Ememas07/tequila` #41, #56, #57, #58): post-hook `title_watch`, Native-aware FasterMP/SixM hosts and guard skips, in-place `GameInput` mod shim, and Mod Manager fast large-library scanning, compact Undo history, and safe orphan GC.
  - **xalow**: discovered and measured the Windows Developer Mode NVIDIA shader-cache probe stalls fixed in `Ememas07#47`.
  - **MochaMishu** (**LarpSandwich Native**), **TrustNo1** (**Darner** #1229, #1273, #1346, #1350, #1364, `738fa445`, `ef80b712`/`e2862ff6`), **VK** (**skuzadev**), **grosterr**, and **sanleesam**: tree reach/imposter transitions, 16-step rotating LOD crossfade, 250 ms mip fade, WDDM D3DKMT residency & VRAM governor, visible-list guard, early cmdlist handover, Ray Reconstruction 32+ jitter & no auto exposure, Steady Indirect Light far ceilings, AMD 8-cell light-probe loop, non-RT light culling, dynamic BLAS scratch & unpacked IB caches, 5 s spare file-texture heap retention, and AMD graphics-queue layout retention.
  - **sikrohytv125** (`#314`): full 16:9 Ultrawide HUD, menus, films, credits, title cards, scopes/binoculars, mini-games (`larp-wide`), and `hud_placement`.
  - **RenoDX** (**clshortfuse**, `#191`), **dd-drs** (`#359` power cables), **MagdalenaBaie** (`#392` warm LIFO wakes, in-place barriers, batched view sweep, guarded RAM/priority policies), **onydhserf** (`Ememas07#42` low-RAM compute retention), **nbidal18** (`Ememas07#26` dusk matte light), **r3d** (`larp-more-better`), **808squigg** (`Fidelity`), **Rahkiin27**, **Ravan404**, **jorjanion**, **ardu01** (`#449` deep texture-queue pacing), **ranyery** (`recompdev#504` RTX 50 3x/4x MFG tick hold), **albiiced** (`Ememas07#102` Streamline solo-frame wait skip), **trustno1-coder** (`Darner` `fdfb78aa` / `recompdev#482` Ray Reconstruction retired-texture guard), **schema-naps**, **linx** (**WaterFB**), and **VISE v1.2.1**.
  - **Tier A & B upstream launch fixes & optimizations (GPL-3.0-or-later):** **kole07139** (`Ememas07/tequila` `#73` Radeon RT local shadows hang guard, `#74` DLSS FG 15-FPS lock fix, `#75` Max RT reflection hit list in VRAM), **Edward Nygma** (diagnosed, fixed, and measured the reflection hit-list VRAM placement / HDMI Dolby Atmos dropout issue), **Elinchi** (`recompdev/tequila#455` missing object-part crash guard at `+0xF4E711`), **Me** (`Darner` `#1383` task-queue shutdown race, `#1384` zero-filled past-EOF reads, `#1385` missing-monitor guard), **Avngr001** (`Darner#1407` fewer new RT file structures per frame & `5c4ab2d7` Low-RT 500 MiB structure limit), **BadmanMassive** (`recompdev/tequila#450`), and **Sebastiannnnnnnnnnnnnnnn** (`recompdev/tequila` `#398` O(1) `SlotIndex`, `#404` AVX-512F shadow-buffer diff scan, `#406` 32-shard `textures::live` `LiveTable`).

## AMD Anti-Lag 2 SDK

Native uses `ffx_antilag2_dx12.h` from AMD under the MIT license.

Copyright (c) 2024 Advanced Micro Devices, Inc. All rights reserved.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:
The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
THE SOFTWARE.
