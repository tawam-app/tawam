//! Links opened on the other device ("Continue on desktop"): finding the link
//! in shared text, checking a received one, and whether to open it at once.
//! Received links are untrusted: a paired phone that's been stolen shouldn't
//! be able to open anything but a web page or an email draft, or open one
//! without the user seeing it unless they chose that. The phone also takes
//! numbers to call (`tel:`), which only fill in its dialer.

use serde::{Deserialize, Serialize};
use url::Url;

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
    check(link).or_else(|| call_link(link))
}

/// The one web link in shared text: all of it, or a single `http(s)` link
/// among a few words ("Look at this https://…", as many apps share). `None`
/// for anything else, which is shared as text.
pub fn link_in(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_SHARED_TEXT {
        return None;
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
}
