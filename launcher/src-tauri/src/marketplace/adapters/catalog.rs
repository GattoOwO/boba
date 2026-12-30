//! Tequila's open format for a list of mods, which anyone can write and host:
//! `launcher/MOD-CATALOG.md`. A mod that lacks something is shown without it,
//! and one without a title or an id is left out.

use reqwest::Url;
use serde_json::Value;

use super::{Listing, json_number, json_text, json_texts, nothing, parse_json, web_url};
use crate::marketplace::{
    fetch::{FetchError, Page},
    text::{describe, file_at, file_name_of, parse_day, plain, shorten},
    types::{Change, Delivery, ModFile, ModKey, StoredMod, short_hash},
};

const MOST_MODS: usize = 20_000;

pub fn parse(source: &str, page: &Page) -> Result<Listing, FetchError> {
    let json = parse_json(page)?;
    let mods = match &json {
        Value::Array(mods) => mods,
        json => json.get("mods").and_then(Value::as_array).ok_or_else(|| {
            FetchError::Format("This JSON is no mod catalog: it has no list called mods".into())
        })?,
    };
    let read: Vec<StoredMod> = mods
        .iter()
        .take(MOST_MODS)
        .filter_map(|value| parse_mod(source, &page.url, value))
        .collect();
    if read.is_empty() && !mods.is_empty() {
        return Err(nothing());
    }
    let next = json_text(&json, &["next"]).and_then(|next| web_url(&page.url, &next));
    Ok(Listing {
        mods: read,
        complete: next.is_none(),
        next,
        name: json_text(&json, &["name"]),
    })
}

fn parse_mod(source: &str, base: &Url, value: &Value) -> Option<StoredMod> {
    let title = json_text(value, &["title", "name"])?;
    let native = json_text(value, &["id", "homepage"])?;
    let mut own = StoredMod::new(ModKey::new(source, &native), title);
    let description = json_text(value, &["description"]).unwrap_or_default();
    own.description_html = describe(&description);
    let item = &mut own.item;
    item.summary = json_text(value, &["summary"])
        .map_or_else(|| plain(&own.description_html), |text| plain(&text));
    item.summary = shorten(&item.summary, 240);
    item.author = json_text(value, &["author"]).unwrap_or_default();
    item.version = json_text(value, &["version"]);
    item.updated_at = json_text(value, &["updated_at", "updatedAt"]).and_then(|t| parse_day(&t));
    item.downloads = json_number(value, &["downloads"]).map(|number| number as u64);
    item.rating = json_number(value, &["rating"])
        .filter(|rating| (0.0..=10.0).contains(rating))
        .map(|rating| rating as f32);
    item.categories = json_texts(value, &["categories", "category"]);
    item.tags = json_texts(value, &["tags"]);
    item.license = json_text(value, &["license"]);
    item.page_url = json_text(value, &["homepage"]).and_then(|url| web_url(base, &url));
    item.adult = value.get("adult").and_then(Value::as_bool) == Some(true);
    own.requirements = json_texts(value, &["requires"]);
    let pictures = |names: &[&str]| -> Vec<String> {
        let all = json_texts(value, names);
        all.iter().filter_map(|url| web_url(base, url)).collect()
    };
    let thumbnails = pictures(&["thumbnails", "thumbnail", "thumbnail_url"]);
    own.screenshots = pictures(&["screenshots", "images"]);
    own.thumbnail = thumbnails.first().cloned();
    if own.screenshots.is_empty() {
        own.screenshots = thumbnails;
    }

    let versions = value.get("versions").and_then(Value::as_array);
    for version in versions.into_iter().flatten() {
        // (What a version does not say, the mod does.)
        let file = parse_file(base, version, own.item.page_url.as_deref());
        let number = json_text(version, &["version"]);
        let notes = json_text(version, &["changelog", "notes"]);
        if let (Some(number), Some(notes)) = (&number, notes) {
            own.history.push(Change {
                version: number.clone(),
                date: json_text(version, &["updated_at", "date"]).and_then(|t| parse_day(&t)),
                notes_html: describe(&notes),
            });
        }
        own.files.extend(file);
    }
    let main = parse_file(base, value, own.item.page_url.as_deref());
    if let Some(mut main) = main
        && !own.files.iter().any(|file| file.id == main.id)
    {
        // The mod's own file is of the same kind as those of its versions.
        if let Some(first) = own.files.first() {
            main.variant.clone_from(&first.variant);
        }
        own.files.insert(0, main);
    }
    Some(own)
}

/// A file of a mod or of one of its versions. Without a `download_url` but with
/// a hash or a name, the player gets it from its page.
fn parse_file(base: &Url, value: &Value, page: Option<&str>) -> Option<ModFile> {
    let url = json_text(value, &["download_url", "downloadUrl"]).and_then(|url| web_url(base, &url));
    let given = json_text(value, &["file_name", "fileName"]);
    let sha256 = json_text(value, &["sha256"])
        .map(|hash| hash.trim_start_matches("sha256:").to_ascii_lowercase())
        .filter(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
    let version = json_text(value, &["version"]);
    let mut file = match url {
        Some(url) => {
            let name = given
                .or_else(|| file_name_of(&Url::parse(&url).ok()?))
                .unwrap_or_default();
            file_at(&url, name)
        }
        None => {
            if sha256.is_none() && given.is_none() {
                return None;
            }
            let native = format!("{given:?} {sha256:?} {version:?}");
            ModFile {
                id: short_hash(&native),
                delivery: Delivery::Page {
                    url: page?.to_owned(),
                },
                ..file_at("", given.unwrap_or_default())
            }
        }
    };
    file.variant = json_text(value, &["variant"]).unwrap_or_default();
    file.version = version.or(file.version);
    file.sha256 = sha256;
    file.size_bytes = json_number(value, &["size", "size_bytes", "file_size"])
        .filter(|size| *size > 0.0)
        .map(|size| size as u64);
    file.date = json_text(value, &["updated_at", "updatedAt", "date"]).and_then(|t| parse_day(&t));
    Some(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::marketplace::adapters::finish;

    fn page(body: &str) -> Page {
        Page {
            url: Url::parse("https://example.com/mods/catalog.json").unwrap(),
            body: body.into(),
            total_pages: None,
        }
    }

    /// The example that is shown to those who write catalogs.
    #[test]
    fn the_documented_example_is_read() {
        let text = include_str!("../../../../MOD-CATALOG.md");
        let example = text.split("```json").nth(1).unwrap();
        let example = example.split("```").next().unwrap();
        let mut list = parse("0123456789abcdef", &page(example)).unwrap();
        list.mods.iter_mut().for_each(finish);
        assert_eq!(list.name.as_deref(), Some("Example catalog"));
        assert!(list.complete);
        assert_eq!(list.mods.len(), 2);

        let own = &list.mods[0];
        let item = &own.item;
        assert_eq!(item.title, "Beach Camp");
        assert_eq!(item.author, "Someone");
        assert_eq!(item.version.as_deref(), Some("1.1.0"));
        assert_eq!(item.updated_at.as_deref(), Some("2026-12-20"));
        assert_eq!(item.categories, ["Scripts"]);
        assert_eq!(item.tags, ["camping", "coast"]);
        assert_eq!(own.requirements, ["A script loader"]);
        assert_eq!(item.license.as_deref(), Some("MIT"));
        assert_eq!(item.pictures, 2);
        assert_eq!(
            own.thumbnail.as_deref(),
            Some("https://example.com/mods/img/camp-small.webp")
        );
        let files: Vec<_> = own
            .files
            .iter()
            .map(|file| (file.version.as_deref().unwrap(), file.latest))
            .collect();
        assert_eq!(files, [("1.1.0", true), ("1.0.0", false)]);
        assert_eq!(own.files[0].sha256.as_ref().unwrap().len(), 64);
        assert_eq!(
            own.files[0].delivery,
            Delivery::Direct {
                url: "https://example.com/mods/files/beach-camp-1.1.0.zip".into()
            }
        );
        assert_eq!(own.history.len(), 2);

        // The second one is only to be had on its page.
        let other = &list.mods[1];
        assert!(matches!(&other.files[0].delivery, Delivery::Page { url } if url == "https://example.com/night-drive"));
        assert_eq!(other.files[0].name, "night-drive.zip");
    }

    #[test]
    fn a_bad_mod_does_not_spoil_the_others() {
        let list = parse(
            "0123456789abcdef",
            &page(
                r#"{"mods":[{"id":1,"title":"Good","tags":"one","downloads":"12","rating":99,
                "download_url":"javascript:alert(1)","sha256":"xyz"},{"title":"No id"},{"id":"x"},7,null]}"#,
            ),
        )
        .unwrap();
        assert_eq!(list.mods.len(), 1);
        let own = &list.mods[0];
        assert_eq!(own.item.downloads, Some(12));
        assert_eq!(own.item.rating, None);
        assert_eq!(own.item.tags, ["one"]);
        assert!(own.files.is_empty());
    }

    #[test]
    fn other_json_is_no_catalog() {
        for body in ["{}", "{", r#"{"mods":7}"#, r#"[{"a":1}]"#, "7"] {
            assert!(parse("0123456789abcdef", &page(body)).is_err(), "{body}");
        }
        let empty = parse("0123456789abcdef", &page(r#"{"mods":[],"next":"2.json"}"#)).unwrap();
        assert!(empty.mods.is_empty() && !empty.complete);
        assert_eq!(
            empty.next.as_deref(),
            Some("https://example.com/mods/2.json")
        );
    }
}
