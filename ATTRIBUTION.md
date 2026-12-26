# BOBA — Attribution & License

**BOBA** is a custom, offline-hardened Windows x64 D3D12 compatibility runtime and desktop launcher distributed under the **GNU General Public License v3.0 or later** ([`LICENSE`](LICENSE)). Complete corresponding source code is published alongside every binary release under GPLv3 Section 6.

No game files, copyrighted assets, keys, or proprietary vendor runtime DLLs are included in this repository or in BOBA packages. Users must supply their own legally obtained title directory and download official vendor runtimes (D3D12 Agility SDK, SDL3, DLSS, FSR, XeSS) via the launcher's verified SHA-256 runtime installer.

## Upstream Projects & Contributors

BOBA is built upon and selectively adapts open-source GPL-3.0-or-later code from:

- **BOBA contributors**: `Nandagopal-K` (PR `#1` — `v1.0.6` RAM-pressure thrashing fixes and early GPU failure logging).

- **VODKA** (`v0.9.1` + community PRs `#9`, `#56`, `#63`, `#64`, `#65`, `#66`, `#73`, `#74`, `#79`, `#80`, `#81`, `#82`, `#93`, `#96`, `#98` by `skuzadev` and contributors including `oVolkra`, `wh0am-i`, `borxR`, `YCX81`, `CreativeNa`, `megafist-dragon`, `Zedjones`, `rinsrevenge`, `MiB119`, and `itzdaimy`): base D3D12 translation runtime, shader translator, Beer RR integration, F9/F10 overlay, and Tauri v2 desktop launcher.
- **larp-more-better (LMB)** (`larp-more-better/larp-more-better` v0.8.1 + PRs `#219`, `#531`/`#735`, `#673`, `#738`, `#739`, `#740`, `#775`, `#854`, `#855`, `#867`, `#871`, `#873`, `#882`, `#890`, `#891` + `eb5ba056`, built on **larp-frontier** by CuddlyBlanket, with contributions from `EmanuelErnesto`, `davemathews12`, `@xd2333`, `relaymlg`, `ntsthay`, `LaciaMemeFrame`, `Anon0ne`, `Erfan-XRay`, and `affluentlizard`): AVX-512F/AVX2 software occlusion rasterizer (`occlusion.rs`), priority scan / RT collector / `T_Update` HLE optimizations, join-wake optimization, wide-small shadow optimization, per-monitor DPI awareness, event-driven GameInput arrival notifications, DXGI video memory reservation, loaded-texture deduplication, Beer Raw Reflections fixes (bound snapshot view reads), 16-byte pool crash fix (`smallpool.rs`), 8 GB alias-pool heap reuse across settings changes (`poolheap.rs`), chunked mip-compaction slot scanning (`mips/maintenance.rs`), post-warmup late DXIL shedding (`pipeline/make.rs`), single-copy linear Bink video uploads (`texevents.rs`), native ESC pause-menu Exit to Desktop (`native_pause` / `scriptevents.rs`), and opt-in Reflex intra-frame sleep weighting (`LARP_REFLEX_MIN_QUEUE`).
- **PengVIn** (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, v0.3.2, commit `d3d6687c`, GPL-3.0-or-later, by `joshdude` and contributors): AVX2+FMA audio/DSP mixer detours (`LARP_PENGVIN_MIXER`), native job-graph / sphere-culling / bucket-recycling / hash-lookup replacements (`LARP_PENGVIN_JOBS`), AVX2+POPCNT 8-wide object visibility selection & contiguous-run scatter-merge (`LARP_PENGVIN_VISIBILITY`), thread-local `instance_indices` & `coronas` atomic-contention reducers (`LARP_PENGVIN_CONTENTION`), and sharded texture layout cache / diagnostics.
- **Tequila** (`recompdev/tequila` v0.1.0–v0.6.0, GPL-3.0-or-later): Series S manual mip-bias suppression under external upscalers (`LARP_TITLE_MIP_BIAS`), GPU clock keep-awake behind pause menus and black screens (`cardawake.rs`, `LARP_CARD_AWAKE`), scheduling, pipeline retention, and long-frame diagnostics.
- **VIctory Bogdy** (`victory-bogdy-engine` V2.7.0, GPL-3.0): hair sun self-shadowing (`LARP_HAIR_SUN_SHADOW`) and high-resolution waitable timer sleep pacing (`LARP_HIRES_SLEEP`).
- **VIctory** (`Marvisak/VIctory`) and **XCL** (`ivall/xcl`): foundational Xbox Series compatibility layer and title behavior reference.
- **larp (CNF build)** (`roystonfernz21` and contributors) & **Community Enhanced larp** (`gamingwithhomie/larp`): core runtime lineage, save recovery, BC7/buffer/query/VRAM fixes, and screen-effect toggles.
- **LarpCity** (`larpcity/larp`, including `mythical`, `iws322112`, `geektechniquestudios`, `notgoodatstocks`, and community contributors): extensive CPU/GPU/DXR/shader/residency/correctness improvements.
- **LarpCeption** (`larpalpatin/LarpCeption` v2 / REA): dynamic LPT scheduling with ready-phase hoisting, lighting splits, and phase 11 splits (adapted via `larp-frontier` and LMB).
- **Darner** (`TrustNo1/Darner`, incorporating `ZiZc3/VI-Patch` via VIda), `CNF-Mouse-Keyboard`, and `Night6767/NativeKeyboardandMouse`: 1:1 mouse camera, keyboard/mouse bindings, map/menu hooks, and post-processing toggles.
- **VI-Ultrawide** (`outcome/VI-Ultrawide`): built-in ultrawide and arbitrary-resolution support (`crates/larp-ultrawide`).
- **Universal MFG-Unlocker** (`dashdogy/MFG-Unlocker`): downloaded on demand with pinned SHA-256 verification to enable native Streamline DLSS Frame Generation on RTX 20/30/40 GPUs.
- **GIMZZY** (`GimzzyLarpSrcV3.0.0`), **OceanDrive** (`SpaYco/OceanDrive`), **MiniXS** (`Androtim/MiniXS`), **Boxon** (`CaullenOmdahl/Boxon`), **DropItLikeItsHot** (`RicerBoy/DropItLikeItsHot`), **Whiskey** (`nerofrizzy/Whiskey`), **Clancy** (`ka1qux/clancy-larp`, `LinkoArts`), **jaxe** (`MrEikka/jaxe`), and **vodka-rdna** (`VGLALALA/vodka-rdna`): audio crackling fixes, DXCache trimming, async PSO compilation, striped write watching, translation manifest design, XeSS FG, and Radeon shader fixes.

## Third-Party Open-Source Libraries

- **D3D12 Memory Allocator (D3D12MA)** by AMD (MIT)
- **mimalloc** by Microsoft (MIT)
- **iced-x86**, **zlib-rs**, **blake3**, **opus-pure**, **fast-bcpack**, **Tauri** (MIT / Apache-2.0 / BSD-3-Clause / Zlib)
