//! The Trophies page's command: how far the player is, from the file both
//! engines keep (`<data>/7952987A/achievements.json`).

use std::{fs, io, path::Path};

use anyhow::{Context, Result, ensure};
use serde::Serialize;

use crate::{Reply, config::Config, reply};

const TITLE: &str = "7952987A";

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Trophy {
    id: u32,
    percent: u8,
    /// Seconds since 1970; none if it was in the save before anybody looked.
    unlocked_at: Option<u64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Trophies {
    /// The game has written its trophies down at least once.
    recorded: bool,
    trophies: Vec<Trophy>,
}

fn data(config: &Config) -> Result<&Path> {
    let dir = config.paths.data_dir.as_path();
    ensure!(!dir.as_os_str().is_empty(), "Choose the data folder first.");
    Ok(dir)
}

fn parse(text: &str) -> Option<Vec<Trophy>> {
    let root: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let mut all: Vec<Trophy> = root
        .get("entries")?
        .as_object()?
        .iter()
        .filter_map(|(id, entry)| {
            Some(Trophy {
                id: id.parse().ok()?,
                percent: entry.get("percent")?.as_u64()?.min(100) as u8,
                unlocked_at: entry
                    .get("unlocked_at")
                    .and_then(|at| at.as_u64())
                    .filter(|&at| at > 0),
            })
        })
        .collect();
    all.sort_by_key(|trophy| trophy.id);
    Some(all)
}

fn list(dir: &Path) -> Result<Trophies> {
    let file = dir.join(TITLE).join("achievements.json");
    let found = match fs::read_to_string(&file) {
        Ok(text) => {
            Some(parse(&text).with_context(|| format!("{} cannot be read", file.display()))?)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| file.display().to_string()),
    };
    Ok(Trophies {
        recorded: found.is_some(),
        trophies: found.unwrap_or_default(),
    })
}

#[tauri::command]
pub fn list_trophies(config: Config) -> Reply<Trophies> {
    reply(data(&config).and_then(list))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_of_both_engines_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let none = list(dir.path()).unwrap();
        assert!(!none.recorded && none.trophies.is_empty());
        fs::create_dir(dir.path().join(TITLE)).unwrap();
        let file = dir.path().join(TITLE).join("achievements.json");
        let text = r#"{ "schema": 1, "title_id": "7952987A", "seeded_quiet_import": true, "entries": {
            "19": { "percent": 100, "unlocked_at": 1798310619, "imported": false },
            "2": { "percent": 100, "unlocked_at": null, "imported": true },
            "34": { "percent": 21, "unlocked_at": null, "imported": false } } }"#;
        fs::write(&file, text).unwrap();
        let some = list(dir.path()).unwrap();
        assert!(some.recorded);
        let of = |id, percent, unlocked_at| Trophy {
            id,
            percent,
            unlocked_at,
        };
        assert_eq!(
            some.trophies,
            [
                of(2, 100, None),
                of(19, 100, Some(1_798_310_619)),
                of(34, 21, None)
            ]
        );
        fs::write(&file, "{ half").unwrap();
        assert!(
            list(dir.path()).is_err(),
            "a broken file is not no trophies"
        );
    }
}
