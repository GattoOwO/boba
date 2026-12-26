//! Series 1.0.2.1 script-event and pause-menu offsets (`larp-more-better` `eb5ba056`, GPL-3.0).

pub(crate) const EVENT_SLOT: u32 = 0x062f_1010;
pub(crate) const ENTER_RVA: u32 = 0x027d_d320;
pub(crate) const ENTER_PROLOGUE: [u8; 11] = [
    0x56, 0x57, 0x48, 0x83, 0xec, 0x38, 0x48, 0x8d, 0x7c, 0x24, 0x20,
];
pub(crate) const HASH_AT: usize = 0x20;

#[cfg(test)]
pub(crate) const EXIT_GAME: u32 = 0xf352_993a;

#[cfg(test)]
mod tests {
    use super::*;

    fn joaat_lower(text: &str) -> u32 {
        let mut h: u32 = 0;
        for b in text.bytes() {
            h = h.wrapping_add(u32::from(b.to_ascii_lowercase()));
            h = h.wrapping_add(h << 10);
            h ^= h >> 6;
        }
        h = h.wrapping_add(h << 3);
        h ^= h >> 11;
        h.wrapping_add(h << 15)
    }

    #[test]
    fn exit_and_pause_hashes_match_their_resource_text() {
        assert_eq!(joaat_lower("EXIT_GAME"), EXIT_GAME);
        assert_eq!(joaat_lower("pause_menu"), 0x01c4_6ad2);
    }
}
