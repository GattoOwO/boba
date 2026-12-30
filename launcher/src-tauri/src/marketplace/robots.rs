//! robots.txt, as RFC 9309 has it: what a site lets programs read.

use std::time::Duration;

use reqwest::Url;

/// The name to look for, in lower case. Without rules for it, those for all
/// programs (`*`) count.
const NAME: &str = "tequilalauncher";

#[derive(Debug, Default, PartialEq)]
pub struct Robots {
    rules: Vec<Rule>,
    pause: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq)]
struct Rule {
    allow: bool,
    path: String,
}

#[derive(Default)]
struct Group {
    names: Vec<String>,
    rules: Vec<Rule>,
    pause: Option<Duration>,
}

impl Robots {
    pub fn parse(text: &str) -> Self {
        let mut groups: Vec<Group> = Vec::new();
        // Names that follow each other share the rules after them.
        let mut naming = false;
        for line in text.trim_start_matches('\u{feff}').lines() {
            let line = line.split('#').next().unwrap_or_default();
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match key.trim().to_ascii_lowercase().as_str() {
                "user-agent" => {
                    if !naming {
                        groups.push(Group::default());
                    }
                    naming = true;
                    if let Some(group) = groups.last_mut() {
                        group.names.push(value.to_ascii_lowercase());
                    }
                }
                kind @ ("allow" | "disallow") => {
                    naming = false;
                    // (An empty Disallow forbids nothing.)
                    if let Some(group) = groups.last_mut()
                        && !value.is_empty()
                    {
                        group.rules.push(Rule {
                            allow: kind == "allow",
                            path: value.to_owned(),
                        });
                    }
                }
                "crawl-delay" => {
                    naming = false;
                    let seconds: Option<f64> = value.parse().ok();
                    if let Some(group) = groups.last_mut() {
                        group.pause = seconds
                            .filter(|time| (0.0..=3600.0).contains(time))
                            .map(Duration::from_secs_f64);
                    }
                }
                _ => {}
            }
        }
        let own = groups
            .iter()
            .any(|group| group.names.iter().any(|name| name == NAME));
        let wanted = if own { NAME } else { "*" };
        let mut robots = Robots::default();
        for group in groups {
            if group.names.iter().any(|name| name == wanted) {
                robots.rules.extend(group.rules);
                robots.pause = robots.pause.max(group.pause);
            }
        }
        robots
    }

    /// The longest rule that fits counts, and of two as long the one that allows.
    pub fn allows(&self, url: &Url) -> bool {
        let mut path = url.path().to_owned();
        if let Some(query) = url.query() {
            path.push('?');
            path.push_str(query);
        }
        self.rules
            .iter()
            .filter(|rule| fits(&rule.path, &path))
            .max_by_key(|rule| (rule.path.len(), rule.allow))
            .is_none_or(|rule| rule.allow)
    }

    pub fn pause(&self) -> Option<Duration> {
        self.pause
    }
}

/// `*` is any text, and `$` at the end is the end; else the start has to fit.
fn fits(rule: &str, path: &str) -> bool {
    let (rule, whole) = match rule.strip_suffix('$') {
        Some(rule) => (rule, true),
        None => (rule, false),
    };
    let mut parts = rule.split('*');
    let Some(mut rest) = path.strip_prefix(parts.next().unwrap_or_default()) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    for (at, part) in parts.iter().enumerate() {
        if whole && at + 1 == parts.len() {
            return rest.ends_with(part);
        }
        match rest.find(part) {
            Some(found) => rest = &rest[found + part.len()..],
            None => return false,
        }
    }
    !whole || rest.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allows(robots: &str, path: &str) -> bool {
        let url = Url::parse(&format!("https://example.com{path}")).unwrap();
        Robots::parse(robots).allows(&url)
    }

    #[test]
    fn the_rules_for_all_programs_count() {
        let text = "User-agent: Other\nDisallow: /\n\nUser-agent: *\nDisallow: /private/ # no\nAllow: /private/mods\nDisallow: /*.php$\nDisallow: /index.php?do=file\nCrawl-delay: 2\n";
        assert!(allows(text, "/"));
        assert!(allows(text, "/mods/"));
        assert!(!allows(text, "/private/"));
        assert!(!allows(text, "/private/a"));
        assert!(allows(text, "/private/mods/1"));
        assert!(!allows(text, "/a/b.php"));
        assert!(allows(text, "/a/b.php?x=1"));
        assert!(!allows(text, "/index.php?do=file&id=1"));
        assert_eq!(Robots::parse(text).pause(), Some(Duration::from_secs(2)));
    }

    #[test]
    fn rules_for_this_launcher_come_first() {
        let text = "User-agent: *\nAllow: /\n\nUser-agent: SomeBot\nUser-agent: TequilaLauncher\nDisallow: /\n";
        assert!(!allows(text, "/mods/"));
        let text = "User-agent: *\nDisallow: /\n\nUser-agent: tequilalauncher\nDisallow:\n";
        assert!(allows(text, "/mods/"));
    }

    #[test]
    fn no_rules_allow_everything() {
        assert!(allows("", "/a"));
        assert!(allows("<html>not found</html>", "/a"));
        assert!(allows("User-agent: *\nDisallow:\n", "/a"));
        assert!(!allows("\u{feff}User-Agent: *\r\nDisallow: /\r\n", "/a"));
        assert!(allows("User-agent: *\nDisallow: /a\nAllow: /a\n", "/a"));
        assert!(!allows("User-agent: *\nDisallow: /*/download/\n", "/en/download/1"));
    }
}
