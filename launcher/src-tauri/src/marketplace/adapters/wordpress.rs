//! WordPress' REST interface: each post is a mod. Any of its lists will do, also
//! one of a type of post the site made for its mods.

use reqwest::Url;
use serde_json::Value;

use super::{Listing, html, json_text, nothing, parse_json, web_url};
use crate::marketplace::{
    fetch::{FetchError, Page},
    text::{describe, parse_day, plain, shorten, split_version},
    types::{ModKey, StoredMod},
};

const PER_PAGE: usize = 50;

/// The list of posts, from the interface's root.
pub fn endpoint(root: &str) -> String {
    // (Without speaking addresses the root is `/?rest_route=/`.)
    let mark = if root.contains('?') { '&' } else { '?' };
    format!("{root}wp/v2/posts{mark}per_page={PER_PAGE}&_embed=1")
}

pub fn looks_like(json: &str) -> bool {
    let start: String = json.chars().take(20_000).collect();
    start.starts_with('[') && start.contains("\"title\"") && start.contains("\"rendered\"")
}

pub fn parse(source: &str, page: &Page) -> Result<Listing, FetchError> {
    let json = parse_json(page)?;
    let posts = json.as_array().ok_or_else(nothing)?;
    let mods: Vec<StoredMod> = posts
        .iter()
        .filter_map(|post| parse_post(source, &page.url, post))
        .collect();
    if mods.is_empty() {
        return Err(nothing());
    }
    let number = |name: &str| {
        let mut pairs = page.url.query_pairs();
        pairs
            .find(|(key, _)| key == name)
            .and_then(|(_, value)| value.parse::<usize>().ok())
    };
    let at = number("page").unwrap_or(1);
    let more = match page.total_pages {
        Some(all) => at < all as usize,
        None => posts.len() >= number("per_page").unwrap_or(10),
    };
    Ok(Listing {
        mods,
        next: more.then(|| with_page(&page.url, at + 1)),
        complete: at == 1 && !more,
        name: None,
    })
}

fn with_page(url: &Url, page: usize) -> String {
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| key != "page")
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let mut url = url.clone();
    url.query_pairs_mut()
        .clear()
        .extend_pairs(kept)
        .append_pair("page", &page.to_string());
    url.into()
}

fn parse_post(source: &str, base: &Url, post: &Value) -> Option<StoredMod> {
    let rendered = |name: &str| post.get(name).and_then(|part| json_text(part, &["rendered"]));
    let title = plain(&rendered("title")?);
    let link = json_text(post, &["link"]).and_then(|url| web_url(base, &url))?;
    if title.is_empty() {
        return None;
    }
    let mut own = StoredMod::new(ModKey::new(source, &json_text(post, &["id"])?), title);
    let content = rendered("content").unwrap_or_default();
    let page = Url::parse(&link).ok()?;
    let inside = html::parse_part(&page, &content);
    own.files = inside.files;
    own.screenshots = inside.pictures;
    own.description_html = describe(&content);
    let excerpt = rendered("excerpt").unwrap_or_default();
    let summary = plain(if excerpt.is_empty() { &content } else { &excerpt });
    let item = &mut own.item;
    item.summary = shorten(&summary, 240);
    item.version = split_version(&item.title).0;
    item.updated_at =
        json_text(post, &["modified_gmt", "modified", "date"]).and_then(|t| parse_day(&t));
    item.page_url = Some(link);

    let embedded = post.get("_embedded");
    let first = |name: &str| embedded?.get(name)?.get(0);
    item.author = first("author")
        .and_then(|author| json_text(author, &["name"]))
        .unwrap_or_default();
    own.thumbnail = first("wp:featuredmedia")
        .and_then(|media| json_text(media, &["source_url"]))
        .and_then(|url| web_url(base, &url));
    let groups = embedded
        .and_then(|all| all.get("wp:term"))
        .and_then(Value::as_array);
    for term in groups.into_iter().flatten().filter_map(Value::as_array).flatten() {
        let Some(name) = json_text(term, &["name"]).map(|name| plain(&name)) else {
            continue;
        };
        match json_text(term, &["taxonomy"]) {
            Some(kind) if kind.contains("tag") => item.tags.push(name),
            _ => item.categories.push(name),
        }
    }
    // A post without a file may have its buttons only on the page itself.
    own.has_page = own.files.is_empty();
    Some(own)
}

#[cfg(test)]
mod tests {
    use super::*;

    const POSTS: &str = r#"[{"id":7,"link":"https://example.com/camp/","modified_gmt":"2026-12-20T10:00:00",
      "title":{"rendered":"Beach Camp &#8211; v1.1"},"excerpt":{"rendered":"<p>A tent.</p>"},
      "content":{"rendered":"<p>A tent <a href=\"/files/camp-1.1.zip\">here</a></p><script>x</script><img src=\"/a.webp\" width=\"800\">"},
      "_embedded":{"author":[{"name":"Someone"}],"wp:featuredmedia":[{"source_url":"https://example.com/t.webp"}],
      "wp:term":[[{"taxonomy":"category","name":"Scripts &amp; more"}],[{"taxonomy":"post_tag","name":"tent"}]]}},
      {"id":8,"link":"https://example.com/news/","title":{"rendered":"News"},"content":{"rendered":"<p>Words</p>"}}]"#;

    fn page(query: &str, total_pages: Option<u32>) -> Page {
        Page {
            url: Url::parse(&format!("https://example.com/wp-json/wp/v2/posts{query}")).unwrap(),
            body: POSTS.into(),
            total_pages,
        }
    }

    #[test]
    fn posts_are_mods() {
        assert!(looks_like(POSTS));
        let list = parse("0123456789abcdef", &page("?per_page=2&_embed=1", Some(3))).unwrap();
        assert_eq!(
            list.next.as_deref(),
            Some("https://example.com/wp-json/wp/v2/posts?per_page=2&_embed=1&page=2")
        );
        let own = &list.mods[0];
        assert_eq!(own.item.title, "Beach Camp – v1.1");
        assert_eq!(own.item.version.as_deref(), Some("1.1"));
        assert_eq!(own.item.author, "Someone");
        assert_eq!(own.item.updated_at.as_deref(), Some("2026-12-20"));
        assert_eq!(own.item.summary, "A tent.");
        assert_eq!(own.item.categories, ["Scripts & more"]);
        assert_eq!(own.item.tags, ["tent"]);
        assert_eq!(own.thumbnail.as_deref(), Some("https://example.com/t.webp"));
        assert_eq!(own.screenshots, ["https://example.com/a.webp"]);
        assert_eq!(own.files[0].name, "camp-1.1.zip");
        assert!(!own.has_page);
        assert!(list.mods[1].has_page);
    }

    #[test]
    fn the_last_list_has_no_next() {
        let last = parse("0123456789abcdef", &page("?page=3&per_page=2", Some(3))).unwrap();
        assert!(last.next.is_none() && !last.complete);
        let only = parse("0123456789abcdef", &page("", None)).unwrap();
        assert!(only.next.is_none() && only.complete);
        assert_eq!(
            endpoint("https://example.com/?rest_route=/"),
            "https://example.com/?rest_route=/wp/v2/posts&per_page=50&_embed=1"
        );
    }
}
