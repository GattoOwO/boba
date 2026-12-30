//! The port's own parts, carried in `tequila.exe` (`build.rs`, `TEQUILA_NATIVE_DIR`) and written to `native\` beside it; the list of the engine's pipelines
//! it carries ([`GIVEN`], `TEQUILA_NATIVE_LIST`); and the Direct3D runtime there. From Darner's `native/parts.rs` (GPL-3.0-or-later).

use std::path::Path;

use anyhow::{Context, Result, bail};

/// A file this program carries: its name, the BLAKE3 of its bytes, and those, deflated.
pub(super) struct Part {
    name: &'static str,
    hash: &'static str,
    packed: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/bundled_native.rs"));

impl Part {
    pub(super) fn hash(&self) -> &'static str {
        self.hash
    }

    /// The file, unpacked.
    pub(super) fn bytes(&self) -> Result<Vec<u8>> {
        let bytes = inflate(self.packed).with_context(|| format!("unpacking {}", self.name))?;
        if blake3::hash(&bytes).to_hex().as_str() != self.hash {
            bail!("{} is damaged in this boba.exe", self.name);
        }
        Ok(bytes)
    }
}

/// (They are carried deflated.)
fn inflate(packed: &[u8]) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::with_capacity(packed.len() * 3);
    flate2::read::DeflateDecoder::new(packed).read_to_end(&mut out)?;
    Ok(out)
}

/// The program that makes the game's.
pub(super) const MAKER: &str = "tequila-native.exe";
const LIBRARY: &str = "tequila_native.dll";
/// The version of Direct3D's runtime the game's program asks Windows for (`native/`'s `system::program`): with a file of another, Windows makes no
/// device.
const DIRECT3D: u32 = 620;

/// Puts every part there that is missing or another one than ours; those written. A build that carries none takes the ones that are there.
pub(super) fn write(folder: &Path, parts: &[Part]) -> Result<Vec<&'static str>> {
    std::fs::create_dir_all(folder).with_context(|| format!("making {}", folder.display()))?;
    let mut written = Vec::new();
    for part in parts {
        let to = folder.join(part.name);
        if std::fs::read(&to).is_ok_and(|have| blake3::hash(&have).to_hex().as_str() == part.hash) {
            continue;
        }
        super::put(&to, &part.bytes()?).with_context(|| format!("writing {}", to.display()))?;
        written.push(part.name);
    }
    if let Some(missing) = [LIBRARY, MAKER].into_iter().find(|name| !folder.join(name).is_file()) {
        bail!("{} lacks {missing}, and this boba.exe does not carry it", folder.display());
    }
    Ok(written)
}

/// Microsoft's runtime for the game's program, in `native\D3D12`: the one Tequila has for itself (`agility`), or, where that and the one already there
/// are missing or of another version, the one this program carries (`CORE`).
pub(super) fn runtime(folder: &Path, beside: &Path) -> Result<()> {
    runtime_from(folder, beside, CORE.as_ref())
}

/// The same for `tequila.exe` itself, in `D3D12` beside it (`agility`). The launcher gets it from Microsoft (Runtimes), and with a new folder somebody
/// presses Play before that: Windows then makes no device (0x887E0003). The one of the game's program goes there, or the one this program carries.
/// Whether one was put there. Before the first call of Direct3D in this process.
pub(super) fn own_runtime(beside: &Path) -> Result<bool> {
    own_runtime_from(beside, CORE.as_ref())
}

fn own_runtime_from(beside: &Path, carried: Option<&Part>) -> Result<bool> {
    let to = beside.join("D3D12");
    if right(&to.join("D3D12Core.dll")).is_some() {
        return Ok(false);
    }
    let core = match right(&beside.join("native/D3D12/D3D12Core.dll")) {
        None => carried.map(Part::bytes).transpose()?,
        there => there,
    };
    put_runtime(&to, core).map(|()| true)
}

/// A runtime of the version asked for.
fn right(file: &Path) -> Option<Vec<u8>> {
    std::fs::read(file).ok().filter(|core| version(core) == Some(DIRECT3D))
}

fn runtime_from(folder: &Path, beside: &Path, carried: Option<&Part>) -> Result<()> {
    let to = folder.join("D3D12");
    let ours = match right(&beside.join("D3D12/D3D12Core.dll")) {
        None if right(&to.join("D3D12Core.dll")).is_none() => carried.map(Part::bytes).transpose()?,
        ours => ours,
    };
    put_runtime(&to, ours)
}

/// The Agility SDK's version of a `D3D12Core.dll` (its file version is `1.<sdk>.<patch>.0`), from its `VS_FIXEDFILEINFO`.
fn version(dll: &[u8]) -> Option<u32> {
    let at = memchr::memmem::find(dll, &0xFEEF_04BD_u32.to_le_bytes())?;
    let most = u32::from_le_bytes(dll.get(at + 8..at + 12)?.try_into().ok()?);
    let (major, minor) = (most >> 16, most & 0xffff);
    (major == 1 && minor >= 600).then_some(minor)
}

fn put_runtime(to: &Path, ours: Option<Vec<u8>>) -> Result<()> {
    let file = to.join("D3D12Core.dll");
    let have = std::fs::read(&file).ok();
    match ours {
        Some(core) if have.as_ref() == Some(&core) => Ok(()),
        Some(core) => std::fs::create_dir_all(to).and_then(|()| super::put(&file, &core)).with_context(|| format!("writing {}", file.display())),
        None if have.is_some_and(|core| version(&core) == Some(DIRECT3D)) => Ok(()),
        None => bail!("Microsoft's D3D12\\D3D12Core.dll 1.{DIRECT3D} is not beside boba.exe"),
    }
}

/// Microsoft's C++ runtime, which the game's program asks Windows for by name.
const CPP: [&str; 3] = ["vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll"];

/// Where Windows (`system`) lacks a file of that runtime, the copy that came with the game (`game`: its folder) goes beside the game's program.
/// Those put there.
pub(super) fn cpp_runtime(folder: &Path, game: &Path, system: &Path) -> Result<Vec<&'static str>> {
    let mut put = Vec::new();
    for name in CPP {
        let to = folder.join(name);
        if system.join(name).is_file() || to.is_file() {
            continue;
        }
        let bytes = std::fs::read(game.join(name))
            .with_context(|| format!("neither Windows nor the game's folder has {name}; Microsoft's Visual C++ Redistributable (x64) brings it"))?;
        super::put(&to, &bytes).with_context(|| format!("writing {}", to.display()))?;
        put.push(name);
    }
    Ok(put)
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::tests::Scratch;
    use super::*;

    pub(in super::super) fn part(name: &'static str, bytes: &[u8]) -> Part {
        use std::io::Write;
        let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(bytes).unwrap();
        Part { name, hash: blake3::hash(bytes).to_hex().as_str().to_owned().leak(), packed: z.finish().unwrap().leak() }
    }

    #[test]
    fn a_new_tequila_replaces_the_parts_of_the_one_before() {
        let at = Scratch::new("parts");
        let folder = at.0.join("native");
        let [one, two] = [b"one", b"two"].map(|b| [part(LIBRARY, b), part(MAKER, b"maker")]);
        assert_eq!(write(&folder, &one).unwrap(), [LIBRARY, MAKER]);
        assert!(write(&folder, &one).unwrap().is_empty());
        assert_eq!(write(&folder, &two).unwrap(), [LIBRARY]);
        assert_eq!(std::fs::read(folder.join(LIBRARY)).unwrap(), b"two");
        // One that somebody cut short is written again, and nothing else is left lying there.
        std::fs::write(folder.join(MAKER), b"mak").unwrap();
        assert_eq!(write(&folder, &two).unwrap(), [MAKER]);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
        assert!(write(&folder, &[]).unwrap().is_empty());
        std::fs::remove_file(folder.join(MAKER)).unwrap();
        assert!(write(&folder, &[]).unwrap_err().to_string().contains(MAKER));
        assert!(write(&folder, &[Part { hash: "0", ..part(MAKER, b"x") }]).unwrap_err().to_string().contains("damaged"));
    }

    #[test]
    fn what_this_build_carries_comes_out_whole() {
        let at = Scratch::new("carried");
        if !PARTS.is_empty() {
            assert_eq!(write(&at.0, PARTS).unwrap(), [LIBRARY, MAKER]);
        }
    }

    #[test]
    fn the_games_own_c_runtime_fills_in_for_windows() {
        let at = Scratch::new("cpp");
        let [folder, game, system] = ["native", "game", "system"].map(|name| at.0.join(name));
        [&folder, &game, &system].iter().for_each(|dir| std::fs::create_dir_all(dir).unwrap());
        std::fs::write(system.join(CPP[0]), b"windows").unwrap();
        assert!(cpp_runtime(&folder, &game, &system).is_err());
        CPP.iter().for_each(|name| std::fs::write(game.join(name), b"game").unwrap());
        assert_eq!(cpp_runtime(&folder, &game, &system).unwrap(), CPP[1..]);
        assert!(!folder.join(CPP[0]).exists());
        assert!(cpp_runtime(&folder, &game, &system).unwrap().is_empty());
    }

    #[test]
    fn the_runtime_is_ours_or_one_of_the_same_version() {
        let at = Scratch::new("runtime");
        let made = |minor: u32| {
            let mut dll = 0xFEEF_04BD_u32.to_le_bytes().to_vec();
            [0x1_0000, 1 << 16 | minor, 0x2_0000, 0].iter().for_each(|n: &u32| dll.extend(n.to_le_bytes()));
            dll
        };
        let have = || std::fs::read(at.0.join("D3D12Core.dll")).unwrap();
        assert!(put_runtime(&at.0, None).is_err());
        std::fs::write(at.0.join("D3D12Core.dll"), made(700)).unwrap();
        assert!(put_runtime(&at.0, None).is_err());
        put_runtime(&at.0, Some(made(620))).unwrap();
        assert_eq!(have(), made(620));
        put_runtime(&at.0, None).unwrap();
    }

    /// An update from 0.6.0 brings no `native\`, and a runtime of its own can be missing: `tequila.exe` alone is enough.
    #[test]
    fn the_carried_runtime_fills_in_where_there_is_none() {
        let at = Scratch::new("carried-runtime");
        let made = |minor: u32, more: &[u8]| {
            let mut dll = 0xFEEF_04BD_u32.to_le_bytes().to_vec();
            [0x1_0000, 1 << 16 | minor, 0x2_0000, 0].iter().for_each(|n: &u32| dll.extend(n.to_le_bytes()));
            dll.extend(more);
            dll
        };
        let folder = at.0.join("native");
        let have = || std::fs::read(folder.join("D3D12/D3D12Core.dll")).unwrap();
        let carried = part("D3D12Core.dll", &made(620, b"carried"));
        assert!(runtime_from(&folder, &at.0, None).is_err());
        runtime_from(&folder, &at.0, Some(&carried)).unwrap();
        assert_eq!(have(), made(620, b"carried"));
        // Tequila's own goes first; one of another version counts as none.
        std::fs::create_dir_all(at.0.join("D3D12")).unwrap();
        std::fs::write(at.0.join("D3D12/D3D12Core.dll"), made(620, b"own")).unwrap();
        runtime_from(&folder, &at.0, Some(&carried)).unwrap();
        assert_eq!(have(), made(620, b"own"));
        std::fs::write(at.0.join("D3D12/D3D12Core.dll"), made(618, b"old")).unwrap();
        runtime_from(&folder, &at.0, Some(&carried)).unwrap();
        assert_eq!(have(), made(620, b"own"));
        std::fs::write(folder.join("D3D12/D3D12Core.dll"), made(700, b"other")).unwrap();
        runtime_from(&folder, &at.0, Some(&carried)).unwrap();
        assert_eq!(have(), made(620, b"carried"));
        if let Some(core) = &CORE {
            assert_eq!(version(&core.bytes().unwrap()), Some(DIRECT3D));
        }
    }

    /// A new folder in which nobody has been to Runtimes yet: Play works all the same.
    #[test]
    fn tequila_puts_its_own_runtime_there_too() {
        let at = Scratch::new("own-runtime");
        let made = |minor: u32, more: &[u8]| {
            let mut dll = 0xFEEF_04BD_u32.to_le_bytes().to_vec();
            [0x1_0000, 1 << 16 | minor, 0x2_0000, 0].iter().for_each(|n: &u32| dll.extend(n.to_le_bytes()));
            dll.extend(more);
            dll
        };
        let own = at.0.join("D3D12/D3D12Core.dll");
        let have = || std::fs::read(&own).unwrap();
        let carried = part("D3D12Core.dll", &made(620, b"carried"));
        assert!(own_runtime_from(&at.0, None).is_err() && !own.exists());
        assert!(own_runtime_from(&at.0, Some(&carried)).unwrap());
        assert_eq!(have(), made(620, b"carried"));
        // The right one stays as it is, one of another version does not.
        assert!(!own_runtime_from(&at.0, Some(&carried)).unwrap());
        std::fs::write(&own, made(618, b"old")).unwrap();
        std::fs::create_dir_all(at.0.join("native/D3D12")).unwrap();
        std::fs::write(at.0.join("native/D3D12/D3D12Core.dll"), made(620, b"the game's")).unwrap();
        assert!(own_runtime_from(&at.0, Some(&carried)).unwrap());
        assert_eq!(have(), made(620, b"the game's"));
    }
}
