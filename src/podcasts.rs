//! Podcast subscriptions (F12): RSS/Atom feed parsing by hand (no new dependency — the lockfile
//! only updates with a local cargo), episode playback via the player's `pod:` VOD slots.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::model::Station;
use crate::net;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeedSub {
    pub url: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PodcastProgress {
    pub url: String,
    pub position_secs: u64,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Episode {
    pub title: String,
    pub url: String,
    pub duration_secs: Option<u64>,
    pub published: String,
    pub feed_title: String,
}

impl Episode {
    /// Queue slot for the player: `pod:<url>` routes to the podcast session (SourceReader).
    pub fn to_station(&self) -> Station {
        Station {
            uuid: self.url.clone(),
            name: self.title.clone(),
            url: format!("pod:{}", self.url),
            homepage: self.url.clone(),
            tags: self.feed_title.clone(),
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Feed {
    pub title: String,
    pub episodes: Vec<Episode>,
}

pub fn valid_feed_url(url: &str) -> bool {
    let url = url.trim();
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    match rest {
        Some(rest) => !rest.is_empty() && url.len() <= 1_000 && !url.bytes().any(|b| b <= b' ' || b == 0x7f),
        None => false,
    }
}

fn decode_entities(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn clean_text(raw: &str) -> String {
    let mut text = raw.trim().to_owned();
    if let Some(inner) = text.strip_prefix("<![CDATA[").and_then(|t| t.strip_suffix("]]>")) {
        text = inner.to_owned();
    }
    decode_entities(text.trim()).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Inner contents of every `<tag>…</tag>` block (tag may carry attributes; colon names ok).
fn tag_blocks<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let after = &rest[start..];
        let boundary = after[open.len()..].chars().next();
        if !matches!(boundary, Some('>') | Some(' ') | Some('\t') | Some('\n') | Some('\r') | Some('/')) {
            rest = &after[open.len()..];
            continue;
        }
        let Some(gt) = after.find('>') else { break };
        if after[..gt].ends_with('/') {
            rest = &after[gt + 1..];
            continue;
        }
        let Some(end) = after[gt..].find(&close) else { break };
        out.push(&after[gt + 1..gt + end]);
        rest = &after[gt + end + close.len()..];
    }
    out
}

fn child_text(block: &str, tag: &str) -> String {
    tag_blocks(block, tag).first().map(|inner| clean_text(inner)).unwrap_or_default()
}

fn attr_in(segment: &str, attr: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("{attr}={quote}");
        if let Some(pos) = segment.find(&needle) {
            let tail = &segment[pos + needle.len()..];
            if let Some(end) = tail.find(quote) {
                return Some(decode_entities(&tail[..end]));
            }
        }
    }
    None
}

fn link_headers(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<link") {
        let after = &rest[start..];
        let Some(gt) = after.find('>') else { break };
        out.push(after[..gt].to_owned());
        rest = &after[gt + 1..];
    }
    out
}

/// `123`, `12:34`, or `1:02:03` (iTunes duration spellings) → seconds.
pub fn parse_duration_meta(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(secs) = text.parse::<u64>() {
        return Some(secs);
    }
    let mut total = 0u64;
    for part in text.split(':') {
        total = total.checked_mul(60)?.checked_add(part.trim().parse::<u64>().ok()?)?;
    }
    Some(total).filter(|t| *t > 0)
}

fn episode_from_rss(block: &str, feed_title: &str) -> Option<Episode> {
    let title = child_text(block, "title");
    let enclosure = tag_blocks(block, "enclosure").first().cloned().unwrap_or("");
    // Attributes live on the opening tag itself, which tag_blocks strips: rescan the block.
    let url = enclosure_url(block)?;
    let _ = enclosure;
    let duration = child_text(block, "itunes:duration");
    let duration_secs = if duration.is_empty() {
        parse_duration_meta(&child_text(block, "duration"))
    } else {
        parse_duration_meta(&duration)
    };
    let published = {
        let d = child_text(block, "pubDate");
        if d.is_empty() {
            child_text(block, "published")
        } else {
            d
        }
    };
    Some(Episode { title, url, duration_secs, published, feed_title: feed_title.to_owned() })
}

fn enclosure_url(block: &str) -> Option<String> {
    let start = block.find("<enclosure")?;
    let after = &block[start..];
    let gt = after.find('>')?;
    attr_in(&after[..gt], "url").filter(|u| !u.is_empty())
}

fn episode_from_atom(block: &str, feed_title: &str) -> Option<Episode> {
    let title = child_text(block, "title");
    let mut url = None;
    for header in link_headers(block) {
        let href = attr_in(&header, "href")?;
        let rel = attr_in(&header, "rel").unwrap_or_default();
        if rel.eq_ignore_ascii_case("enclosure") {
            url = Some(href);
            break;
        }
        if url.is_none() && rel.is_empty() {
            url = Some(href);
        }
    }
    let duration_secs = parse_duration_meta(&child_text(block, "itunes:duration"));
    let published = {
        let d = child_text(block, "published");
        if d.is_empty() {
            child_text(block, "updated")
        } else {
            d
        }
    };
    Some(Episode { title, url: url?, duration_secs, published, feed_title: feed_title.to_owned() })
}

/// Parse an RSS 2.0 or Atom feed into episodes (items without an enclosure/link are skipped).
pub fn parse_feed(xml: &str) -> Result<Feed, String> {
    let channel_title = tag_blocks(xml, "channel")
        .first()
        .map(|channel| child_text(channel, "title"))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| child_text(xml, "title"));
    let rss_items = tag_blocks(xml, "item");
    let (episodes, feed_title) = if rss_items.is_empty() {
        let entries = tag_blocks(xml, "entry");
        if entries.is_empty() {
            return Err("feed sem episódios".into());
        }
        (entries.iter().filter_map(|b| episode_from_atom(b, &channel_title)).collect(), channel_title)
    } else {
        (rss_items.iter().filter_map(|b| episode_from_rss(b, &channel_title)).collect(), channel_title)
    };
    Ok(Feed { title: feed_title, episodes })
}

/// Fetch and parse one subscription feed.
pub fn fetch_feed(url: &str) -> Result<Feed, String> {
    if !valid_feed_url(url) {
        return Err("URL de feed inválida".into());
    }
    let opts = net::Options {
        connect_timeout: Duration::from_secs(8),
        timeout: Duration::from_secs(25),
        max_body: 4_194_304,
        https_only: false,
        ..Default::default()
    };
    let response = net::get(url, &opts).map_err(|e| e.to_string())?;
    if response.status != 200 {
        return Err(format!("HTTP {}", response.status));
    }
    parse_feed(&String::from_utf8_lossy(&response.body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rss_fixture_with_cdata_and_enclosure() {
        let xml = r#"<?xml version="1.0"?><rss version="2.0" xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd">
        <channel><title>Meu Podcast</title><link>https://ex.example</link>
        <item><title><![CDATA[Ep. 1: Café &amp; Código]]></title><pubDate>Mon, 15 Dec 2025 10:00:00 GMT</pubDate>
        <itunes:duration>12:34</itunes:duration>
        <enclosure url="https://cdn.example/ep1.mp3" type="audio/mpeg" length="12345"/></item>
        <item><title>Sem áudio</title></item>
        <item><title>Ep. 2</title><itunes:duration>3723</itunes:duration>
        <enclosure url="https://cdn.example/ep2.m4a"/></item>
        </channel></rss>"#;
        let feed = parse_feed(xml).unwrap();
        assert_eq!(feed.title, "Meu Podcast");
        assert_eq!(feed.episodes.len(), 2);
        assert_eq!(feed.episodes[0].title, "Ep. 1: Café & Código");
        assert_eq!(feed.episodes[0].url, "https://cdn.example/ep1.mp3");
        assert_eq!(feed.episodes[0].duration_secs, Some(754));
        assert_eq!(feed.episodes[0].feed_title, "Meu Podcast");
        assert_eq!(feed.episodes[1].duration_secs, Some(3723));
        let station = feed.episodes[0].to_station();
        assert_eq!(station.url, "pod:https://cdn.example/ep1.mp3");
    }

    #[test]
    fn atom_fixture_with_enclosure_link() {
        let xml = r#"<feed xmlns="http://www.w3.org/2005/Atom"><title>Atom Cast</title>
        <entry><title>One</title><published>2025-12-01T10:00:00Z</published>
        <link rel="self" href="https://ex.example/feed"/><link rel="enclosure" href="https://cdn.example/one.ogg"/></entry>
        </feed>"#;
        let feed = parse_feed(xml).unwrap();
        assert_eq!(feed.title, "Atom Cast");
        assert_eq!(feed.episodes.len(), 1);
        assert_eq!(feed.episodes[0].url, "https://cdn.example/one.ogg");
        assert!(parse_feed("<html>nope</html>").is_err());
    }

    #[test]
    fn duration_and_url_rules() {
        assert_eq!(parse_duration_meta("90"), Some(90));
        assert_eq!(parse_duration_meta("1:02:03"), Some(3723));
        assert_eq!(parse_duration_meta(""), None);
        assert!(valid_feed_url("https://ex.example/feed.xml"));
        assert!(valid_feed_url("http://ex.example/feed"));
        assert!(!valid_feed_url("ftp://ex.example/feed"));
        assert!(!valid_feed_url("https://"));
        assert!(!valid_feed_url("https://ex ample.com/feed"));
    }
}
