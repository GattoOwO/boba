//! OptiScaler v10 + `dlssg-to-xefg` + Intel XeSS Multi-Frame Generation (2x–6x) for NVIDIA RTX 20/30 GPUs.
//!
//! Layout placed beside the target executable (`tequila.exe` for Classic, `native/tequila_native.exe` for Native):
//!
//! - `dxgi.dll` (copy of `OptiScaler.dll` — conflict-free with Tequila's `xinput1_4.dll` / `winmm.dll` / `dinput8.dll` / `version.dll` mod proxies)
//! - `OptiScaler.ini` (configured with `FGInput=nvngxfg`, `FGNvngxReplacement=dlssg-to-xefg`, and `InterpolationCount = multiplier - 1`)
//! - `OptiScaler\libxess_fg.dll` & `OptiScaler\libxell.dll` (reused from Tequila's existing `xess` runtime)
//! - `OptiScaler\custom\dlssg-to-xefg\dlssg\dlssg_to_xefg_intel_is_better.dll` (from `FakeMichau/dlssg-to-xefg`)
//! - `OptiScaler\.tequila-optiscaler-xefg.txt` (ownership marker listing every file Tequila wrote)
//!
//! Every file written by Tequila is recorded in the marker file. Player-owned `dxgi.dll`, `OptiScaler.ini`, or
//! `OptiScaler\` files are never overwritten or deleted. Turning this mode off removes every marked file and any
//! subdirectories left empty.

use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use tempfile::NamedTempFile;

pub const PROXY_DLL: &str = "dxgi.dll";
pub const CONFIG_FILE: &str = "OptiScaler.ini";
pub const OPTI_FOLDER: &str = "OptiScaler";
pub const MARKER_NAME: &str = ".tequila-optiscaler-xefg.txt";
pub const MARKER_HEADER: &str = "# TEQUILA-OPTISCALER-XEFG v1";
pub const XESS_FILES: [&str; 2] = ["libxess_fg.dll", "libxell.dll"];
pub const OPTI_DLL_NAME: &str = "OptiScaler.dll";
pub const PLUGIN_DLL_NAME: &str = "dlssg_to_xefg_intel_is_better.dll";
pub const PLUGIN_REL: &str = "OptiScaler/custom/dlssg-to-xefg/dlssg/dlssg_to_xefg_intel_is_better.dll";

pub const MIN_MULTIPLIER: u32 = 2;
pub const MAX_MULTIPLIER: u32 = 6;
pub const DEFAULT_MULTIPLIER: u32 = 2;

/// Whether a multiplier is in the supported 2x–6x range.
pub const fn valid_multiplier(multiplier: u32) -> bool {
    multiplier >= MIN_MULTIPLIER && multiplier <= MAX_MULTIPLIER
}

/// Verified source paths from Tequila's runtime directories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sources {
    pub optiscaler_dll: PathBuf,
    pub plugin_dll: PathBuf,
    pub xess_dir: PathBuf,
}

fn find_file(candidates: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    candidates.into_iter().find(|path| path.is_file())
}

fn has_xess_pair(dir: &Path) -> bool {
    XESS_FILES.iter().all(|name| dir.join(name).is_file())
}

/// Runtime cache folder name for `OptiScaler.dll` (kept distinct from `OptiScaler\` because Windows is case-insensitive).
pub const OPTI_RUNTIME_FOLDER: &str = "optiscaler-runtime";

/// Locates `OptiScaler.dll`, `dlssg_to_xefg_intel_is_better.dll`, and the `libxess_fg.dll` + `libxell.dll` pair.
pub fn find_sources(root: &Path, game_dir: &Path) -> Option<Sources> {
    let optiscaler_dll = find_file([
        root.join(OPTI_RUNTIME_FOLDER).join(OPTI_DLL_NAME),
        game_dir.join("bin").join(OPTI_RUNTIME_FOLDER).join(OPTI_DLL_NAME),
    ])?;
    let plugin_dll = find_file([
        root.join("dlssg-to-xefg").join(PLUGIN_DLL_NAME),
        game_dir.join("bin").join("dlssg-to-xefg").join(PLUGIN_DLL_NAME),
    ])?;
    let xess_dir = [root.join("xess"), game_dir.join("bin").join("xess")]
        .into_iter()
        .find(|dir| has_xess_pair(dir))?;
    Some(Sources {
        optiscaler_dll,
        plugin_dll,
        xess_dir,
    })
}

/// Resolves the relative path from `target_dir` to Tequila's `dlss` folder (`..\dlss` for `native\`, `.\dlss` for root).
pub fn dlss_rel_path(target_dir: &Path) -> &'static str {
    if target_dir.join("dlss").is_dir() {
        ".\\dlss"
    } else if target_dir.parent().is_some_and(|p| p.join("dlss").is_dir())
        || target_dir
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("native"))
    {
        "..\\dlss"
    } else {
        ".\\dlss"
    }
}

/// Generates `OptiScaler.ini` for OptiScaler v10 + `dlssg-to-xefg` at the requested multiplier (2x–6x).
/// Points `NvngxDlssPath` / `NvngxFeaturePath` at Tequila's `dlss` folder so OptiScaler keeps DLSS SR + RR
/// active instead of falling back to FSR 2.1.2 when `nvngx_dlss.dll` is not beside `dxgi.dll`.
pub fn render_ini(multiplier: u32, dlss_rel: &str) -> String {
    let clamped = multiplier.clamp(MIN_MULTIPLIER, MAX_MULTIPLIER);
    let interp = clamped - 1;
    [
        "; Written by TEQUILA for OptiScaler + dlssg-to-xefg Multi-Frame Generation (RTX 20/30).",
        "; Turning this mode off in the launcher removes these files and restores the folder.",
        "[Upscalers]",
        "Dx12Upscaler=dlss",
        "RRUpscaler=dlssd",
        "",
        "[DLSS]",
        "Enabled=true",
        "",
        "[FrameGen]",
        "Enabled=true",
        "FGInput=nvngxfg",
        "FGOutput=auto",
        "FGNvngxReplacement=dlssg-to-xefg",
        "",
        "[DLSSG]",
        &format!("InterpolationCount={interp}"),
        &format!("OverrideInterpolationCount={interp}"),
        "",
        "[XeFG]",
        &format!("InterpolationCount={interp}"),
        &format!("OverrideInterpolationCount={interp}"),
        "",
        "[Spoofing]",
        "Dxgi=false",
        "SpoofHAGS=true",
        "",
        "[Libraries]",
        "OptiDllPath=.\\OptiScaler",
        &format!("NvngxDlssPath={dlss_rel}"),
        &format!("NvngxFeaturePath={dlss_rel}"),
        "XeFGPath=.\\OptiScaler\\libxess_fg.dll",
        "XeLLPath=.\\OptiScaler\\libxell.dll",
        "",
        "[Log]",
        "LogToFile=true",
        "LogLevel=2",
        "SingleFile=true",
        "",
    ]
    .join("\r\n")
}

fn marker_path(target_dir: &Path) -> PathBuf {
    target_dir.join(OPTI_FOLDER).join(MARKER_NAME)
}

fn is_safe_rel(rel: &str) -> bool {
    let path = Path::new(rel);
    !rel.is_empty()
        && !path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn read_marker(target_dir: &Path) -> Result<Option<Vec<String>>> {
    let path = marker_path(target_dir);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("Reading {}", path.display())),
    };
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some(MARKER_HEADER) {
        return Ok(None);
    }
    let files = lines
        .map(str::trim)
        .filter(|line| !line.is_empty() && is_safe_rel(line))
        .map(str::to_owned)
        .collect();
    Ok(Some(files))
}

fn write_marker(target_dir: &Path, files: &[&str]) -> Result<()> {
    let mut text = String::from(MARKER_HEADER);
    text.push_str("\r\n");
    for rel in files {
        text.push_str(rel);
        text.push_str("\r\n");
    }
    atomic_write(&marker_path(target_dir), text.as_bytes())
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("Path has no parent directory")?;
    fs::create_dir_all(dir)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.persist(path)
        .with_context(|| format!("Writing {}", path.display()))?;
    Ok(())
}

fn same_file_bytes(a: &Path, b: &Path) -> bool {
    let len = |path: &Path| fs::metadata(path).map(|m| m.len()).ok();
    len(a).is_some()
        && len(a) == len(b)
        && matches!((fs::read(a), fs::read(b)), (Ok(a), Ok(b)) if a == b)
}

fn remove_if_exists(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("Removing {}", path.display())),
    }
}

/// Relative paths Tequila manages inside `target_dir`.
const MANAGED_FILES: [&str; 5] = [
    PROXY_DLL,
    CONFIG_FILE,
    "OptiScaler/libxess_fg.dll",
    "OptiScaler/libxell.dll",
    PLUGIN_REL,
];

/// Empty subdirectories removed bottom-up on cleanup.
const MANAGED_DIRS: [&str; 4] = [
    "OptiScaler/custom/dlssg-to-xefg/dlssg",
    "OptiScaler/custom/dlssg-to-xefg",
    "OptiScaler/custom",
    OPTI_FOLDER,
];

/// Installs or updates OptiScaler + `dlssg-to-xefg` + XeSS pair + `OptiScaler.ini` in `target_dir`.
///
/// Refuses to overwrite any existing managed file that was not previously recorded in Tequila's marker file,
/// protecting player-owned OptiScaler or proxy installations.
pub fn install(target_dir: &Path, sources: &Sources, multiplier: u32) -> Result<()> {
    ensure!(
        valid_multiplier(multiplier),
        "OptiScaler XeFG multiplier must be between {MIN_MULTIPLIER}x and {MAX_MULTIPLIER}x (got {multiplier}x)"
    );
    ensure!(
        sources.optiscaler_dll.is_file(),
        "Missing {}",
        sources.optiscaler_dll.display()
    );
    ensure!(
        sources.plugin_dll.is_file(),
        "Missing {}",
        sources.plugin_dll.display()
    );
    ensure!(
        has_xess_pair(&sources.xess_dir),
        "{} is missing {} or {}",
        sources.xess_dir.display(),
        XESS_FILES[0],
        XESS_FILES[1]
    );

    let owned = read_marker(target_dir)?.unwrap_or_default();
    for rel in MANAGED_FILES {
        let dest = target_dir.join(rel);
        if dest.exists() && !owned.iter().any(|entry| entry.eq_ignore_ascii_case(rel)) {
            anyhow::bail!(
                "Preserving existing player-owned file {} (not managed by Tequila)",
                dest.display()
            );
        }
    }

    // Write the ownership marker first so a partial install can always be cleanly rolled back.
    write_marker(target_dir, &MANAGED_FILES)?;

    let copies = [
        (sources.optiscaler_dll.as_path(), PROXY_DLL),
        (&sources.xess_dir.join(XESS_FILES[0]), "OptiScaler/libxess_fg.dll"),
        (&sources.xess_dir.join(XESS_FILES[1]), "OptiScaler/libxell.dll"),
        (sources.plugin_dll.as_path(), PLUGIN_REL),
    ];
    for (from, rel) in copies {
        let to = target_dir.join(rel);
        if !same_file_bytes(from, &to) {
            atomic_write(&to, &fs::read(from).with_context(|| format!("Reading {}", from.display()))?)?;
        }
    }

    let ini = render_ini(multiplier, dlss_rel_path(target_dir));
    let ini_path = target_dir.join(CONFIG_FILE);
    let current = fs::read_to_string(&ini_path).ok();
    if current.as_deref() != Some(ini.as_str()) {
        atomic_write(&ini_path, ini.as_bytes())?;
    }
    Ok(())
}

/// Removes every file listed in Tequila's marker file inside `target_dir`, the marker itself, and any empty
/// subdirectories created for OptiScaler. Does nothing when no Tequila marker is present.
pub fn cleanup(target_dir: &Path) -> Result<()> {
    let Some(owned) = read_marker(target_dir)? else {
        return Ok(());
    };
    for rel in owned {
        remove_if_exists(&target_dir.join(rel))?;
    }
    remove_if_exists(&marker_path(target_dir))?;
    for rel in MANAGED_DIRS {
        // Only removes the directory when completely empty so player files stay intact.
        let _ = fs::remove_dir(target_dir.join(rel));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_owned()];
        while let Some(folder) = stack.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    out.push((path.strip_prefix(dir).unwrap().to_owned(), fs::read(&path).unwrap()));
                }
            }
        }
        out.sort();
        out
    }

    struct Fixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
        target: PathBuf,
        sources: Sources,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("root");
            let target = temp.path().join("native");
            fs::create_dir_all(root.join(OPTI_RUNTIME_FOLDER)).unwrap();
            fs::create_dir_all(root.join("dlssg-to-xefg")).unwrap();
            fs::create_dir_all(root.join("xess")).unwrap();
            fs::create_dir_all(&target).unwrap();
            let optiscaler_dll = root.join(OPTI_RUNTIME_FOLDER).join(OPTI_DLL_NAME);
            let plugin_dll = root.join("dlssg-to-xefg").join(PLUGIN_DLL_NAME);
            let xess_dir = root.join("xess");
            fs::write(&optiscaler_dll, b"optiscaler-v10").unwrap();
            fs::write(&plugin_dll, b"dlssg-to-xefg-b34").unwrap();
            fs::write(xess_dir.join("libxess_fg.dll"), b"xess-fg").unwrap();
            fs::write(xess_dir.join("libxell.dll"), b"xell").unwrap();
            Self {
                _temp: temp,
                root,
                target,
                sources: Sources {
                    optiscaler_dll,
                    plugin_dll,
                    xess_dir,
                },
            }
        }
    }

    #[test]
    fn render_ini_writes_expected_keys_for_2x_through_6x() {
        for mult in 2..=6u32 {
            let interp = mult - 1;
            let ini = render_ini(mult, "..\\dlss");
            assert!(ini.contains("[Upscalers]\r\nDx12Upscaler=dlss\r\nRRUpscaler=dlssd\r\n"), "{ini}");
            assert!(ini.contains("[DLSS]\r\nEnabled=true\r\n"), "{ini}");
            assert!(ini.contains("[FrameGen]\r\nEnabled=true\r\nFGInput=nvngxfg\r\nFGOutput=auto\r\nFGNvngxReplacement=dlssg-to-xefg\r\n"), "{ini}");
            assert!(ini.contains(&format!("[DLSSG]\r\nInterpolationCount={interp}\r\nOverrideInterpolationCount={interp}\r\n")), "{ini}");
            assert!(ini.contains(&format!("[XeFG]\r\nInterpolationCount={interp}\r\nOverrideInterpolationCount={interp}\r\n")), "{ini}");
            assert!(ini.contains("[Spoofing]\r\nDxgi=false\r\nSpoofHAGS=true\r\n"), "{ini}");
            assert!(ini.contains("OptiDllPath=.\\OptiScaler\r\n"), "{ini}");
            assert!(ini.contains("NvngxDlssPath=..\\dlss\r\n"), "{ini}");
            assert!(ini.contains("NvngxFeaturePath=..\\dlss\r\n"), "{ini}");
            assert!(ini.contains("XeFGPath=.\\OptiScaler\\libxess_fg.dll\r\n"), "{ini}");
            assert!(ini.contains("XeLLPath=.\\OptiScaler\\libxell.dll\r\n"), "{ini}");
        }
        // Out-of-range inputs clamp cleanly.
        assert!(render_ini(1, ".\\dlss").contains("InterpolationCount=1\r\n"));
        assert!(render_ini(9, ".\\dlss").contains("InterpolationCount=5\r\n"));
    }

    #[test]
    fn install_update_and_cleanup_are_fully_reversible() {
        let fx = Fixture::new();
        assert_eq!(find_sources(&fx.root, &fx.root), Some(fx.sources.clone()));

        install(&fx.target, &fx.sources, 3).unwrap();
        assert_eq!(fs::read(fx.target.join(PROXY_DLL)).unwrap(), b"optiscaler-v10");
        assert_eq!(fs::read(fx.target.join("OptiScaler/libxess_fg.dll")).unwrap(), b"xess-fg");
        assert_eq!(fs::read(fx.target.join("OptiScaler/libxell.dll")).unwrap(), b"xell");
        assert_eq!(fs::read(fx.target.join(PLUGIN_REL)).unwrap(), b"dlssg-to-xefg-b34");
        assert!(fs::read_to_string(fx.target.join(CONFIG_FILE)).unwrap().contains("InterpolationCount=2\r\n"));
        assert!(marker_path(&fx.target).is_file());

        // Re-running with the same multiplier is idempotent.
        let before = snapshot(&fx.target);
        install(&fx.target, &fx.sources, 3).unwrap();
        assert_eq!(snapshot(&fx.target), before);

        // Changing multiplier updates OptiScaler.ini without touching DLLs.
        install(&fx.target, &fx.sources, 6).unwrap();
        assert!(fs::read_to_string(fx.target.join(CONFIG_FILE)).unwrap().contains("InterpolationCount=5\r\n"));
        assert!(fs::read_to_string(fx.target.join(CONFIG_FILE)).unwrap().contains("OverrideInterpolationCount=5\r\n"));

        // Invalid multipliers are rejected.
        assert!(install(&fx.target, &fx.sources, 1).is_err());
        assert!(install(&fx.target, &fx.sources, 7).is_err());

        // Cleanup removes every managed file and empty folder.
        cleanup(&fx.target).unwrap();
        assert!(snapshot(&fx.target).is_empty());
        assert!(!fx.target.join(OPTI_FOLDER).exists());
    }

    #[test]
    fn player_owned_files_are_never_overwritten_or_deleted() {
        for existing in [PROXY_DLL, CONFIG_FILE, "OptiScaler/libxess_fg.dll"] {
            let fx = Fixture::new();
            let path = fx.target.join(existing);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"player-owned").unwrap();
            let before = snapshot(&fx.target);
            assert!(install(&fx.target, &fx.sources, 4).is_err(), "{existing} should block overwrite");
            assert_eq!(snapshot(&fx.target), before);
            cleanup(&fx.target).unwrap();
            assert_eq!(snapshot(&fx.target), before);
        }

        // Extra player file inside OptiScaler/ survives cleanup of Tequila's managed files.
        let fx = Fixture::new();
        install(&fx.target, &fx.sources, 2).unwrap();
        let note = fx.target.join("OptiScaler/my-notes.txt");
        fs::write(&note, b"keep me").unwrap();
        cleanup(&fx.target).unwrap();
        assert_eq!(fs::read(&note).unwrap(), b"keep me");
        assert!(!fx.target.join(PROXY_DLL).exists());
        assert!(!fx.target.join(CONFIG_FILE).exists());
        assert!(!fx.target.join(PLUGIN_REL).exists());
    }

    #[test]
    fn find_sources_requires_all_three_runtimes() {
        let fx = Fixture::new();
        fs::remove_file(fx.sources.xess_dir.join("libxell.dll")).unwrap();
        assert_eq!(find_sources(&fx.root, &fx.root), None);
    }
}
