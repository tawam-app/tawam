//! Notification forwarding rules shared by phone and desktop (docs/protocol.md,
//! "Notifications"): size limits, what the phone sends and when, and the list
//! of apps the user can turn off one by one. Reading and showing the actual
//! notifications is platform code.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::fsutil;
use crate::protocol::{Body, v1};

pub const MAX_KEY: usize = 512;
pub const MAX_APP_NAME: usize = 128;
pub const MAX_TITLE: usize = 1024;
pub const MAX_TEXT: usize = 4096;
pub const MAX_ACTIONS: usize = 3;
pub const MAX_ACTION_ID: usize = 64;
pub const MAX_ACTION_TITLE: usize = 64;
pub const MAX_ICON: usize = 32 * 1024;
pub const MAX_REPLY: usize = 4096;

/// A notification posted while disconnected is sent on reconnect only if
/// it's this fresh (and still on the phone).
pub const RESEND_WITHIN: Duration = Duration::from_secs(60 * 60);

/// Most notifications tracked at once; past this the oldest is forgotten.
const MAX_TRACKED: usize = 200;

/// Brings a received (or about to be sent) notification within the limits:
/// long texts are cut, extra buttons and oversized icons dropped. False if
/// it's unusable (no key, or one too long).
pub fn clamp(n: &mut v1::NotificationPosted) -> bool {
    if n.key.is_empty() || n.key.len() > MAX_KEY {
        return false;
    }
    truncate(&mut n.app_package, MAX_APP_NAME);
    truncate(&mut n.app_name, MAX_APP_NAME);
    truncate(&mut n.title, MAX_TITLE);
    truncate(&mut n.text, MAX_TEXT);
    n.actions
        .retain(|a| !a.id.is_empty() && a.id.len() <= MAX_ACTION_ID && !a.title.is_empty());
    n.actions.truncate(MAX_ACTIONS);
    for a in &mut n.actions {
        truncate(&mut a.title, MAX_ACTION_TITLE);
    }
    if n.reply_action_id.len() > MAX_ACTION_ID {
        n.reply_action_id.clear();
    }
    if n.app_icon.len() > MAX_ICON {
        n.app_icon.clear();
    }
    true
}

/// Cuts `s` to at most `max` bytes, on a character boundary, marking the cut.
pub fn truncate(s: &mut String, max: usize) {
    if s.len() <= max {
        return;
    }
    let mut end = max.saturating_sub('…'.len_utf8());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    s.push('…');
}

/// The app an Android notification key belongs to: keys look like
/// `0|com.example.app|12|tag|10123`.
pub fn package_of_key(key: &str) -> Option<&str> {
    key.split('|').nth(1).filter(|p| !p.is_empty())
}

/// Whether `package` looks like an Android package name, so it's safe to use
/// in a file name.
pub fn valid_package(package: &str) -> bool {
    !package.is_empty()
        && package.len() <= MAX_APP_NAME
        && !package.starts_with('.')
        && package
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_')
}

/// Password managers, authenticators, banks and wallets known by package.
/// Best effort: [`sensitive_app`] also goes by words in the package name.
const SENSITIVE_APPS: &[&str] = &[
    // Password managers and authenticators
    "com.x8bit.bitwarden",
    "com.agilebits.onepassword",
    "com.lastpass.lpandroid",
    "com.dashlane",
    "com.callpod.android_apps.keeper",
    "proton.android.pass",
    "com.google.android.apps.authenticator2",
    "com.azure.authenticator",
    "com.authy.authy",
    "com.beemdevelopment.aegis",
    "org.fedorahosted.freeotp",
    "org.liberty.android.freeotpplus",
    "com.yubico.yubioath",
    // Payments and wallets
    "com.google.android.apps.walletnfcrel",
    "com.samsung.android.spay",
    "com.paypal.android.p2pmobile",
    "com.venmo",
    "com.squareup.cash",
    "com.revolut.revolut",
    "com.transferwise.android",
    "de.number26.android",
    "co.uk.getmondo",
    "com.starlingbank.android",
    "com.coinbase.android",
    "com.binance.dev",
    // Banks whose package names don't say so
    "com.chase.sig.android",
    "com.wf.wellsfargomobile",
    "com.infonow.bofa",
    "com.citi.citimobile",
    "com.konylabs.capitalone",
    "com.usaa.mobile.android.usaa",
    "com.americanexpress.android.acctsvcs.us",
    "com.discoverfinancial.mobile",
    "com.barclays.android.barclaysmobilebanking",
    "uk.co.hsbc.hsbcukmobilebanking",
    "com.grppl.android.shell.CMBlloydsTSB73",
    "com.ing.mobile",
    "nl.rabomobiel",
    "com.db.pwcc.dbmobile",
];

/// Words in a package name that mark a password manager, authenticator, bank
/// or wallet.
const SENSITIVE_WORDS: &[&str] = &[
    "bank",
    "password",
    "passwd",
    "authenticator",
    "keepass",
    "wallet",
    "vault",
];

/// Like [`SENSITIVE_WORDS`], but only as a whole part of the name.
const SENSITIVE_PARTS: &[&str] = &["otp", "totp", "2fa", "mfa"];

/// Whether `package` is an app whose notifications may show passwords, codes
/// or money matters. Its notifications stay on the phone until the user turns
/// the app on.
pub fn sensitive_app(package: &str) -> bool {
    if SENSITIVE_APPS.contains(&package) {
        return true;
    }
    let package = package.to_ascii_lowercase();
    package.split(['.', '_']).any(|part| {
        SENSITIVE_PARTS.contains(&part) || SENSITIVE_WORDS.iter().any(|w| part.contains(w))
    })
}

/// Words near a one-time code, in a few languages.
const CODE_WORDS: &[&str] = &[
    "code",
    "otp",
    "one-time",
    "one time",
    "verification",
    "verify",
    "passcode",
    "password",
    "pin",
    "2fa",
    "login",
    "log in",
    "sign in",
    "sign-in",
    "security",
    "authenticat",
    "código",
    "codice",
    "kod",
    "رمز",
    "كود",
    "验证码",
];

/// Whether a notification looks like it carries a one-time code: a run of 4–8
/// digits (maybe split once by a space or dash, like "123 456") next to a word
/// like "code" or "verification".
pub fn looks_like_code(title: &str, text: &str) -> bool {
    let all = format!("{title}\n{text}").to_lowercase();
    has_code_digits(&all) && CODE_WORDS.iter().any(|w| has_word(&all, w))
}

/// Whether a notification looks like it carries a one-time code, in what it
/// says or on a button: a button counts only if it has the digits itself,
/// like "Copy 482913" under "Your verification code is ready".
pub fn shows_code(n: &v1::NotificationPosted) -> bool {
    looks_like_code(&n.title, &n.text)
        || n.actions.iter().any(|a| {
            has_code_digits(&a.title)
                && looks_like_code(&n.title, &format!("{}\n{}", n.text, a.title))
        })
}

/// Whether `word` starts a word in `s` ("code" in "codes", not in "barcode").
fn has_word(s: &str, word: &str) -> bool {
    s.match_indices(word).any(|(i, _)| {
        !s[..i]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
    })
}

fn has_code_digits(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() || (i > 0 && chars[i - 1].is_alphanumeric()) {
            i += 1;
            continue;
        }
        // Up to two groups of digits split by one space or dash.
        let mut digits = 0;
        let mut j = i;
        let mut groups = 1;
        loop {
            while j < chars.len() && chars[j].is_ascii_digit() {
                digits += 1;
                j += 1;
            }
            let split = j + 1 < chars.len()
                && groups == 1
                && (chars[j] == ' ' || chars[j] == '-')
                && chars[j + 1].is_ascii_digit();
            if !split {
                break;
            }
            groups += 1;
            j += 1;
        }
        let ends_clean = j == chars.len() || !chars[j].is_alphanumeric();
        if ends_clean && (4..=8).contains(&digits) {
            return true;
        }
        i = j.max(i + 1);
    }
    false
}

/// Replaces what a notification says with a note that it's hidden, keeping
/// its app. The desktop shows the app's name as the title. Its buttons and
/// reply go too: the desktop can't act on it ([`command_allowed`]).
pub fn hide_contents(n: &mut v1::NotificationPosted) {
    n.title.clear();
    n.text = HIDDEN_TEXT.into();
    n.actions.clear();
    n.reply_action_id.clear();
}

/// What a hidden notification says on the desktop.
pub const HIDDEN_TEXT: &str = "Contents hidden: it may contain a code. See your phone.";

/// What the desktop asks the phone to do with one of its notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command<'a> {
    Dismiss,
    /// Press the button with this id.
    Button(&'a str),
    /// Reply through the action with this id.
    Reply(&'a str),
}

/// Whether the desktop may do `command` with `n`, a notification on the phone
/// now, as the phone would send it (`hide_codes` is the user's setting): only
/// with one that would go with its contents shown, and only through a button
/// or reply it would go with. One hidden for a code takes no command at all.
pub fn command_allowed(mut n: v1::NotificationPosted, hide_codes: bool, command: Command) -> bool {
    if (hide_codes && shows_code(&n)) || !clamp(&mut n) {
        return false;
    }
    match command {
        Command::Dismiss => true,
        Command::Button(id) => n.actions.iter().any(|a| a.id == id),
        Command::Reply(id) => !id.is_empty() && n.reply_action_id == id,
    }
}

/// The phone's side: which notifications the desktop has, and what to send.
#[derive(Default)]
pub struct Forwarder {
    /// Key → hash of the content the desktop shows for it.
    sent: HashMap<String, u64>,
    /// Posted while disconnected: sent on reconnect if still fresh.
    unsent: HashMap<String, (v1::NotificationPosted, Instant)>,
    /// Removed while disconnected, after the desktop got them.
    unsent_removals: HashSet<String>,
    /// Apps whose icon went out on this connection.
    icons_sent: HashSet<String>,
}

impl Forwarder {
    /// A notification was posted or updated on the phone (already allowed by
    /// the user's settings). Returns the message to send now if `connected`;
    /// otherwise it's kept for [`Self::on_connect`]. An update that changes
    /// nothing the desktop shows gives `None`.
    pub fn posted(&mut self, mut n: v1::NotificationPosted, connected: bool) -> Option<Body> {
        if !clamp(&mut n) {
            return None;
        }
        if self.sent.get(&n.key) == Some(&content_hash(&n)) {
            return None;
        }
        self.unsent_removals.remove(&n.key);
        if !connected {
            if self.unsent.len() >= MAX_TRACKED && !self.unsent.contains_key(&n.key) {
                let oldest = self
                    .unsent
                    .iter()
                    .min_by_key(|(_, (_, at))| *at)
                    .map(|(k, _)| k.clone());
                if let Some(oldest) = oldest {
                    self.unsent.remove(&oldest);
                }
            }
            self.unsent.insert(n.key.clone(), (n, Instant::now()));
            return None;
        }
        self.unsent.remove(&n.key);
        Some(self.send(n))
    }

    /// A notification left the phone. Returns the removal to send if the
    /// desktop has it and we're `connected`; otherwise it's sent on reconnect.
    pub fn removed(&mut self, key: &str, connected: bool) -> Option<Body> {
        self.unsent.remove(key);
        self.sent.remove(key)?;
        if connected {
            Some(removed(key))
        } else {
            self.unsent_removals.insert(key.to_string());
            None
        }
    }

    /// The desktop dismissed it: forget it, so its removal here isn't sent back.
    pub fn forget(&mut self, key: &str) {
        self.sent.remove(key);
        self.unsent.remove(key);
        self.unsent_removals.remove(key);
    }

    /// Just connected: removals made while away, then notifications posted
    /// while away that are still fresh, oldest first.
    pub fn on_connect(&mut self) -> Vec<Body> {
        let mut out: Vec<Body> = self.unsent_removals.drain().map(|k| removed(&k)).collect();
        let mut fresh: Vec<_> = self
            .unsent
            .drain()
            .filter(|(_, (_, at))| at.elapsed() < RESEND_WITHIN)
            .map(|(_, v)| v)
            .collect();
        fresh.sort_by_key(|(_, at)| *at);
        for (n, _) in fresh {
            out.push(self.send(n));
        }
        out
    }

    /// The connection is gone: the next one starts without icons.
    pub fn on_disconnect(&mut self) {
        self.icons_sent.clear();
    }

    fn send(&mut self, mut n: v1::NotificationPosted) -> Body {
        if self.sent.len() >= MAX_TRACKED
            && !self.sent.contains_key(&n.key)
            && let Some(any) = self.sent.keys().next().cloned()
        {
            self.sent.remove(&any);
        }
        self.sent.insert(n.key.clone(), content_hash(&n));
        if n.app_icon.is_empty() || !self.icons_sent.insert(n.app_package.clone()) {
            n.app_icon.clear();
        }
        Body::NotificationPosted(Box::new(n))
    }
}

/// What the desktop shows: everything but the icon and the time.
fn content_hash(n: &v1::NotificationPosted) -> u64 {
    let mut h = DefaultHasher::new();
    (&n.app_name, &n.title, &n.text, &n.reply_action_id, n.silent).hash(&mut h);
    for a in &n.actions {
        (&a.id, &a.title).hash(&mut h);
    }
    h.finish()
}

fn removed(key: &str) -> Body {
    Body::NotificationRemoved(v1::NotificationRemoved {
        key: key.to_string(),
    })
}

/// Apps that have posted notifications on this phone (package → name), for
/// the per-app switches. Kept in a small JSON file.
pub struct AppList {
    path: PathBuf,
    apps: BTreeMap<String, String>,
}

impl AppList {
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let apps = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Stored>(&bytes).ok())
            .map(|s| s.apps)
            .unwrap_or_default();
        Self { path, apps }
    }

    /// Records that `package` posted something; saved if it's new or renamed.
    pub fn saw(&mut self, package: &str, name: &str) {
        if !valid_package(package) || self.apps.get(package).is_some_and(|n| n == name) {
            return;
        }
        if self.apps.len() >= 1000 && !self.apps.contains_key(package) {
            return;
        }
        self.apps.insert(package.to_string(), name.to_string());
        let stored = Stored {
            apps: self.apps.clone(),
        };
        // Losing this only means an app shows up again with its next notification.
        let _ = fsutil::write_private(
            &self.path,
            &serde_json::to_vec(&stored).expect("app list serializes"),
        );
    }

    /// Package → name, sorted by package.
    pub fn apps(&self) -> &BTreeMap<String, String> {
        &self.apps
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    apps: BTreeMap<String, String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(key: &str, title: &str) -> v1::NotificationPosted {
        v1::NotificationPosted {
            key: key.into(),
            app_package: "com.example.chat".into(),
            app_name: "Chat".into(),
            title: title.into(),
            text: "hello".into(),
            app_icon: vec![1, 2, 3],
            ..Default::default()
        }
    }

    fn posted(body: Option<Body>) -> Option<v1::NotificationPosted> {
        match body {
            Some(Body::NotificationPosted(n)) => Some(*n),
            _ => None,
        }
    }

    #[test]
    fn clamps_to_the_limits() {
        let mut n = note("k", &"é".repeat(MAX_TITLE));
        n.actions = (0..5)
            .map(|i| v1::NotificationButton {
                id: i.to_string(),
                title: "Mark as read".into(),
            })
            .collect();
        n.app_icon = vec![0; MAX_ICON + 1];
        assert!(clamp(&mut n));
        assert!(n.title.len() <= MAX_TITLE && n.title.ends_with('…'));
        assert_eq!(n.actions.len(), MAX_ACTIONS);
        assert!(n.app_icon.is_empty());
        assert!(!clamp(&mut note("", "t")));
        assert!(!clamp(&mut note(&"k".repeat(MAX_KEY + 1), "t")));
    }

    #[test]
    fn sends_new_content_once_and_icons_once_per_connection() {
        let mut f = Forwarder::default();
        let first = posted(f.posted(note("a", "one"), true)).unwrap();
        assert_eq!(first.app_icon, [1, 2, 3]);
        assert_eq!(f.posted(note("a", "one"), true), None, "same content");
        let update = posted(f.posted(note("a", "two"), true)).unwrap();
        assert!(update.app_icon.is_empty(), "icon already sent");
        f.on_disconnect();
        let again = posted(f.posted(note("b", "three"), true)).unwrap();
        assert_eq!(again.app_icon, [1, 2, 3], "new connection");
    }

    #[test]
    fn removal_only_for_what_the_desktop_has() {
        let mut f = Forwarder::default();
        assert_eq!(f.removed("a", true), None);
        f.posted(note("a", "one"), true);
        assert!(matches!(
            f.removed("a", true),
            Some(Body::NotificationRemoved(r)) if r.key == "a"
        ));
        assert_eq!(f.removed("a", true), None);

        f.posted(note("b", "two"), true);
        f.forget("b");
        assert_eq!(f.removed("b", true), None, "dismissed on the desktop");
    }

    #[test]
    fn catches_up_on_reconnect() {
        let mut f = Forwarder::default();
        f.posted(note("shown", "one"), true);
        f.on_disconnect();
        assert_eq!(f.posted(note("away", "two"), false), None);
        assert_eq!(f.posted(note("gone", "three"), false), None);
        assert_eq!(f.removed("gone", false), None, "never reached the desktop");
        assert_eq!(f.removed("shown", false), None);
        let out = f.on_connect();
        assert_eq!(out.len(), 2);
        assert!(matches!(&out[0], Body::NotificationRemoved(r) if r.key == "shown"));
        assert!(matches!(&out[1], Body::NotificationPosted(n) if n.key == "away"));
        assert!(f.on_connect().is_empty());
    }

    #[test]
    fn stale_ones_are_not_resent() {
        let mut f = Forwarder::default();
        f.posted(note("old", "one"), false);
        f.unsent.get_mut("old").unwrap().1 = Instant::now().checked_sub(RESEND_WITHIN).unwrap();
        assert!(f.on_connect().is_empty());
    }

    #[test]
    fn package_from_android_keys() {
        assert_eq!(
            package_of_key("0|com.whatsapp|1|null|10123"),
            Some("com.whatsapp")
        );
        assert_eq!(package_of_key("nonsense"), None);
        assert!(valid_package("com.example.app_2"));
        assert!(!valid_package("../etc"));
        assert!(!valid_package(""));
    }

    #[test]
    fn sensitive_apps() {
        assert!(sensitive_app("com.x8bit.bitwarden"));
        assert!(sensitive_app("com.chase.sig.android"));
        assert!(sensitive_app("com.example.mybank"));
        assert!(sensitive_app("org.example.PasswordStore"));
        assert!(!sensitive_app("com.whatsapp"));
        assert!(!sensitive_app("com.spotify.music"));
        assert!(sensitive_app("com.example.otp"));
        assert!(
            !sensitive_app("com.hotpot.recipes"),
            "short words match whole parts"
        );
    }

    #[test]
    fn one_time_codes() {
        assert!(looks_like_code("", "Your verification code is 482913"));
        assert!(looks_like_code("Bank", "Use 482 913 to sign in"));
        assert!(looks_like_code("G-482913 is your Google code", ""));
        assert!(looks_like_code("", "رمز التحقق 4829"));
        assert!(!looks_like_code("Sam", "See you at 10:30"), "no code word");
        assert!(
            !looks_like_code("", "Your code review has 3 comments"),
            "too short"
        );
        assert!(!looks_like_code("", "Order code 1234567890123"), "too long");
        assert!(
            !looks_like_code("", "Promo code SAVE2024X"),
            "part of a word"
        );
        assert!(
            !looks_like_code("", "Barcode 48291337 scanned"),
            "not the word code"
        );
        let mut n = note("k", "123456 is your code");
        n.reply_action_id = "1".into();
        hide_contents(&mut n);
        assert_eq!((n.title.as_str(), n.text.as_str()), ("", HIDDEN_TEXT));
        assert!(n.reply_action_id.is_empty());
    }

    #[test]
    fn codes_on_buttons() {
        let with_buttons = |text: &str, titles: &[&str]| v1::NotificationPosted {
            text: text.into(),
            actions: titles
                .iter()
                .enumerate()
                .map(|(i, t)| v1::NotificationButton {
                    id: i.to_string(),
                    title: (*t).into(),
                })
                .collect(),
            ..note("k", "")
        };
        assert!(shows_code(&with_buttons(
            "Your verification code is 482913",
            &["Copy 482913"]
        )));
        assert!(
            shows_code(&with_buttons(
                "Your verification code is ready",
                &["Copy 482913"]
            )),
            "the code only on a button"
        );
        assert!(
            !shows_code(&with_buttons("Missed call", &["Call 5551234"])),
            "digits on a button, no code word"
        );
        // A code word or digits elsewhere don't make a button without digits
        // count.
        for (text, button) in [
            ("Order 48291 has shipped", "Sign in to track"),
            ("Review on Nov 1 2026", "Ping team"),
            ("Invoice 2026 attached", "Verify sender"),
        ] {
            assert!(!shows_code(&with_buttons(text, &[button])), "{button}");
        }

        let mut n = with_buttons(
            "验证码：482913",
            &[
                "Copy 482913",
                "复制482913",
                "نسخ ٤٨٢٩١٣",
                "Snooze 10 min",
                "Mark as read",
            ],
        );
        assert!(shows_code(&n));
        hide_contents(&mut n);
        assert!(n.actions.is_empty(), "no buttons on a hidden notification");
    }

    #[test]
    fn commands_only_through_what_the_desktop_was_sent() {
        let mut n = note("0|com.example.chat|1|null|1", "Sam");
        n.actions = (0..5)
            .map(|i| v1::NotificationButton {
                id: i.to_string(),
                title: format!("Button {i}"),
            })
            .collect();
        n.reply_action_id = "7".into();
        let allowed = |command| command_allowed(n.clone(), true, command);
        assert!(allowed(Command::Dismiss));
        assert!(allowed(Command::Button("0")));
        assert!(allowed(Command::Button("2")));
        assert!(
            !allowed(Command::Button("3")),
            "past the buttons the desktop gets"
        );
        assert!(!allowed(Command::Button("9")), "no such button");
        assert!(!allowed(Command::Button("7")), "the reply isn't a button");
        assert!(allowed(Command::Reply("7")));
        assert!(!allowed(Command::Reply("0")), "a button isn't the reply");
        assert!(!allowed(Command::Reply("")));

        let mut no_reply = n.clone();
        no_reply.reply_action_id.clear();
        assert!(!command_allowed(no_reply, true, Command::Reply("")));

        let mut no_key = n.clone();
        no_key.key = "k".repeat(MAX_KEY + 1);
        assert!(!command_allowed(no_key, true, Command::Dismiss));

        // One hidden for a code takes nothing, not even a dismissal; with
        // hiding off it goes as it is, and takes what it's sent with.
        let mut code = n.clone();
        code.text = "Your verification code is 482913".into();
        for command in [Command::Dismiss, Command::Button("0"), Command::Reply("7")] {
            assert!(!command_allowed(code.clone(), true, command), "{command:?}");
            assert!(command_allowed(code.clone(), false, command), "{command:?}");
        }
        let mut on_button = n.clone();
        on_button.text = "Your verification code is ready".into();
        on_button.actions[0].title = "Copy 482913".into();
        assert!(!command_allowed(on_button, true, Command::Button("1")));
    }

    #[test]
    fn app_list_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("apps.json");
        let mut list = AppList::open(&path);
        list.saw("com.example.chat", "Chat");
        list.saw("../bad", "Bad");
        let list = AppList::open(&path);
        assert_eq!(list.apps().len(), 1);
        assert_eq!(list.apps()["com.example.chat"], "Chat");
    }
}
