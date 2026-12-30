//! The title's movies begin black (`LARP_FILM_BLACK`, on; `0` leaves their planes as the title
//! made them).
//!
//! The title's own Bink DLL decodes its movies: the menu's, the cutscenes that are videos, and
//! what the televisions and billboards of the world show. Just before a movie's first frame the
//! title hands the DLL its planes (`BinkRegisterFrameBuffers`), textures it has just made of
//! zeros, and after each decode it says the current planes written (`apps/larp` `hooks.rs`
//! `planes_written_back`) without looking whether the DLL got a frame out. Zero is black for the
//! brightness alone. For the two colour planes it is as far from grey as it goes, and the screen
//! is a bright green: that is what a movie whose data does not decode looked like. So the planes
//! are filled with broadcast black (Y 16, Cr and Cb 128) as the DLL is told of them. It draws
//! over all of that with its first frame.
//!
//! The planes' layout, its checks and the values are larp-more-better's (v0.8.0, `bink.rs`,
//! GPL-3.0-or-later), which fills the planes of the movies it skips; this version skips none.
//! Offsets checked in `Bink2Scarlett.dll` (`BinkGetFrameBuffersInfo` +0x3140) and in the title
//! (+0x442F760).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use larp_loader::{ImportResolver, Provenance, Resolution};
use larp_pe::ImportSymbol;

/// Limited range black. Colour planes of zeros decode to green.
const BLACK_Y: u8 = 16;
const BLACK_CHROMA: u8 = 128;

/// The start of the DLL's description of an open movie.
#[repr(C)]
#[derive(Clone, Copy)]
struct Movie {
    width: u32,
    height: u32,
}

/// `BINKPLANE`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Plane {
    buffer: usize,
    /// Not 0 where the movie has this plane.
    allocate: u32,
    pitch: u32,
}

/// `BINKFRAMEBUFFERS`: up to three sets of planes, Y, Cr, Cb, alpha and HDR each.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FrameBuffers {
    sets: u32,
    y_size: [u32; 2],
    chroma_size: [u32; 2],
    _current: u32,
    planes: [[Plane; 5]; 3],
}
const _: () = assert!(std::mem::offset_of!(FrameBuffers, planes) == 0x18);
const _: () = assert!(size_of::<FrameBuffers>() == 0x108);

/// The planes to fill, as (address, bytes, value); `None` where anything is not as the DLL wants
/// it, and nothing is written then.
///
/// # Safety
/// `movie` and `buffers` are null or what the title passes to `BinkRegisterFrameBuffers`.
unsafe fn planes(
    movie: *const Movie,
    buffers: *const FrameBuffers,
) -> Option<Vec<(usize, usize, u8)>> {
    if movie.is_null() || buffers.is_null() {
        return None;
    }
    // SAFETY: by contract; neither has to be aligned for this.
    let (movie, given) = unsafe { (movie.read_unaligned(), buffers.read_unaligned()) };
    let near = |is: u32, wanted: u32| (wanted..=wanted.saturating_add(256)).contains(&is);
    let half = |all: u32| (all / 2).max(1);
    let sound = (1..=8192).contains(&movie.width)
        && (1..=8192).contains(&movie.height)
        && (1..=given.planes.len() as u32).contains(&given.sets)
        && near(given.y_size[0], movie.width)
        && near(given.y_size[1], movie.height)
        && near(given.chroma_size[0], half(movie.width))
        && near(given.chroma_size[1], half(movie.height));
    if !sound {
        return None;
    }
    let mut out = Vec::new();
    for set in &given.planes[..given.sets as usize] {
        for (plane, [width, height], value) in [
            (set[0], given.y_size, BLACK_Y),
            (set[1], given.chroma_size, BLACK_CHROMA),
            (set[2], given.chroma_size, BLACK_CHROMA),
        ] {
            if plane.allocate == 0 || plane.buffer == 0 {
                continue;
            }
            // The first 64 KiB are never mapped. A small texture's rows are padded to 256 bytes.
            if plane.buffer < 0x1_0000
                || !(width..=(width * 4).max(width + 256)).contains(&plane.pitch)
            {
                return None;
            }
            out.push((plane.buffer, plane.pitch as usize * height as usize, value));
        }
    }
    Some(out)
}

const EXPORT: &str = "BinkRegisterFrameBuffers";
type Register = extern "system" fn(*mut Movie, *mut FrameBuffers, usize, usize) -> usize;
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

extern "system" fn register(
    movie: *mut Movie,
    buffers: *mut FrameBuffers,
    c: usize,
    d: usize,
) -> usize {
    // SAFETY: the title's own arguments. Its planes are the DLL's to write from this call on; no
    // frame of the movie is under way yet and nothing has been said written.
    unsafe {
        for (at, bytes, value) in planes(movie, buffers).unwrap_or_default() {
            std::ptr::write_bytes(at as *mut u8, value, bytes);
        }
    }
    // SAFETY: bound only once the DLL's own export is stored ([`wrap`]), a function of this shape
    // (it takes the first two; the others are handed on as they come).
    let original: Register = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    original(movie, buffers, c, d)
}

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("LARP_FILM_BLACK").is_ok_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "off" | "false" | "no"
            )
        })
    })
}

/// What the title's import of `dll`'s `name`, found at `address`, is bound to.
fn wrap(dll: &str, name: &str, address: usize) -> usize {
    let bink = dll
        .get(..4)
        .is_some_and(|start| start.eq_ignore_ascii_case("bink"));
    if !bink || name != EXPORT || address == 0 {
        return address;
    }
    // One Bink DLL: a second one's stays its own.
    match ORIGINAL.compare_exchange(0, address, Ordering::AcqRel, Ordering::Acquire) {
        Err(bound) if bound != address => address,
        _ => register as *const () as usize,
    }
}

/// Resolves through `inner`, with the title's movies beginning black.
pub struct BlackMovies<'a> {
    pub inner: &'a dyn ImportResolver,
}

impl ImportResolver for BlackMovies<'_> {
    fn resolve(&self, dll: &str, symbol: &ImportSymbol) -> Resolution {
        match self.inner.resolve(dll, symbol) {
            Resolution::Found {
                address,
                provenance: Provenance::Title,
            } if on() => Resolution::Found {
                address: wrap(dll, &symbol.to_string(), address),
                provenance: Provenance::Title,
            },
            found => found,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "system" fn library(
        _: *mut Movie,
        buffers: *mut FrameBuffers,
        c: usize,
        d: usize,
    ) -> usize {
        buffers as usize + c + d
    }

    struct Title(usize);
    impl ImportResolver for Title {
        fn resolve(&self, dll: &str, _: &ImportSymbol) -> Resolution {
            let provenance = if dll == "host.dll" {
                Provenance::Host
            } else {
                Provenance::Title
            };
            Resolution::Found {
                address: self.0,
                provenance,
            }
        }
    }

    #[test]
    fn a_movie_that_never_decodes_is_black_and_not_green() {
        // BT.709, limited range, as the title's shader takes the planes.
        let rgb = |y: u8, cr: u8, cb: u8| {
            let (y, cr, cb) = (
                1.164 * (f32::from(y) - 16.0),
                f32::from(cr) - 128.0,
                f32::from(cb) - 128.0,
            );
            [y + 1.793 * cr, y - 0.213 * cb - 0.533 * cr, y + 2.112 * cb]
                .map(|c| c.clamp(0.0, 255.0) as u8)
        };
        let [r, g, b] = rgb(0, 0, 0);
        assert!(r == 0 && g > 70 && b == 0, "{r} {g} {b}");
        assert_eq!(rgb(BLACK_Y, BLACK_CHROMA, BLACK_CHROMA), [0; 3]);

        let own = library as *const () as usize;
        let name = |name: &str| ImportSymbol::Name {
            hint: 0,
            name: name.into(),
        };
        let bound = |dll: &str, symbol: &str| match (BlackMovies { inner: &Title(own) })
            .resolve(dll, &name(symbol))
        {
            Resolution::Found { address, .. } => address,
            Resolution::Missing => 0,
        };
        assert_eq!(
            [
                bound("Bink2Scarlett.dll", "BinkWait"),
                bound("other.dll", EXPORT),
                bound("host.dll", EXPORT)
            ],
            [own; 3]
        );
        let ours = bound("Bink2Scarlett.dll", EXPORT);
        assert_ne!(ours, own);
        assert_eq!(wrap("bink3.dll", EXPORT, 0x5000), 0x5000, "one DLL's alone");
        // SAFETY: a function of this shape on both sides.
        let ours: Register = unsafe { std::mem::transmute(ours) };

        let mut movie = Movie {
            width: 64,
            height: 36,
        };
        let mut parts: Vec<Vec<u8>> = (0..15)
            .map(|i| vec![0; if i % 5 % 3 == 0 { 256 * 40 } else { 256 * 24 } + 9])
            .collect();
        let mut buffers = FrameBuffers {
            sets: 2,
            y_size: [64, 40],
            chroma_size: [32, 24],
            ..FrameBuffers::default()
        };
        for (i, part) in parts.iter_mut().enumerate() {
            buffers.planes[i / 5][i % 5] = Plane {
                buffer: part.as_mut_ptr() as usize,
                allocate: u32::from(i % 5 < 4),
                pitch: 256,
            };
        }
        let at = &raw mut buffers;
        assert_eq!(ours(&mut movie, at, 1, 2), at as usize + 3);
        for (i, part) in parts.iter().enumerate() {
            let (plane, behind) = part.split_at(part.len() - 9);
            // The third set is not in use, alpha and HDR are left alone.
            let wanted = if i < 10 {
                [BLACK_Y, BLACK_CHROMA, BLACK_CHROMA, 0, 0][i % 5]
            } else {
                0
            };
            assert!(
                plane.iter().all(|&b| b == wanted) && behind == [0; 9],
                "plane {i}"
            );
        }

        // What does not fit the movie is left as it is, and the DLL is told all the same.
        parts.iter_mut().for_each(|p| p.fill(7));
        let mut wrong = [
            FrameBuffers { sets: 0, ..buffers },
            FrameBuffers { sets: 9, ..buffers },
            FrameBuffers {
                y_size: [64, 4000],
                ..buffers
            },
            FrameBuffers {
                chroma_size: [8, 24],
                ..buffers
            },
            FrameBuffers {
                planes: buffers.planes.map(|s| s.map(|p| Plane { pitch: 8, ..p })),
                ..buffers
            },
            FrameBuffers {
                planes: buffers
                    .planes
                    .map(|s| s.map(|p| Plane { buffer: 0x100, ..p })),
                ..buffers
            },
        ];
        for wrong in &mut wrong {
            let at = wrong as *mut _;
            assert_eq!(ours(&mut movie, at, 0, 0), at as usize);
        }
        assert_eq!(ours(std::ptr::null_mut(), at, 0, 0), at as usize);
        assert_eq!(ours(&mut movie, std::ptr::null_mut(), 0, 0), 0);
        assert!(parts.iter().flatten().all(|&b| b == 7));
    }
}
