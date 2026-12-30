//! What the texts of all sources have in common: versions, dates, sizes, file
//! names, and descriptions.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

use reqwest::Url;
use scraper::Html;

use super::types::{Delivery, ModFile, short_hash};

/// "18.25 KB", "12MB" or "19291190 Bytes".
pub fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))?;
    let number: f64 = text[..split].replace(',', "").parse().ok()?;
    let unit = match text[split..].trim().to_ascii_lowercase().as_str() {
        "b" | "byte" | "bytes" => 1.0,
        "kb" | "kib" => 1024.0,
        "mb" | "mib" => 1024.0 * 1024.0,
        "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    (number.is_finite() && number >= 0.0).then_some((number * unit) as u64)
}

/// The day of a date in any of the usual ways, as `YYYY-MM-DD`.
pub fn parse_day(text: &str) -> Option<String> {
    let text = text.trim();
    let iso = text.get(..10).filter(|day| {
        day.char_indices().all(|(at, c)| {
            if at == 4 || at == 7 {
                c == '-'
            } else {
                c.is_ascii_digit()
            }
        })
    });
    if let Some(day) = iso {
        return Some(day.to_owned());
    }
    // "27 December 2026", "Dec 27, 2026", "Sun, 27 Dec 2026 06:35:58 GMT"
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let (mut day, mut month, mut year) = (None, None, None);
    for word in text.split(|c: char| c.is_whitespace() || c == ',') {
        if let Ok(number) = word.parse::<u32>() {
            match number {
                1..=31 if day.is_none() => day = Some(number),
                1990..=2999 if year.is_none() => year = Some(number),
                _ => {}
            }
        } else if month.is_none()
            && let Some(start) = word.get(..3)
        {
            let start = start.to_ascii_lowercase();
            month = MONTHS
                .iter()
                .position(|name| *name == start)
                .map(|at| at + 1);
        }
    }
    Some(format!("{}-{:02}-{:02}", year?, month?, day?))
}

/// Where the first version is in `text`: "1.2", "v0.8.1-rc.2", with at least one
/// dot, and not a part of another word or number.
fn version_in(text: &str) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let digit = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_digit);
    let mut at = 0;
    while at < bytes.len() {
        let before = at.checked_sub(1).map(|before| bytes[before]);
        let free = before.is_none_or(|c| !c.is_ascii_alphanumeric() && c != b'.' && c < 0x80);
        let start = at;
        let digits = if matches!(bytes[at], b'v' | b'V') && digit(at + 1) {
            at + 1
        } else {
            at
        };
        if !free || !digit(digits) {
            at += 1;
            continue;
        }
        let mut end = digits;
        let mut dots = 0;
        while digit(end) || (bytes.get(end) == Some(&b'.') && digit(end + 1)) {
            dots += usize::from(bytes[end] == b'.');
            end += 1;
        }
        if dots == 0 {
            at = end;
            continue;
        }
        // "1.2b", "1.2-beta3", "1.2.0-rc.18"
        let tail = &text[end..];
        let skip = usize::from(tail.starts_with(['-', '_', '+']));
        let word: String = tail[skip..]
            .chars()
            .take_while(char::is_ascii_alphabetic)
            .collect();
        let known = ["alpha", "beta", "rc", "pre", "preview", "hotfix", "patch"];
        let is_suffix = known.contains(&word.to_ascii_lowercase().as_str())
            || (skip == 0 && word.len() == 1);
        if is_suffix {
            end += skip + word.len();
            while digit(end) || (bytes.get(end) == Some(&b'.') && digit(end + 1)) {
                end += 1;
            }
        }
        return Some((start, end));
    }
    None
}

/// The first version in `text`, without its "v", and the text without it.
pub fn split_version(text: &str) -> (Option<String>, String) {
    let tidy = |text: &str| {
        text.split(|c: char| c.is_whitespace() || c == '_')
            .map(|word| word.trim_matches(['-', '(', ')', '[', ']', ',']))
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let Some((start, end)) = version_in(text) else {
        return (None, text.split_whitespace().collect::<Vec<_>>().join(" "));
    };
    let version = text[start..end].trim_start_matches(['v', 'V']).to_owned();
    let rest = format!("{} {}", &text[..start], &text[end..]);
    (Some(version), tidy(&rest))
}

/// How two versions compare: "1.10.0" is newer than "1.9".
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let parts = |text: &str| -> Vec<(u64, String)> {
        text.trim_start_matches(['v', 'V'])
            .to_lowercase()
            .split(['.', '-', '+', '_', ' '])
            .map(|part| {
                let digits = part.chars().take_while(char::is_ascii_digit).count();
                (
                    part[..digits].parse().unwrap_or(0),
                    part[digits..].to_owned(),
                )
            })
            .collect()
    };
    let (a, b) = (parts(a), parts(b));
    let none = (0, String::new());
    for at in 0..a.len().max(b.len()) {
        let (a, b) = (a.get(at).unwrap_or(&none), b.get(at).unwrap_or(&none));
        // (A word is an earlier one: 1.0-beta comes before 1.0.)
        let order =
            a.0.cmp(&b.0)
                .then_with(|| a.1.is_empty().cmp(&b.1.is_empty()))
                .then_with(|| a.1.cmp(&b.1));
        if order != Ordering::Equal {
            return order;
        }
    }
    Ordering::Equal
}

// ------------------------------------------------------------------- files --

/// What a mod can come as. (`.rar` is found too, so that the player is told what
/// to do with it.)
const FILES: &[&str] = &["zip", "7z", "rar", "asi", "dll", "luau", "lua"];

/// Whether `name` ends like a mod's file.
pub fn is_mod_file(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, ending)| {
        !stem.is_empty() && FILES.iter().any(|own| ending.eq_ignore_ascii_case(own))
    })
}

/// The file name at the end of an address, if a mod's file is there.
pub fn file_name_of(url: &Url) -> Option<String> {
    let last = url.path_segments()?.next_back()?;
    let name = percent_decoded(last);
    is_mod_file(&name).then_some(name)
}

pub fn percent_decoded(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        let code = after
            .get(..2)
            .filter(|_| first == b'%')
            .and_then(|code| std::str::from_utf8(code).ok())
            .and_then(|code| u8::from_str_radix(code, 16).ok());
        match code {
            Some(byte) => {
                bytes.push(byte);
                rest = &after[2..];
            }
            None => {
                bytes.push(first);
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A file that is known by its name and address alone.
pub fn file_at(url: &str, name: String) -> ModFile {
    let stem = name.rsplit_once('.').map_or("", |(stem, _)| stem);
    let (version, variant) = split_version(stem);
    ModFile {
        id: short_hash(url),
        name,
        version,
        variant,
        date: None,
        size_bytes: None,
        sha256: None,
        delivery: Delivery::Direct {
            url: url.to_owned(),
        },
        latest: false,
    }
}

/// The first SHA-256 in `text`.
pub fn sha256_in(text: &str) -> Option<String> {
    let mut run = 0;
    for (at, byte) in text.bytes().chain(*b" ").enumerate() {
        if byte.is_ascii_hexdigit() {
            run += 1;
            continue;
        }
        if run == 64 && !byte.is_ascii_alphanumeric() {
            let start = at - 64;
            let before = start.checked_sub(1).map(|at| text.as_bytes()[at]);
            if before.is_none_or(|c| !c.is_ascii_alphanumeric()) {
                return Some(text[start..at].to_ascii_lowercase());
            }
        }
        run = 0;
    }
    None
}

/// Puts the newest first, and marks the newest of each variant.
pub fn sort_files(files: &mut Vec<ModFile>) {
    let mut seen = HashSet::new();
    files.retain(|file| seen.insert(file.id.clone()));
    files.sort_by(|a, b| {
        let versions = match (&a.version, &b.version) {
            (Some(a), Some(b)) => compare_versions(b, a),
            _ => Ordering::Equal,
        };
        versions.then_with(|| b.date.cmp(&a.date))
    });
    let mut variants = HashSet::new();
    for file in files {
        file.latest = variants.insert(file.variant.to_lowercase());
    }
}

// ------------------------------------------------------------ descriptions --

/// A description as the page may show it: text tags only, without attributes,
/// links or pictures.
pub fn sanitize(html: &str) -> String {
    let tags = [
        "p", "br", "ul", "ol", "li", "b", "strong", "i", "em", "u", "h3", "h4", "code", "pre",
        "blockquote",
    ];
    let dropped = [
        "script", "style", "ins", "template", "iframe", "object", "svg", "nav", "aside", "form",
        "button", "select", "textarea", "noscript", "title",
    ];
    ammonia::Builder::empty()
        .tags(tags.into())
        .tag_attributes(HashMap::new())
        .generic_attributes(HashSet::new())
        .clean_content_tags(dropped.into())
        .clean(html)
        .to_string()
        .trim()
        .to_owned()
}

/// Text or HTML of a source, whichever it is, sanitized.
pub fn describe(text: &str) -> String {
    let is_html = ["</", "<br", "<p>", "<li>"]
        .iter()
        .any(|sign| text.contains(sign));
    if is_html {
        return sanitize(text);
    }
    let escaped = text.replace('&', "&amp;").replace('<', "&lt;");
    let paragraphs: String = escaped
        .replace("\r\n", "\n")
        .split("\n\n")
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| format!("<p>{}</p>", part.replace('\n', "<br>")))
        .collect();
    sanitize(&paragraphs)
}

/// The words of some HTML.
pub fn plain(html: &str) -> String {
    if !html.contains(['<', '&']) {
        return words(html);
    }
    // (Blocks end words, their tags do not.)
    let spaced = html.replace('<', " <");
    let text: String = Html::parse_fragment(&spaced)
        .root_element()
        .text()
        .collect();
    words(&text)
}

pub fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn shorten(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_owned();
    }
    let start: String = text.chars().take(most).collect();
    let end = start.rfind(' ').unwrap_or(start.len());
    format!("{}…", &start[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_dates_are_read() {
        assert_eq!(parse_size("18.25 KB"), Some(18688));
        assert_eq!(parse_size("19291190 Bytes"), Some(19291190));
        assert_eq!(parse_size("1.5GB"), Some(1610612736));
        assert_eq!(parse_size("about 3 MB"), None);
        assert_eq!(parse_size("300"), None);
        for text in [
            "2026-12-27T06:35:58Z",
            "2026-12-27",
            "27 December 2026",
            "Dec 27, 2026",
            "Sun, 27 Dec 2026 06:35:58 GMT",
        ] {
            assert_eq!(parse_day(text).as_deref(), Some("2026-12-27"), "{text}");
        }
        assert_eq!(parse_day("yesterday"), None);
        assert_eq!(parse_day(""), None);
    }

    #[test]
    fn versions_are_split_from_their_variant() {
        let is = |text: &str, version: Option<&str>, rest: &str| {
            let expected = (version.map(str::to_owned), rest.to_owned());
            assert_eq!(split_version(text), expected, "{text}");
        };
        is("1.1.0 Full", Some("1.1.0"), "Full");
        is("0.8.1 runner (larp)", Some("0.8.1"), "runner larp");
        is("Camp v5.5.0 port", Some("5.5.0"), "Camp port");
        is("Camp-Lite-1.1.0", Some("1.1.0"), "Camp-Lite");
        is("camp_v0.2.0-rc.18_full", Some("0.2.0-rc.18"), "camp full");
        is("camp-1.2b", Some("1.2b"), "camp");
        is("Main file 2", None, "Main file 2");
        is("Map2 pack", None, "Map2 pack");
        is("é1.0", None, "é1.0");
        is("", None, "");
    }

    #[test]
    fn versions_are_compared_by_their_numbers() {
        for (new, old) in [
            ("1.10.0", "1.9"),
            ("2.0", "1.9.9"),
            ("1.0.1", "1.0"),
            ("1.0", "1.0-beta"),
            ("v0.16.0-alpha", "0.15.0"),
            ("1.2b", "1.2a"),
        ] {
            assert_eq!(compare_versions(new, old), Ordering::Greater, "{new} {old}");
            assert_eq!(compare_versions(old, new), Ordering::Less, "{old} {new}");
        }
        assert_eq!(compare_versions("1.0", "v1.0.0"), Ordering::Equal);
    }

    #[test]
    fn files_are_known_by_their_address() {
        let name = |url: &str| file_name_of(&Url::parse(url).unwrap());
        assert_eq!(
            name("https://example.com/a/My%20Mod%201.0.zip?x=1").as_deref(),
            Some("My Mod 1.0.zip")
        );
        assert_eq!(name("https://example.com/a/"), None);
        assert_eq!(name("https://example.com/setup.exe"), None);
        assert_eq!(name("https://example.com/.zip"), None);
        assert_eq!(percent_decoded("a%2"), "a%2");
        assert_eq!(percent_decoded("%é"), "%é");
    }

    #[test]
    fn the_newest_of_each_variant_is_marked() {
        let file = |name: &str| file_at(&format!("https://example.com/{name}"), name.into());
        let mut files = vec![
            file("a-1.0.zip"),
            file("a-1.10.zip"),
            file("b-1.2.zip"),
            file("a-1.10.zip"),
        ];
        sort_files(&mut files);
        let shown: Vec<_> = files
            .iter()
            .map(|file| (file.name.as_str(), file.latest))
            .collect();
        assert_eq!(
            shown,
            [("a-1.10.zip", true), ("b-1.2.zip", true), ("a-1.0.zip", false)]
        );
    }

    #[test]
    fn hashes_are_found_in_texts() {
        let hash = "AB".repeat(32);
        let found = Some("ab".repeat(32));
        assert_eq!(sha256_in(&format!("SHA-256: {hash}")), found);
        assert_eq!(sha256_in(&format!("/file/{hash}/detection")), found);
        assert_eq!(sha256_in(&format!("{hash}0")), None);
        assert_eq!(sha256_in(&format!("x{hash}")), None);
        assert_eq!(sha256_in("none"), None);
    }

    #[test]
    fn descriptions_lose_everything_but_their_text() {
        let dirty = concat!(
            r#"<p onclick="x()" style="color:red">Hi <a href="javascript:x()">there</a></p>"#,
            r#"<script>alert(1)</script><img src=x onerror=alert(1)>"#,
            r#"<iframe src="https://evil.example">in</iframe>"#,
            r#"<ul class="a" title="t" lang="fr"><li>One</li></ul><svg><script>alert(2)</script></svg>"#,
            r#"<b>5 &lt; 6</b>"#,
        );
        assert_eq!(
            describe(dirty),
            "<p>Hi there</p><ul><li>One</li></ul><b>5 &lt; 6</b>"
        );
        assert_eq!(
            describe("One < two & three\nfour\n\nfive"),
            "<p>One &lt; two &amp; three<br>four</p><p>five</p>"
        );
        assert_eq!(plain("<p>One</p><p>two &amp; three</p>"), "One two & three");
        assert_eq!(shorten("one two three", 8), "one two…");
    }
}
