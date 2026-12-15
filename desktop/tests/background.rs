//! Starting at login through the Background portal (what `tawamd autostart`
//! does inside Flatpak), against a fake portal on a private bus: the options
//! it sends, and the answer read back when the user allows or refuses.
//! Linux only: these run a private dbus-daemon.
#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tawam_desktop::background::{self, Answer};
use zbus::interface;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

mod common;
use common::PrivateBus;

#[derive(Default)]
struct Seen {
    options: Vec<HashMap<String, OwnedValue>>,
}

struct FakeBackground {
    seen: Arc<Mutex<Seen>>,
    /// What the user answers: 0 allowed, 1 cancelled.
    response: u32,
    /// Whether the desktop allows starting at login.
    allow_autostart: bool,
}

#[interface(name = "org.freedesktop.portal.Background")]
impl FakeBackground {
    async fn request_background(
        &self,
        _parent_window: String,
        options: HashMap<String, OwnedValue>,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> OwnedObjectPath {
        let token: String = options
            .get("handle_token")
            .and_then(|v| String::try_from(v.clone()).ok())
            .unwrap();
        let asked: bool = options
            .get("autostart")
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false);
        self.seen.lock().unwrap().options.push(options);
        let sender = header
            .sender()
            .unwrap()
            .trim_start_matches(':')
            .replace('.', "_");
        let path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
        let connection = emitter.connection().clone();
        let (response, allow) = (self.response, self.allow_autostart);
        let reply_path = path.clone();
        // Answers after the call returns, as the real portal does once the
        // user has chosen.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let mut results: HashMap<&str, Value<'_>> = HashMap::new();
            results.insert("background", Value::Bool(response == 0));
            results.insert("autostart", Value::Bool(response == 0 && asked && allow));
            connection
                .emit_signal(
                    None::<()>,
                    reply_path.as_str(),
                    "org.freedesktop.portal.Request",
                    "Response",
                    &(response, results),
                )
                .await
                .unwrap();
        });
        OwnedObjectPath::try_from(path).unwrap()
    }
}

async fn ask(response: u32, allow_autostart: bool, autostart: bool) -> (Answer, Seen) {
    let bus = PrivateBus::start_without_activation();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let portal = bus.connect().await;
    portal
        .object_server()
        .at(
            "/org/freedesktop/portal/desktop",
            FakeBackground {
                seen: seen.clone(),
                response,
                allow_autostart,
            },
        )
        .await
        .unwrap();
    portal
        .request_name("org.freedesktop.portal.Desktop")
        .await
        .unwrap();
    let client = bus.connect().await;
    let answer = background::request(&client, autostart).await.unwrap();
    let seen = std::mem::take(&mut *seen.lock().unwrap());
    (answer, seen)
}

#[tokio::test(flavor = "multi_thread")]
async fn asks_to_start_tawamd_at_login() {
    let (answer, seen) = ask(0, true, true).await;
    assert_eq!(
        answer,
        Answer {
            background: true,
            autostart: true
        }
    );
    let options = &seen.options[0];
    assert_eq!(
        Vec::<String>::try_from(options["commandline"].clone()).unwrap(),
        ["tawamd"]
    );
    assert!(bool::try_from(&options["autostart"]).unwrap());
    assert!(!bool::try_from(&options["dbus-activatable"]).unwrap());
    assert!(
        !String::try_from(options["reason"].clone())
            .unwrap()
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_it_off_asks_for_no_autostart() {
    let (answer, seen) = ask(0, true, false).await;
    assert!(answer.background);
    assert!(!answer.autostart);
    assert!(!bool::try_from(&seen.options[0]["autostart"]).unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_is_no() {
    let (answer, _) = ask(1, true, true).await;
    assert_eq!(
        answer,
        Answer {
            background: false,
            autostart: false
        }
    );
    // Allowed to run, but the desktop keeps login items to itself.
    let (answer, _) = ask(0, false, true).await;
    assert!(answer.background);
    assert!(!answer.autostart);
}
