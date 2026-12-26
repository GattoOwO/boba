# BOBA — Attribution & License

**BOBA** is a custom, offline-hardened Windows x64 D3D12 compatibility runtime and desktop launcher distributed under the **GNU General Public License v3.0 or later** ([`LICENSE`](LICENSE)).

No game files, copyrighted assets, keys, or proprietary vendor runtime DLLs are included in this repository or in BOBA packages. Users must supply their own legally obtained title directory and download official vendor runtimes (D3D12 Agility SDK, SDL3, DLSS, FSR, XeSS) via the launcher's verified SHA-256 runtime installer.

## Upstream Projects & Contributors

BOBA is built upon and selectively adapts open-source GPL-3.0-or-later code from:

- **VODKA** (`skuza-oss/vodka` v0.9.1 + community PRs `#9`, `#56`, `#63`, `#64`, `#65`, `#66`, `#73`, `#74`, `#79`, `#80`, `#81`, `#82`, `#93`, `#96`, `#98` by `skuzadev` and contributors): base D3D12 translation runtime, shader translator, Beer RR integration, F9/F10 overlay, and Tauri v2 desktop launcher.
- **larp-more-better (LMB)** (`larp-more-better/larp-more-better` v0.8.1 + PRs `#531`/`#735`, `#673`, `#738`, `#739`, `#740`, `#775`, `#854`, `#855`, `#867`, `#871`, `#873`, `#882`, `#890`, `#891` + `eb5ba056`, built on **larp-frontier** by CuddlyBlanket, with contributions from `davemathews12`, `@xd2333`, `relaymlg`, `ntsthay`, `LaciaMemeFrame`, `Anon0ne`, and `Erfan-XRay`): AVX-512F/AVX2 software occlusion rasterizer (`occlusion.rs`), priority scan / RT collector / `T_Update` HLE optimizations, join-wake optimization, wide-small shadow optimization, per-monitor DPI awareness, event-driven GameInput arrival notifications, DXGI video memory reservation, loaded-texture deduplication, Beer Raw Reflections fixes (bound snapshot view reads), 16-byte pool crash fix (`smallpool.rs`), 8 GB alias-pool heap reuse across settings changes (`poolheap.rs`), chunked mip-compaction slot scanning (`mips/maintenance.rs`), post-warmup late DXIL shedding (`pipeline/make.rs`), single-copy linear Bink video uploads (`texevents.rs`), native ESC pause-menu Exit to Desktop (`native_pause` / `scriptevents.rs`), and opt-in Reflex intra-frame sleep weighting (`LARP_REFLEX_MIN_QUEUE`).
- **VIctory Bogdy** (`victory-bogdy-engine` V2.7.0, GPL-3.0): hair sun self-shadowing (`LARP_HAIR_SUN_SHADOW`) and high-resolution waitable timer sleep pacing (`LARP_HIRES_SLEEP`).
- **Tequila** (`recompdev/tequila` v0.6.0, GPL-3.0-or-later): Series S manual mip-bias suppression under external upscalers (`LARP_TITLE_MIP_BIAS`) and GPU clock keep-awake behind pause menus and black screens (`cardawake.rs`, `LARP_CARD_AWAKE`).
- **PengVIn** (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, v0.3.2, commit `d3d6687c`, GPL-3.0-or-later, by joshdude and contributors): AVX2+FMA audio/DSP mixer detours (`LARP_PENGVIN_MIXER`), native job-graph / sphere-culling / bucket-recycling / hash-lookup replacements (`LARP_PENGVIN_JOBS`), AVX2+POPCNT 8-wide object visibility selection & contiguous-run scatter-merge (`LARP_PENGVIN_VISIBILITY`), and thread-local `instance_indices` & `coronas` atomic-contention reducers (`LARP_PENGVIN_CONTENTION`).
- **LarpCity** (`larpcity/larp`), **VIctory** (`Marvisak/VIctory`), **Darner**, **VI-Ultrawide**, and all upstream community contributors listed in the source headers.

## Third-Party Open-Source Libraries

- **D3D12 Memory Allocator (D3D12MA)** by AMD (MIT)
- **mimalloc** by Microsoft (MIT)
- **iced-x86**, **zlib-rs**, **blake3**, **Tauri** (MIT / Apache-2.0 / Zlib)
