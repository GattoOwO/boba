//! The classic Ray Reconstruction model for a native start.
use std::process::Command;

/// As in larp-gpu's rr::parse_preset. The native setting accepts more letters,
/// so send the number and leave an explicit native choice alone.
pub(super) fn forward(run: &mut Command, unset: bool, classic: Option<&str>) {
    let Some(text) = classic.filter(|_| unset) else { return };
    let text = text.trim().to_ascii_lowercase();
    let model = match text.as_bytes() {
        [letter @ (b'a'..=b'g' | b'j'..=b'm')] => u32::from(letter - b'a' + 1),
        _ => text.parse::<u32>().ok().filter(|n| *n <= 15).unwrap_or(0),
    };
    run.env("LARP_DLSS_RR_PRESET", model.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_models_reach_the_child_only_when_native_has_no_override() {
        let forwarded = |unset, text| {
            let mut run = Command::new("unused");
            forward(&mut run, unset, text);
            run.get_envs().find(|(k, _)| *k == "LARP_DLSS_RR_PRESET").and_then(|(_, v)| v.map(|s| s.to_owned()))
        };
        assert_eq!(forwarded(false, Some("e")), None);
        assert_eq!(forwarded(true, None), None);
        for (text, model) in [(" F ", "6"), ("m", "13"), ("15", "15"), ("+8", "8"), ("h", "0"), ("16", "0"), ("default", "0"), ("auto", "0")] {
            assert_eq!(forwarded(true, Some(text)), Some(model.into()));
        }
    }
}
