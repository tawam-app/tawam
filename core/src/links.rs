//! Links opened on the other device ("Continue on desktop"): finding the link
//! in shared text, checking a received one, and whether to open it at once.
//! Received links are untrusted: a paired phone that's been stolen shouldn't
//! be able to open anything but a web page or an email draft, or open one
//! without the user seeing it unless they chose that. The phone also takes
//! numbers to call (`tel:`), which only fill in its dialer, and places
//! (`geo:`), which open in its map app; the desktop, having no map app to rely
//! on, opens a place on a web map. A video link can carry where it's up to.

use serde::{Deserialize, Serialize};
pub use url::Url;

/// Longest link sent or opened.
pub const MAX_LINK: usize = 8 * 1024;

/// Shared text longer than this is prose that happens to hold a link: it goes
/// to the clipboard instead.
pub const MAX_SHARED_TEXT: usize = 2 * 1024;

/// A link sent longer ago than this (it waited in the outbox) is asked about
/// even when links open by themselves: a browser tab popping up an hour later
/// is a surprise.
pub const FRESH_FOR_MS: i64 = 2 * 60 * 1000;

/// What to do with links from the other device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkPolicy {
    /// Show it, with a button to open it (the phone always does this: Android
    /// doesn't let a background app open the browser).
    #[default]
    Ask,
    /// Open it in the default app right away.
    Open,
    /// Ignore links.
    Off,
}

impl LinkPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Open => "open",
            Self::Off => "off",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ask" => Some(Self::Ask),
            "open" => Some(Self::Open),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// What to do with one received link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkAction {
    Open,
    Ask,
    Ignore,
}

/// The link if it's one we open: `http`/`https` with a host, or `mailto`, at
/// most [`MAX_LINK`] bytes.
pub fn check(link: &str) -> Option<Url> {
    if link.len() > MAX_LINK {
        return None;
    }
    let url = Url::parse(link.trim()).ok()?;
    match url.scheme() {
        "http" | "https" if url.host_str().is_some_and(|h| !h.is_empty()) => Some(url),
        "mailto" => Some(url),
        _ => None,
    }
}

/// Longest number to call, with its pauses.
pub const MAX_NUMBER: usize = 40;

/// A number to call as a `tel:` link, from `tel:…` or a number as people
/// write it ("+1 (555) 010-0199", "030 1234567"). Spaces, dashes, dots,
/// slashes and brackets go; a leading `+`, the digits, and `,` (pause) and
/// `;` (wait) for an extension stay. No `*` or `#`: those make service
/// codes, which some dialers run as soon as they're filled in.
pub fn call_link(text: &str) -> Option<Url> {
    let text = text.trim();
    let number = match text.get(..4) {
        Some(scheme) if scheme.eq_ignore_ascii_case("tel:") => &text[4..],
        _ => text,
    };
    // A browser's tel: link may come percent-encoded ("tel:+1%20555…").
    let number = number.replace("%20", " ");
    let mut out = String::new();
    for (i, c) in number.chars().enumerate() {
        match c {
            '+' if i == 0 => out.push(c),
            '0'..='9' | ',' | ';' => out.push(c),
            ' ' | '-' | '.' | '/' | '(' | ')' => {}
            _ => return None,
        }
    }
    let digits = out.chars().filter(char::is_ascii_digit).count();
    // Pauses go after the number, not before it.
    let starts_with_digit = out
        .trim_start_matches('+')
        .starts_with(|c: char| c.is_ascii_digit());
    if digits < 2 || out.len() > MAX_NUMBER || !starts_with_digit {
        return None;
    }
    Url::parse(&format!("tel:{out}")).ok()
}

/// A link the phone takes: one [`check`] passes, or a number to call
/// ([`call_link`]), which it shows to tap and fills in its dialer.
pub fn for_phone(link: &str) -> Option<Url> {
    check(link)
        .or_else(|| call_link(link))
        .or_else(|| geo_link(link))
}

/// A link the desktop takes: one [`check`] passes, or a place, as a web map.
pub fn for_desktop(link: &str) -> Option<Url> {
    check(link).or_else(|| geo_link(link).and_then(|geo| web_map(&geo)))
}

/// A place as a clean `geo:` link, from `geo:LAT,LON` with anything after it
/// (an altitude, `?q=`, `?z=`) left out: only the numbers cross devices.
pub fn geo_link(text: &str) -> Option<Url> {
    let text = text.trim();
    if text.len() > MAX_LINK || !text.get(..4)?.eq_ignore_ascii_case("geo:") {
        return None;
    }
    let (lat, lon) = coordinates(&text[4..])?;
    Url::parse(&format!("geo:{lat},{lon}")).ok()
}

/// Latitude and longitude from `LAT,LON[,ALT][;…][?…]`, if they're on Earth.
/// The numbers come back as written, so nothing is lost to rounding.
fn coordinates(text: &str) -> Option<(&str, &str)> {
    let end = text.find([';', '?']).unwrap_or(text.len());
    let mut parts = text[..end].split(',');
    let (lat, lon) = (parts.next()?, parts.next()?);
    let number = |s: &str| {
        let plain = !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_digit() || b == b'.' || b == b'-');
        plain.then(|| s.parse::<f64>().ok()).flatten()
    };
    let in_range = number(lat)?.abs() <= 90.0 && number(lon)?.abs() <= 180.0;
    in_range.then_some((lat, lon))
}

/// A `geo:` link on a web map.
fn web_map(geo: &Url) -> Option<Url> {
    let (lat, lon) = coordinates(geo.path())?;
    Url::parse(&format!(
        "https://www.openstreetmap.org/?mlat={lat}&mlon={lon}#map=15/{lat}/{lon}"
    ))
    .ok()
}

/// Shorter than this into a video, starting from the top is just as good.
const MIN_VIDEO_TIME_SECS: u64 = 5;

/// Which video a link is, for the sites whose links can say where to start:
/// the site and the video's ID.
fn video_id(url: &Url) -> Option<(&'static str, String)> {
    let host = url.host_str()?.trim_start_matches("www.");
    let first = url.path_segments()?.find(|s| !s.is_empty())?;
    let id = match host {
        "youtu.be" => ("youtube", first.to_string()),
        "youtube.com" | "m.youtube.com" | "music.youtube.com" => {
            let id = match first {
                "watch" => url
                    .query_pairs()
                    .find(|(key, _)| key == "v")
                    .map(|(_, value)| value.into_owned())?,
                "shorts" | "live" => url
                    .path_segments()?
                    .filter(|s| !s.is_empty())
                    .nth(1)?
                    .into(),
                _ => return None,
            };
            ("youtube", id)
        }
        "vimeo.com" if first.bytes().all(|b| b.is_ascii_digit()) => ("vimeo", first.to_string()),
        _ => return None,
    };
    (!id.1.is_empty()).then_some(id)
}

/// Whether a link is to a video [`at_video_time`] can start part-way.
pub fn is_video(url: &Url) -> bool {
    video_id(url).is_some()
}

/// Whether two links are to the same video.
pub fn same_video(a: &Url, b: &Url) -> bool {
    video_id(a).is_some_and(|id| video_id(b) == Some(id))
}

/// `url`, starting `secs` in, if it's a video that can. Any start it already
/// had goes: the time here is newer.
pub fn at_video_time(url: &Url, secs: u64) -> Url {
    let Some((site, _)) = video_id(url) else {
        return url.clone();
    };
    if secs < MIN_VIDEO_TIME_SECS {
        return url.clone();
    }
    let mut out = url.clone();
    if site == "vimeo" {
        out.set_fragment(Some(&format!("t={secs}s")));
        return out;
    }
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| key != "t" && key != "start")
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    out.query_pairs_mut()
        .clear()
        .extend_pairs(kept)
        .append_pair("t", &format!("{secs}s"));
    out
}

/// The one web link in shared text: all of it, or a single `http(s)` link
/// among a few words ("Look at this https://…", as many apps share). `None`
/// for anything else, which is shared as text.
pub fn link_in(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_SHARED_TEXT {
        return None;
    }
    if let Some(place) = geo_link(text) {
        return Some(place.into());
    }
    let mut found: Option<Url> = None;
    for word in text.split_whitespace() {
        let word = word
            .trim_start_matches(['(', '<', '[', '"', '\''])
            .trim_end_matches([')', '>', ']', '"', '\'', '.', ',', ';', ':', '!', '?']);
        if !(word.starts_with("http://") || word.starts_with("https://")) {
            continue;
        }
        let Some(url) = check(word) else { continue };
        match &found {
            Some(other) if *other != url => return None, // Two links: it's text.
            _ => found = Some(url),
        }
    }
    found.map(String::from)
}

/// Whether to open a received link sent at `sent_at_ms` (the sender's clock)
/// now, at `now_ms`.
pub fn action(policy: LinkPolicy, sent_at_ms: i64, now_ms: i64) -> LinkAction {
    match policy {
        LinkPolicy::Off => LinkAction::Ignore,
        LinkPolicy::Ask => LinkAction::Ask,
        // Clocks differ a little; a link "from the future" is fresh too.
        LinkPolicy::Open if now_ms - sent_at_ms <= FRESH_FOR_MS => LinkAction::Open,
        LinkPolicy::Open => LinkAction::Ask,
    }
}

/// Who a link leads to, for asking: the host as the browser will show it
/// (punycode, so look-alike letters don't pass for a real name), or the
/// address an email goes to.
pub fn label(url: &Url) -> String {
    match url.scheme() {
        "mailto" => format!("Email to {}", url.path()),
        "tel" => format!("Call {}", url.path()),
        _ => url.host_str().unwrap_or_default().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_and_mail_links_are_opened() {
        assert!(check("https://example.com/a?b=c#d").is_some());
        assert!(check("http://192.168.1.5:8080/").is_some());
        assert!(check("mailto:sam@example.com").is_some());
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "intent://scan/#Intent;scheme=zxing;end",
            "smb://server/share",
            "data:text/html,<b>hi</b>",
            "https://",
            "not a link",
            "",
        ] {
            assert_eq!(check(bad), None, "{bad}");
        }
        let long = format!("https://example.com/{}", "a".repeat(MAX_LINK));
        assert_eq!(check(&long), None);
    }

    #[test]
    fn numbers_become_tel_links() {
        let call = |s: &str| call_link(s).map(String::from);
        assert_eq!(
            call("+1 (555) 010-0199").as_deref(),
            Some("tel:+15550100199")
        );
        assert_eq!(call("030 / 123.45-67").as_deref(), Some("tel:0301234567"));
        assert_eq!(
            call("tel:+44%2020%207946%200958").as_deref(),
            Some("tel:+442079460958")
        );
        assert_eq!(call("TEL:112").as_deref(), Some("tel:112"));
        assert_eq!(
            call("0301234567,,42").as_deref(),
            Some("tel:0301234567,,42")
        );
        assert_eq!(call("0301234567;42").as_deref(), Some("tel:0301234567;42"));
        for bad in [
            "*#06#",
            "tel:*21*0301234567#",
            "0301234567#",
            "1+2",
            "+",
            "7",
            ",123",
            "call me",
            "https://example.com",
            "",
        ] {
            assert_eq!(call(bad), None, "{bad}");
        }
        assert_eq!(call(&"1".repeat(MAX_NUMBER + 1)), None);
    }

    #[test]
    fn the_phone_takes_numbers_too() {
        assert!(for_phone("https://example.com").is_some());
        assert_eq!(
            for_phone("tel:+15550100199").map(String::from).as_deref(),
            Some("tel:+15550100199")
        );
        assert_eq!(check("tel:+15550100199"), None, "the desktop doesn't call");
        assert_eq!(for_phone("javascript:alert(1)"), None);
        assert_eq!(label(&for_phone("+1 555 0100").unwrap()), "Call +15550100");
    }

    #[test]
    fn finds_the_link_in_shared_text() {
        assert_eq!(
            link_in("https://example.com/page").as_deref(),
            Some("https://example.com/page")
        );
        assert_eq!(
            link_in("  Look at this: https://youtu.be/abc?t=4.  ").as_deref(),
            Some("https://youtu.be/abc?t=4")
        );
        assert_eq!(
            link_in("(https://example.com/x)").as_deref(),
            Some("https://example.com/x")
        );
        // The same link twice (title and link both hold it) is still one link.
        assert_eq!(
            link_in("https://example.com/ https://example.com/").as_deref(),
            Some("https://example.com/")
        );
    }

    #[test]
    fn other_text_stays_text() {
        assert_eq!(link_in("just some words"), None);
        assert_eq!(link_in("a https://a.example and https://b.example"), None);
        assert_eq!(link_in("mailto:sam@example.com"), None);
        assert_eq!(link_in("javascript:alert(1)"), None);
        let essay = format!("{} https://example.com", "word ".repeat(500));
        assert_eq!(link_in(&essay), None);
    }

    #[test]
    fn open_right_away_only_while_fresh() {
        let now = 1_000_000_000;
        assert_eq!(action(LinkPolicy::Open, now - 1000, now), LinkAction::Open);
        assert_eq!(action(LinkPolicy::Open, now + 5000, now), LinkAction::Open);
        assert_eq!(
            action(LinkPolicy::Open, now - FRESH_FOR_MS - 1, now),
            LinkAction::Ask
        );
        assert_eq!(action(LinkPolicy::Ask, now, now), LinkAction::Ask);
        assert_eq!(action(LinkPolicy::Off, now, now), LinkAction::Ignore);
    }

    #[test]
    fn labels_show_where_it_goes() {
        let url = check("https://xn--pple-43d.com/login").unwrap();
        assert_eq!(label(&url), "xn--pple-43d.com");
        let url = check("https://аpple.com/login").unwrap();
        assert_eq!(
            label(&url),
            "xn--pple-43d.com",
            "look-alike letters show as punycode"
        );
        let url = check("mailto:sam@example.com").unwrap();
        assert_eq!(label(&url), "Email to sam@example.com");
    }

    #[test]
    fn policy_round_trips() {
        for p in [LinkPolicy::Ask, LinkPolicy::Open, LinkPolicy::Off] {
            assert_eq!(LinkPolicy::parse(p.as_str()), Some(p));
        }
        assert_eq!(LinkPolicy::parse("always"), None);
    }

    #[test]
    fn places_are_only_numbers() {
        let clean = |t| geo_link(t).map(String::from);
        assert_eq!(
            clean("geo:30.0444,31.2357").as_deref(),
            Some("geo:30.0444,31.2357")
        );
        assert_eq!(
            clean(" GEO:-33.9,18.4,12?z=15 ").as_deref(),
            Some("geo:-33.9,18.4")
        );
        assert_eq!(clean("geo:30,31?q=rm%20-rf").as_deref(), Some("geo:30,31"));
        assert_eq!(clean("geo:0,0;u=35").as_deref(), Some("geo:0,0"));
        for bad in [
            "geo:",
            "geo:30",
            "geo:91,0",
            "geo:0,181",
            "geo:abc,def",
            "geo:1e2,3",
            "geo:inf,0",
            "geo:NaN,0",
            "geo:,",
            "http:1,2",
        ] {
            assert_eq!(clean(bad), None, "{bad}");
        }
    }

    #[test]
    fn each_side_opens_places_its_own_way() {
        assert_eq!(
            for_phone("geo:30.04,31.23?q=x")
                .map(String::from)
                .as_deref(),
            Some("geo:30.04,31.23")
        );
        assert_eq!(
            for_desktop("geo:30.04,31.23").map(String::from).as_deref(),
            Some("https://www.openstreetmap.org/?mlat=30.04&mlon=31.23#map=15/30.04/31.23")
        );
        assert_eq!(for_desktop("tel:+15550100"), None);
        assert_eq!(for_desktop("file:///etc/passwd"), None);
    }

    #[test]
    fn shared_places_are_links() {
        assert_eq!(
            link_in("geo:30.04,31.23").as_deref(),
            Some("geo:30.04,31.23")
        );
    }

    #[test]
    fn videos_start_where_they_were() {
        let at = |link: &str, secs| String::from(at_video_time(&Url::parse(link).unwrap(), secs));
        assert_eq!(
            at("https://www.youtube.com/watch?v=abc&list=L", 90),
            "https://www.youtube.com/watch?v=abc&list=L&t=90s"
        );
        assert_eq!(
            at("https://www.youtube.com/watch?v=abc&t=10s", 90),
            "https://www.youtube.com/watch?v=abc&t=90s"
        );
        assert_eq!(
            at("https://youtu.be/abc?si=x", 90),
            "https://youtu.be/abc?si=x&t=90s"
        );
        assert_eq!(
            at("https://youtube.com/shorts/abc", 90),
            "https://youtube.com/shorts/abc?t=90s"
        );
        assert_eq!(
            at("https://vimeo.com/123", 90),
            "https://vimeo.com/123#t=90s"
        );
    }

    #[test]
    fn other_links_keep_their_shape() {
        let at = |link: &str, secs| String::from(at_video_time(&Url::parse(link).unwrap(), secs));
        assert_eq!(
            at("https://example.com/watch?v=abc", 90),
            "https://example.com/watch?v=abc"
        );
        assert_eq!(
            at("https://youtube.com/feed/library", 90),
            "https://youtube.com/feed/library"
        );
        assert_eq!(
            at("https://vimeo.com/channels", 90),
            "https://vimeo.com/channels"
        );
        // Just started: nothing to keep.
        assert_eq!(at("https://youtu.be/abc", 3), "https://youtu.be/abc");
    }

    #[test]
    fn same_video_ignores_the_way_its_written() {
        let url = |link: &str| Url::parse(link).unwrap();
        assert!(same_video(
            &url("https://www.youtube.com/watch?v=abc&t=5"),
            &url("https://youtu.be/abc?si=x")
        ));
        assert!(!same_video(
            &url("https://youtu.be/abc"),
            &url("https://youtu.be/xyz")
        ));
        assert!(!same_video(
            &url("https://example.com/"),
            &url("https://example.com/")
        ));
    }
}
