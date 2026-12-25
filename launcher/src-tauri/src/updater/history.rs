//! Release selection is repeated at install time. The UI supplies a tag, never URLs.
use super::*;
use serde::de::DeserializeOwned;

// BOBA v1.0.0 introduced paired BOBA-BUILD-ID launcher/core releases.
const FIRST_PAIRED_BUILD: &str = "1.0.0";

pub(super) fn stable(tag: &str) -> Option<SemVer> {
    let version = parse_semver(tag)?;
    (tag == format!("v{}.{}.{}", version.major, version.minor, version.patch)).then_some(version)
}

fn rollback_version(tag: &str) -> Result<SemVer> {
    let version = stable(tag).context("Choose a stable release tag such as v1.0.0")?;
    ensure!(
        version >= parse_semver(FIRST_PAIRED_BUILD).unwrap()
            && version < parse_semver(CURRENT_VERSION).context("Invalid launcher version")?,
        "Choose an older BOBA release from v{FIRST_PAIRED_BUILD} onward"
    );
    Ok(version)
}

pub(super) fn response_text(response: reqwest::blocking::Response, limit: u64) -> Result<String> {
    ensure!(allowed_response_url(response.url()), "Unexpected release host");
    let mut text = String::new();
    response.take(limit + 1).read_to_string(&mut text)?;
    ensure!(
        text.len() as u64 <= limit,
        "Release response exceeds size limit"
    );
    Ok(text)
}

fn fetch<T: DeserializeOwned>(source: Source, suffix: &str) -> Result<T> {
    let client = http_client(Duration::from_secs(20))?;
    let request = client
        .get(format!("{}{suffix}", source.api()))
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    let name = source.name();
    let response = request
        .send()
        .with_context(|| format!("Checking {name} for releases"))?;
    ensure!(
        response.status().is_success(),
        "{name} returned HTTP {}",
        response.status()
    );
    serde_json::from_str(&response_text(response, 8 * 1024 * 1024)?)
        .with_context(|| format!("Parsing {name} release metadata"))
}

fn info(source: Source, release: GitHubRelease, requested: Option<&str>) -> Result<UpdateInfo> {
    let tag = release.tag_name.as_str();
    ensure!(
        !release.draft && !release.prerelease && stable(tag).is_some(),
        "Expected a stable release"
    );
    if let Some(expected) = requested {
        ensure!(
            tag == expected,
            "Requested {expected}, but {} returned {tag}",
            source.name()
        );
    }
    let page = source.page();
    let release_url = format!("{page}/tag/{tag}");
    ensure!(release.html_url == release_url, "Unexpected release page");
    let asset = |name: &str| -> Result<&GitHubAsset> {
        let mut matches = release
            .assets
            .iter()
            .filter(|a| a.name.eq_ignore_ascii_case(name));
        let file = matches
            .next()
            .with_context(|| format!("{tag} is missing {name}"))?;
        ensure!(
            matches.next().is_none() && file.name == name,
            "Ambiguous release asset {name}"
        );
        ensure!(
            file.browser_download_url == format!("{page}/download/{tag}/{name}"),
            "Unexpected {name} URL for {tag}"
        );
        Ok(file)
    };
    let zip = asset(ASSET_NAME)?;
    let sums = asset(CHECKSUMS_NAME)?;
    ensure!(
        (1..=MAX_RELEASE_ZIP).contains(&zip.size) && (1..=65536).contains(&sums.size),
        "Invalid release asset size"
    );
    let latest_version = tag[1..].to_owned();
    Ok(UpdateInfo {
        current_version: CURRENT_VERSION.to_owned(),
        update_available: is_newer(CURRENT_VERSION, &latest_version),
        latest_version,
        release_name: release
            .name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| tag.to_owned()),
        release_url,
        notes: release.body.unwrap_or_default(),
        asset_url: Some(zip.browser_download_url.clone()),
        asset_size: Some(zip.size),
        checksums_url: Some(sums.browser_download_url.clone()),
        source: source.name().to_owned(),
    })
}

fn head_asset_size(client: &Client, url: &str, name: &str) -> Result<u64> {
    let response = retry_interrupted_get(|| client.head(url).send())
        .with_context(|| format!("Checking {name}"))?;
    ensure!(
        response.status().is_success(),
        "{name} returned HTTP {}",
        response.status()
    );
    ensure!(
        allowed_response_url(response.url()),
        "Unexpected download host"
    );
    response
        .headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .with_context(|| format!("{name} response missing Content-Length"))
}

/// Rate-limit-free fallback when `api.github.com` returns HTTP 403/429 on shared IPs.
/// Resolves `/releases/latest` via HTTPS redirect on `github.com` and verifies both
/// canonical release assets (`SHA256SUMS.txt` and `boba-win64.zip`) with `HEAD`.
fn release_via_web(source: Source, requested: Option<&str>) -> Result<UpdateInfo> {
    let client = http_client(Duration::from_secs(20))?;
    let page = source.page();
    let tag = match requested {
        Some(tag) => {
            ensure!(stable(tag).is_some(), "Invalid release tag");
            tag.to_owned()
        }
        None => {
            let latest_url = format!("{page}/latest");
            let response = retry_interrupted_get(|| client.head(&latest_url).send())
                .context("Checking GitHub releases page")?;
            ensure!(
                response.status().is_success(),
                "GitHub releases page returned HTTP {}",
                response.status()
            );
            ensure!(allowed_response_url(response.url()), "Unexpected release host");
            let prefix = format!("{page}/tag/");
            let tag = response
                .url()
                .as_str()
                .strip_prefix(&prefix)
                .context("Unexpected latest release redirect")?
                .to_owned();
            ensure!(stable(&tag).is_some(), "Expected a stable release");
            tag
        }
    };
    let zip_url = format!("{page}/download/{tag}/{ASSET_NAME}");
    let sums_url = format!("{page}/download/{tag}/{CHECKSUMS_NAME}");
    let sums_size = head_asset_size(&client, &sums_url, CHECKSUMS_NAME)?;
    let zip_size = head_asset_size(&client, &zip_url, ASSET_NAME)?;
    ensure!(
        (1..=MAX_RELEASE_ZIP).contains(&zip_size) && (1..=65536).contains(&sums_size),
        "Invalid release asset size"
    );
    let latest_version = tag[1..].to_owned();
    let release_url = format!("{page}/tag/{tag}");
    Ok(UpdateInfo {
        current_version: CURRENT_VERSION.to_owned(),
        update_available: is_newer(CURRENT_VERSION, &latest_version),
        latest_version,
        release_name: format!("BOBA {tag}"),
        release_url: release_url.clone(),
        notes: format!("Release notes: {release_url}"),
        asset_url: Some(zip_url),
        asset_size: Some(zip_size),
        checksums_url: Some(sums_url),
        source: source.name().to_owned(),
    })
}

fn parse_atom_tags(page: &str, atom: &str) -> Vec<String> {
    let needle = format!("href=\"{page}/tag/");
    let mut tags = Vec::new();
    let mut rest = atom;
    while let Some(pos) = rest.find(&needle) {
        rest = &rest[pos + needle.len()..];
        let Some(end) = rest.find('"') else { break };
        let tag = &rest[..end];
        if stable(tag).is_some() && !tags.iter().any(|seen| seen == tag) {
            tags.push(tag.to_owned());
        }
        rest = &rest[end + 1..];
    }
    tags
}

fn list_via_atom(source: Source) -> Result<Vec<UpdateInfo>> {
    let client = http_client(Duration::from_secs(20))?;
    let page = source.page();
    let atom_url = format!("{page}.atom");
    let response = retry_interrupted_get(|| client.get(&atom_url).send())
        .context("Fetching GitHub releases Atom feed")?;
    ensure!(
        response.status().is_success(),
        "GitHub releases Atom feed returned HTTP {}",
        response.status()
    );
    let atom = response_text(response, 2 * 1024 * 1024)?;
    let mut versions = std::collections::BTreeMap::new();
    for tag in parse_atom_tags(&page, &atom) {
        if let Ok(version) = rollback_version(&tag) {
            let latest_version = tag[1..].to_owned();
            let release_url = format!("{page}/tag/{tag}");
            versions.entry(version).or_insert_with(|| UpdateInfo {
                current_version: CURRENT_VERSION.to_owned(),
                update_available: false,
                latest_version,
                release_name: format!("BOBA {tag}"),
                release_url: release_url.clone(),
                notes: format!("Release notes: {release_url}"),
                asset_url: Some(format!("{page}/download/{tag}/{ASSET_NAME}")),
                asset_size: None,
                checksums_url: Some(format!("{page}/download/{tag}/{CHECKSUMS_NAME}")),
                source: source.name().to_owned(),
            });
        }
    }
    Ok(versions.into_values().rev().collect())
}

pub(super) fn release(source: Source, tag: Option<&str>) -> Result<UpdateInfo> {
    let suffix = match tag {
        Some(tag) => {
            ensure!(stable(tag).is_some(), "Invalid release tag");
            format!("/tags/{tag}")
        }
        None => "/latest".to_owned(),
    };
    fetch(source, &suffix)
        .and_then(|item| info(source, item, tag))
        .or_else(|api_err| {
            release_via_web(source, tag)
                .with_context(|| format!("GitHub API failed ({api_err:#}), and web fallback failed"))
        })
}

pub(super) fn rollback(tag: &str) -> Result<UpdateInfo> {
    rollback_version(tag)?;
    first_available(|source| release(source, Some(tag))).with_context(|| format!("Could not verify {tag}"))
}

fn eligible(source: Source, releases: Vec<GitHubRelease>) -> Vec<UpdateInfo> {
    let mut versions = std::collections::BTreeMap::new();
    for release in releases {
        if let Ok(version) = rollback_version(&release.tag_name)
            && let Ok(info) = info(source, release, None)
        {
            versions.entry(version).or_insert(info);
        }
    }
    versions.into_values().rev().collect()
}

fn list(source: Source) -> Result<Vec<UpdateInfo>> {
    let suffix = match source {
        Source::GitHub => "?per_page=100",
    };
    fetch(source, suffix)
        .map(|items| eligible(source, items))
        .or_else(|api_err| {
            list_via_atom(source)
                .with_context(|| format!("GitHub API failed ({api_err:#}), and Atom fallback failed"))
        })
}

/// Query eligible older BOBA releases from GitHub (`GattoOwO/boba`) for rollback.
pub fn previous_releases() -> Result<Vec<UpdateInfo>> {
    previous_releases_with(list)
}

fn previous_releases_with(mut fetch_list: impl FnMut(Source) -> Result<Vec<UpdateInfo>>) -> Result<Vec<UpdateInfo>> {
    let mut answered = false;
    let result = first_available(|source| {
        let releases = fetch_list(source)?;
        answered = true;
        ensure!(!releases.is_empty(), "No eligible previous releases");
        Ok(releases)
    });
    match result {
        Err(_) if answered => Ok(Vec::new()),
        other => other,
    }
}

// The checksum authenticates the ZIP against the release metadata. Check the
// actual payload as well to catch mislabelled or mixed release artifacts.
pub(super) fn build_stamp(exe: &[u8]) -> Result<&[u8]> {
    ensure!(exe.starts_with(b"MZ"), "Not a BOBA executable");
    let mut stamp = None;
    for (offset, byte) in exe.iter().enumerate() {
        let id = match *byte {
            b'B' => exe[offset..]
                .strip_prefix(b"BOBA-BUILD-ID:")
                .and_then(|tail| tail.get(..28)),
            b'V' => exe[offset..]
                .strip_prefix(b"VODKA-BUILD-ID:")
                .and_then(|tail| tail.get(..28)),
            _ => None,
        };
        let Some(id) = id else {
            continue;
        };
        if id[..12].iter().all(u8::is_ascii_hexdigit)
            && id[12] == b'-'
            && id[13..27].iter().all(u8::is_ascii_digit)
            && id[27] == b';'
        {
            ensure!(
                stamp.is_none_or(|prev| prev == id),
                "Conflicting BOBA build IDs"
            );
            stamp = Some(id);
        }
    }
    stamp.context("Missing BOBA build ID")
}

// A suffix alone does not prove this is a self-update artifact. The runner
// also carries a build ID, so require the launcher's config filename as well.
pub(super) fn launcher_backup(bytes: &[u8]) -> bool {
    const CONFIG: &[u8] = b"launcher-config.json";
    build_stamp(bytes).is_ok() && bytes.windows(CONFIG.len()).any(|word| word == CONFIG)
}

pub(super) fn verify_pair(tag: &str, core: &[u8], launcher: &[u8], rollback: bool) -> Result<()> {
    let version = if rollback {
        rollback_version(tag)?
    } else {
        stable(tag).context("Invalid release tag")?
    };
    ensure!(
        build_stamp(core)? == build_stamp(launcher)?,
        "Launcher and runner builds do not match"
    );
    // Tauri writes both file and product versions in VS_FIXEDFILEINFO.
    // Include its resource key and padding to avoid matching a stray DWORD.
    let ms =
        u32::from(u16::try_from(version.major)?) << 16 | u32::from(u16::try_from(version.minor)?);
    let ls = u32::from(u16::try_from(version.patch)?) << 16;
    let fixed: Vec<u8> = [0xfeef04bd, 0x10000, ms, ls, ms, ls]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let key = b"V\0S\0_\0V\0E\0R\0S\0I\0O\0N\0_\0I\0N\0F\0O\0\0\0\0\0";
    ensure!(
        launcher.iter().enumerate().any(|(i, byte)| *byte == 0xbd
            && launcher[..i].ends_with(key)
            && launcher[i..].starts_with(&fixed)),
        "Downloaded launcher does not report version {tag}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(source: Source, tag: &str) -> GitHubRelease {
        GitHubRelease {
            tag_name: tag.into(),
            name: None,
            body: None,
            html_url: format!("{}/tag/{tag}", source.page()),
            draft: false,
            prerelease: false,
            assets: [ASSET_NAME, CHECKSUMS_NAME]
                .map(|name| GitHubAsset {
                    name: name.into(),
                    size: 42,
                    browser_download_url: format!("{}/download/{tag}/{name}", source.page()),
                })
                .into(),
        }
    }

    #[test]
    fn accepts_only_canonical_paired_older_versions() {
        for tag in [
            "1.0.0",
            "v1.0",
            "v01.0.0",
            "V1.0.0",
            "v1.0.0 ",
            "v1.0.0/../",
            "v1.0.0+local",
            "v1.0.1-beta",
            "v0.9.9",
            "v999.0.0",
            &format!("v{CURRENT_VERSION}"),
        ] {
            assert!(rollback_version(tag).is_err(), "{tag}");
        }
        assert!(rollback_version("v1.0.0").is_ok());
    }

    #[test]
    fn history_excludes_incomplete_drafts_and_duplicates_and_sorts_numerically() {
        let source = Source::GitHub;
        let mut input: Vec<_> = [
            "v1.0.0", "v1.0.2", "v1.0.0", "v0.9.1", "v1.0.1", "v1.0.1", "v1.0.1", "v1.0.1",
        ]
        .map(|tag| fixture(source, tag))
        .into();
        input[4].draft = true;
        input[5].prerelease = true;
        input[6].assets.pop();
        input[7].assets.remove(0);
        assert_eq!(
            eligible(source, input)
                .into_iter()
                .map(|i| i.latest_version)
                .collect::<Vec<_>>(),
            ["1.0.2", "1.0.0"]
        );
    }

    #[test]
    fn github_release_requires_exact_boba_repo_urls() {
        let source = Source::GitHub;
        let tag = "v1.0.2";
        let release = info(source, fixture(source, tag), Some(tag)).unwrap();
        assert_eq!(release.source, "GitHub");
        assert!(allowed_update_url(release.checksums_url.as_deref().unwrap()));
        assert!(info(source, fixture(source, tag), Some("v1.0.1")).is_err());
        let mut bad = fixture(source, tag);
        bad.assets[1].browser_download_url =
            format!("https://github.com/skuza-oss/vodka/releases/download/{tag}/{CHECKSUMS_NAME}");
        assert!(info(source, bad, Some(tag)).is_err());
        let mut dup = fixture(source, tag);
        dup.assets.push(fixture(source, tag).assets.remove(0));
        assert!(info(source, dup, Some(tag)).is_err());
    }

    #[test]
    fn launcher_must_match_tag_and_core_stamp() {
        let core = b"MZ...BOBA-BUILD-ID:123456789abc-20261212000000;";
        let mut exe = core.to_vec();
        for c in "VS_VERSION_INFO\0\0".encode_utf16() {
            exe.extend(c.to_le_bytes());
        }
        for word in [0xfeef04bdu32, 0x10000, 1 << 16, 0, 1 << 16, 0] {
            exe.extend(word.to_le_bytes());
        }
        verify_pair("v1.0.0", core, &exe, true).unwrap();
        verify_pair("v1.0.0", core, &exe, false).unwrap();
        assert!(verify_pair("v1.0.1", core, &exe, true).is_err());
        exe[20] = b'f';
        assert!(verify_pair("v1.0.0", core, &exe, true).is_err());
        assert!(build_stamp(b"MZ...BOBA-BUILD-ID:dev;").is_err());
    }

    #[test]
    fn missing_or_null_title_and_notes_use_the_release_tag() {
        for nullable in [false, true] {
            let mut json = serde_json::json!({
                "tag_name":"v1.0.0", "draft":false, "prerelease":false,
                "html_url":"https://github.com/GattoOwO/boba/releases/tag/v1.0.0"
            });
            if nullable {
                json["name"] = serde_json::Value::Null;
                json["body"] = serde_json::Value::Null;
            }
            let mut release: GitHubRelease = serde_json::from_value(json).unwrap();
            release.assets = fixture(Source::GitHub, "v1.0.0").assets;
            let result = info(Source::GitHub, release, None).unwrap();
            assert_eq!(result.release_name, "v1.0.0");
            assert_eq!(result.notes, "");
        }
    }

    #[test]
    fn empty_history_is_distinct_from_network_failure() {
        let entries = previous_releases_with(|source| {
            Ok(vec![info(source, fixture(source, "v1.0.0"), None)?])
        }).unwrap();
        assert_eq!(entries[0].source, Source::GitHub.name());
        assert!(previous_releases_with(|_| Ok(Vec::new())).unwrap().is_empty());
        assert!(previous_releases_with(|_| bail!("offline")).is_err());
    }

    #[test]
    fn atom_feed_extracts_only_canonical_boba_release_tags() {
        let page = Source::GitHub.page();
        let feed = format!(
            r#"<feed>
            <entry><link href="{page}/tag/v1.0.3"/></entry>
            <entry><link href="{page}/tag/v1.0.2-beta.1"/></entry>
            <entry><link href="{page}/tag/v1.0.2"/></entry>
            <entry><link href="https://github.com/skuza-oss/vodka/releases/tag/v0.9.1"/></entry>
            <entry><link href="{page}/tag/v1.0.2"/></entry>
            <entry><link href="{page}/tag/v1.0.0"/></entry>
            </feed>"#
        );
        assert_eq!(parse_atom_tags(&page, &feed), ["v1.0.3", "v1.0.2", "v1.0.0"]);
    }

    #[test]
    #[ignore = "Live read-only request to GattoOwO/boba GitHub Releases"]
    fn official_history_tags_are_usable() {
        let source = Source::GitHub;
        let history = list(source).unwrap();
        let first = history.first().expect("no eligible versions");
        let tag = format!("v{}", first.latest_version);
        let exact = release(source, Some(&tag)).unwrap();
        assert_eq!(first.asset_url, exact.asset_url);
        assert_eq!(first.checksums_url, exact.checksums_url);
        if let Some(size) = first.asset_size {
            assert_eq!(Some(size), exact.asset_size);
        } else {
            assert!(exact.asset_size.is_some());
        }
        println!("{source:?}: {} releases through {tag}", history.len());
    }
}
