//! RSS and Atom: each entry is a mod. A feed has only the newest entries, so
//! what it held before stays known.

use feed_rs::model::Entry;
use reqwest::Url;

use super::{Listing, html, nothing, web_url};
use crate::marketplace::{
    fetch::{FetchError, Page},
    text::{describe, file_at, file_name_of, parse_day, plain, shorten, split_version},
    types::{ModKey, StoredMod},
};

pub fn looks_like(body: &str) -> bool {
    let start: String = body.chars().take(2000).collect();
    ["<rss", "<feed", "<rdf:RDF"]
        .iter()
        .any(|sign| start.contains(sign))
}

pub fn parse(source: &str, page: &Page) -> Result<Listing, FetchError> {
    let feed = feed_rs::parser::Builder::new()
        .base_uri(Some(page.url.as_str()))
        .build()
        .parse(page.body.as_bytes())
        .map_err(|error| FetchError::Format(format!("This feed was not understood: {error}")))?;
    let mods: Vec<StoredMod> = feed
        .entries
        .into_iter()
        .filter_map(|entry| parse_entry(source, &page.url, entry))
        .collect();
    if mods.is_empty() {
        return Err(nothing());
    }
    Ok(Listing {
        mods,
        next: None,
        complete: false,
        name: feed.title.map(|title| plain(&title.content)),
    })
}

fn parse_entry(source: &str, base: &Url, entry: Entry) -> Option<StoredMod> {
    let title = plain(&entry.title.as_ref()?.content);
    let page = entry
        .links
        .iter()
        .find(|link| link.rel.as_deref().is_none_or(|rel| rel == "alternate"))
        .and_then(|link| web_url(base, &link.href));
    if title.is_empty() {
        return None;
    }
    let native = page.clone().unwrap_or_else(|| entry.id.clone());
    let mut own = StoredMod::new(ModKey::new(source, &native), title);

    let summary = entry.summary.map(|text| text.content).unwrap_or_default();
    let content = entry
        .content
        .and_then(|content| content.body)
        .unwrap_or_else(|| summary.clone());
    let inside = html::parse_part(
        &page.as_deref().and_then(|url| Url::parse(url).ok())
            .unwrap_or_else(|| base.clone()),
        &content,
    );
    own.files = inside.files;
    own.screenshots = inside.pictures;
    own.description_html = describe(&content);

    // Files and pictures that hang on the entry itself.
    let hung = entry.media.iter().flat_map(|media| &media.content);
    for media in hung {
        let Some(url) = &media.url else { continue };
        let kind = media.content_type.as_ref().map(ToString::to_string);
        if let Some(name) = file_name_of(url) {
            let mut file = file_at(url.as_str(), name);
            file.size_bytes = media.size.filter(|size| *size > 0);
            own.files.insert(0, file);
        } else if kind.is_some_and(|kind| kind.starts_with("image/")) {
            own.screenshots.insert(0, url.to_string());
        }
    }
    for link in &entry.links {
        let Some(url) = web_url(base, &link.href).and_then(|url| Url::parse(&url).ok()) else {
            continue;
        };
        if link.rel.as_deref() == Some("enclosure")
            && let Some(name) = file_name_of(&url)
        {
            own.files.insert(0, file_at(url.as_str(), name));
        }
    }
    own.thumbnail = entry
        .media
        .iter()
        .flat_map(|media| &media.thumbnails)
        .find_map(|picture| web_url(base, &picture.image.uri));

    let item = &mut own.item;
    let text = if summary.is_empty() { &content } else { &summary };
    item.summary = shorten(&plain(text), 240);
    item.version = split_version(&item.title).0;
    item.author = entry
        .authors
        .first()
        .and_then(|author| Some(author.name.as_ref()?.trim().to_owned()))
        .unwrap_or_default();
    item.updated_at = entry
        .updated
        .or(entry.published)
        .and_then(|time| parse_day(&time.to_string()));
    item.categories = entry
        .categories
        .into_iter()
        .map(|category| plain(&category.label.unwrap_or(category.term)))
        .collect();
    item.license = entry.rights.map(|rights| plain(&rights.content));
    own.has_page = own.files.is_empty() && page.is_some();
    item.page_url = page;
    Some(own)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(body: &str) -> Result<Listing, FetchError> {
        assert!(looks_like(body));
        parse(
            "0123456789abcdef",
            &Page {
                url: Url::parse("https://example.com/feed.xml").unwrap(),
                body: body.into(),
                total_pages: None,
            },
        )
    }

    #[test]
    fn rss_entries_are_mods() {
        let list = read(
            r#"<?xml version="1.0"?><rss version="2.0" xmlns:content="http://purl.org/rss/1.0/modules/content/"
            xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:media="http://search.yahoo.com/mrss/"><channel><title>Mods &amp; more</title>
            <item><title>Beach Camp 1.1</title><link>https://example.com/camp</link><dc:creator>Someone</dc:creator>
            <pubDate>Sun, 20 Dec 2026 10:00:00 GMT</pubDate><category>Scripts</category><description>A tent.</description>
            <content:encoded><![CDATA[<p>A tent.</p><img src="/a.png">]]></content:encoded>
            <media:thumbnail url="https://example.com/t.png"/>
            <enclosure url="https://example.com/camp-1.1.zip" length="100" type="application/zip"/></item>
            <item><title>News</title><link>https://example.com/news</link></item></channel></rss>"#,
        )
        .unwrap();
        assert_eq!(list.name.as_deref(), Some("Mods & more"));
        assert!(!list.complete);
        let own = &list.mods[0];
        assert_eq!(own.item.title, "Beach Camp 1.1");
        assert_eq!(own.item.author, "Someone");
        assert_eq!(own.item.version.as_deref(), Some("1.1"));
        assert_eq!(own.item.updated_at.as_deref(), Some("2026-12-20"));
        assert_eq!(own.item.categories, ["Scripts"]);
        assert_eq!(own.files[0].name, "camp-1.1.zip");
        assert_eq!(own.thumbnail.as_deref(), Some("https://example.com/t.png"));
        assert_eq!(own.screenshots, ["https://example.com/a.png"]);
        assert!(!own.has_page && list.mods[1].has_page);
    }

    #[test]
    fn atom_entries_are_mods() {
        let list = read(
            r#"<feed xmlns="http://www.w3.org/2005/Atom"><title>Mods</title><id>x</id><updated>2026-12-20T10:00:00Z</updated>
            <entry><title>Camp</title><id>1</id><updated>2026-12-20T10:00:00Z</updated><author><name>Someone</name></author>
            <link href="/camp"/><link rel="enclosure" href="/camp.zip"/><summary>A tent.</summary></entry></feed>"#,
        )
        .unwrap();
        let own = &list.mods[0];
        assert_eq!(own.item.page_url.as_deref(), Some("https://example.com/camp"));
        assert_eq!(own.files[0].name, "camp.zip");
    }

    #[test]
    fn an_empty_or_broken_feed_is_an_error() {
        assert!(read("<rss version=\"2.0\"><channel><title>x</title></channel></rss>").is_err());
        assert!(read("<rss").is_err());
    }
}
