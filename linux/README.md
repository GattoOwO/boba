# BOBA on Linux (experimental)

Windows and Linux share one Tauri desktop launcher. On Linux, run the native `boba-launcher` directly from the extracted package. It starts the Windows runtime (`boba.exe`) with [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) and Proton, or with a configured Wine prefix. The scripts launch the command-line runtime directly. They do not require WebView2 or a Windows installer. Direct3D 12 runs through [vkd3d-proton](https://github.com/HansKristian-Work/vkd3d-proton). Skip the Windows Agility SDK download on Linux.

You need an `x86-64-v3` CPU with AVX2, a current 64-bit Vulkan driver, a supported GPU, and your own game files. Check `vulkaninfo --summary` for the hardware GPU before troubleshooting BOBA. A software renderer is unsuitable. Earlier community reports confirmed gameplay on NVIDIA with GE-Proton 11-17; other drivers, GPUs, and releases require testing.

## Desktop quick start

Use a graphical Linux session with GTK 3, WebKitGTK 4.1, desktop fonts, and `xdg-utils` for opening folders and links. On Ubuntu 22.04 the runtime packages include `libgtk-3-0` and `libwebkit2gtk-4.1-0`. Keep `boba-launcher`, `boba.exe`, `linux/`, and `shader-replace/` together.

1. Install Bash, coreutils, grep, curl, cabextract, [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher), and a recent [GE-Proton](https://github.com/GloriousEggroll/proton-ge-custom) or Proton Experimental. For plain Wine, see [Existing Wine installation](#existing-wine-installation).
2. Download the Linux release archive and `SHA256SUMS.txt` from the same release (or build from source below). Verify the SHA-256 checksum, then extract into a new, writable directory on a Linux filesystem apart from your game files and launch `./boba-launcher`.
3. Choose the game executable, its folder, or the parent of a `game/` subdirectory.
4. Open **System** and select your **Runner**. Start with **Proton**, **Series S**, and frame generation **Off**. Automatic discovery prefers the newest GE-Proton 11-16 or later, then older GE releases, then Proton Experimental. Under **Runner paths**, you can select the folder containing `proton` or the Wine executable and set a separate prefix for each runner.
5. Select **Check setup**. If the compiler is missing, choose **Install shader compiler…**, review the Microsoft Windows SDK license, and confirm the download. The launcher verifies the cabinet and DLL before installation.
6. Use **Prepare shaders** before the first session (**Full**, **Balanced**, or **Fast**). The first run can take a while as umu initializes the prefix and downloads its Steam runtime.
7. Choose **Play**. Close the game normally before exiting the launcher. Check **Logs** for skips or failures, and review personal paths before sharing.

Use **Saves** to import existing saves, back up current progress, or restore a backup. In **Settings**, **Create shortcut** writes a quick-play `.desktop` entry that runs this installation with `--play`. Remove it before moving the installation and recreate it afterwards.

For portable settings, create `boba-portable.txt` beside the launcher before first use. **Inherit** preserves environment variables and in-game settings. Explicit graphics overrides pin the corresponding F10 settings until you switch back to **Inherit**. An exported `WINEPREFIX` applies only to the runner selected by `VODKA_RUNNER` in the shell (`proton` by default).

Linux updates are manual: extract the new package into a fresh folder, keep your configuration, prefixes, saves, and cache, then repeat the setup checks. If the previous installation is still present and the launcher reports a different core, choose **Use bundled core** to select the new copy of `boba.exe`.

## Terminal quick start with Proton

1. Download `boba-win64.zip` and `SHA256SUMS.txt` from the [**Releases**](https://github.com/GattoOwO/boba/releases/latest) page. Verify `sha256sum boba-win64.zip`, extract into a new writable folder on a Linux filesystem separate from the game, and open a terminal there.
2. Install Bash, coreutils, curl, cabextract, and `umu-launcher`, plus a recent [GE-Proton](https://github.com/GloriousEggroll/proton-ge-custom) or Proton Experimental. To pick a specific install, export `PROTONPATH="$HOME/.local/share/Steam/steamapps/common/Proton - Experimental"`.
3. Review the Microsoft Windows SDK license, then run the compiler helper below. It verifies the SHA-256 of both the cabinet and DLL and places `d3dcompiler_47.dll` beside `boba.exe`.
4. Run the checks and substitute your game path below.

```bash
bash linux/setup.sh --install-compiler
bash linux/setup.sh --check
bash linux/run.sh --config
bash linux/run.sh --dry-run "/path/to/title" -- --console series-s
bash linux/run.sh --prepare full "/path/to/title"
LARP_FRAME_GENERATION=off bash linux/run.sh "/path/to/title" -- --console series-s
```

**Only the last command starts gameplay.** Substitute `balanced` or `fast` for `full` to change preparation mode. `setup.sh --check` checks local files and tools; `run.sh --print-env "/path/to/title"` previews the command without starting a runner.

## Existing Wine installation

Use a dedicated, initialized 64-bit prefix with the standard `Z:` mapping to `/`. Configure x64 **vkd3d-proton** (`d3d12.dll`, `d3d12core.dll`) and **[DXVK](https://github.com/doitsujin/dxvk)** (`dxgi.dll`) in the prefix's `drive_c/windows/system32`, or put the three trusted x64 DLLs next to `boba.exe`. Wine's built-ins alone are insufficient. Do not mix the same prefix between plain Wine and Proton.

```bash
export VODKA_RUNNER=wine
export WINEPREFIX="$HOME/.local/share/boba/wine"
# If needed, select an executable with export WINE=/absolute/path/to/wine
```

## Graphics and optional libraries

Portable archives do not bundle optional GPU runtimes. Auto uses DLSS where available, then FSR, then the game's own upscaler. For FSR, point `LARP_FSR_PATH` to a folder containing matching Windows x64 `amd_fidelityfx_loader_dx12.dll` and `amd_fidelityfx_upscaler_dx12.dll`. The wrapper converts absolute Linux paths in `LARP_DLSS_PATH`, `LARP_STREAMLINE_DIR`, `LARP_XESS_PATH`, `LARP_SDL_PATH`, `LARP_MODS_DIR`, and `LARP_MNK_BINDINGS`.

The graphics driver must expose Shader Model 6.6 and enhanced barriers through `vkd3d-proton`. Steam Deck and integrated GPUs are unverified.

## Paths, options and troubleshooting

- If the window does not open, run `./boba-launcher` from a terminal in your graphical session and check `ldd ./boba-launcher | grep 'not found'` (GTK 3, WebKitGTK 4.1, `/usr/bin/xdg-open`).
- If the launcher window stays black with `Failed to create GBM buffer …: Invalid argument` on NVIDIA X11, the launcher defaults `WEBKIT_DISABLE_DMABUF_RENDERER=1` automatically; export it yourself to override.
- Set `LARP_LINUX_DATA`, `LARP_LINUX_CACHE`, and `WINEPREFIX` (or `LARP_DATA_DIR` / `LARP_CACHE_DIR`) to absolute Linux directories to override default save/cache locations. Keep saves, prefix, and cache separate and outside the source tree.
- Set `LARP_GAME_EXE` to reuse a game path, and pass runtime options after `--`.
- Under Proton, `run.sh` writes a separate runtime log (set `LARP_LOG_FILE=` to disable, or set `LARP_LOG_FILE` to an absolute file path in a writable directory).
- If the log says `Load4` is missing on `RWByteAddressBuffer` while compiling `copies of positions`, verify `d3dcompiler_47.dll` with `bash linux/setup.sh --check` (expected SHA-256: `3e56c1a0867aa04cbca948b3664fcac5d51275865cd044a45a3fd6ce636ee914`).
- For a `vkd3d-proton` shader translation failure, try the experimental `LARP_LOOP_SHAPE=1` (changes shader translation and may rebuild caches; unset to restore the default).
- On Wayland compositors where Wine exits with `X Error of failed request: BadRRCrtc` under XWayland, try `env -u DISPLAY VODKA_RUNNER=wine bash linux/run.sh "/path/to/title"`, or `PROTON_ENABLE_WAYLAND=1` on Proton builds that support native Wayland.
- If the log reports `the host GPU has no mesh shaders` on a Vulkan driver that exposes `VK_EXT_mesh_shader`, note that `vkd3d-proton` masks `VK_EXT_mesh_shader` whenever `VK_KHR_fragment_shader_barycentric` is unavailable unless its `MESH_SHADER_WITHOUT_BARYCENTRICS` workaround applies.

## Build from a source checkout

`linux/build.sh` cross-compiles the Windows runtime using `rustup`, [cargo-xwin](https://github.com/rust-cross/cargo-xwin), LLVM (`clang-cl`, `llvm-lib`, `lld-link`), and the Linux [DirectX Shader Compiler](https://github.com/microsoft/DirectXShaderCompiler/releases):

```bash
bash linux/build.sh --check-deps
bash linux/build.sh
```

The executable goes to `target/x86_64-pc-windows-msvc/release/boba.exe` and compiled shaders go to `target/shader-replace/`. Run `bash linux/tests/launcher.sh` for offline wrapper tests.

### Building the shared launcher

On x86-64 Ubuntu 22.04 with the pinned Rust toolchain, Node.js, and GTK/WebKitGTK dev libraries, run `bash linux/build-native.sh`. Set `VODKA_BUILD_ID` to match an existing Windows build ID before running the script. Run `python3 -B -m unittest discover -s linux/tests` for archive checks and `cargo test --locked --manifest-path launcher/src-tauri/Cargo.toml` for launcher unit tests.

*Upstream Linux credits (inherited from VODKA & LarpCity): `HadesX23` (GE-Proton selection), `XiRIseven` (Proton launch flow, compiler source, Opus cross-build fixes, NVIDIA testing), [LarpCity](https://github.com/larpcity/larp) (original Linux scripts), `portastorta` (independent build testing), and `theolindqvistcode` (Wine GPU and shader investigations).*
