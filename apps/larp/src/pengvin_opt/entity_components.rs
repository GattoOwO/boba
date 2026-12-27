//! Ported from **PengVIn** (`rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`, v0.3.3 `868b0c82`,
//! `crates/pengvin-game/src/entity_components.rs`, GPL-3.0-or-later).
//!
//! Compact null guards on three hot retail `1.0.2.1` entity-component and
//! opacity-inheritance sites (`+0x69_af23`, `+0x44f_41a4`, `+0x8_f25b`).

use larp_loader::absolute_jump;

struct Site {
    at: usize,
    what: &'static str,
    bytes: &'static [u8],
}

const INACTIVE: Site = Site {
    at: 0x69_af23,
    what: "entity inactive component test",
    bytes: &[0xf6, 0x40, 0x20, 1, 0x0f, 0x94, 0xc0],
};
const WRITHE: Site = Site {
    at: 0x44f_41a4,
    what: "ped writhing state",
    bytes: &[0x8a, 0x80, 0x5d, 0x0e, 0, 0, 0x24, 0x40, 0xc0, 0xe8, 6],
};
const INHERIT: Site = Site {
    at: 0x8_f25b,
    what: "entity inherited opacity source",
    bytes: &[
        0x45, 0x84, 0xff, 0x4c, 0x8d, 0xaf, 0xc4, 0, 0, 0, 0x4c, 0x0f, 0x44, 0xe3, 0x49, 0x8b,
        0x44, 0x24, 0x28,
    ],
};
const LOCAL: Site = Site {
    at: 0x8_f2cd,
    what: "entity update without inherited opacity",
    bytes: &[0x48, 0x85, 0xf6, 0x0f, 0x84, 0xec, 0, 0, 0],
};

unsafe fn matches(base: usize, size: usize, site: &Site) -> bool {
    site.at.checked_add(site.bytes.len()).is_some_and(|end| end <= size)
        // SAFETY: bounds checked above against mapped retail image.
        && unsafe { std::slice::from_raw_parts((base + site.at) as *const u8, site.bytes.len()) }
            == site.bytes
}

fn component_test(site: &Site, read_len: u8) -> Vec<u8> {
    let mut code = vec![0x48, 0x85, 0xc0, 0x74, read_len];
    code.extend(site.bytes);
    code.push(0xc3);
    code
}

fn opacity(base: usize) -> Vec<u8> {
    let (test, rest) = INHERIT.bytes.split_at(3);
    let (destination, source) = rest.split_at(7);
    let local = absolute_jump(base + LOCAL.at);
    let mut code = test.to_vec();
    code.extend(source);
    code.extend([0x48, 0x85, 0xc0, 0x75, local.len() as u8]);
    code.extend(local);
    code.extend(destination);
    code.extend(absolute_jump(base + INHERIT.at + INHERIT.bytes.len()));
    code
}

/// # Safety
/// `base..base + size` must be the mapped verified retail image with no title threads running.
pub(super) unsafe fn install(base: usize, size: usize) {
    let mut placed = 0u32;
    for (site, read_len) in [(&INACTIVE, 4), (&WRITHE, 6)] {
        if !unsafe { matches(base, size, site) } {
            tracing::warn!(what = site.what, "pengvin_opt::entity_components: instructions differ");
            continue;
        }
        let code = component_test(site, read_len);
        // SAFETY: exact retail site verified above before title start.
        match unsafe { larp_loader::call_stub(base + site.at, site.bytes, &code) } {
            Ok(()) => placed += 1,
            Err(error) => tracing::warn!(%error, what = site.what, "pengvin_opt::entity_components: stub failed"),
        }
    }
    if unsafe { matches(base, size, &INHERIT) && matches(base, size, &LOCAL) } {
        // SAFETY: exact retail sites verified above before title start.
        match unsafe { larp_loader::jump_stub(base + INHERIT.at, INHERIT.bytes, &opacity(base)) } {
            Ok(()) => placed += 1,
            Err(error) => tracing::warn!(%error, "pengvin_opt::entity_components: opacity stub failed"),
        }
    } else {
        tracing::warn!("pengvin_opt::entity_components: opacity instructions differ");
    }
    if placed > 0 {
        tracing::info!(placed, "pengvin_opt::entity_components: missing-component null guards active");
    }
}
