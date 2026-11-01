//! Where `tawamd` keeps the device key on Linux (`tawam_desktop::keyring`),
//! against a fake Secret Service on a private bus that starts nothing on
//! demand, so the user's own keyring is never touched.
#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tawam_core::identity::{IdentityError, KeyLocation, key_location};
use tawam_desktop::keyring::{Failed, Loaded, TIMEOUT, load_or_create};
use tempfile::TempDir;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Type, Value};
use zbus::{Connection, fdo, interface};

mod common;
use common::PrivateBus;

const SERVICE: &str = "/org/freedesktop/secrets";
const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";
const ITEM: &str = "/org/freedesktop/secrets/collection/login/1";
const PROMPT: &str = "/org/freedesktop/secrets/prompt/1";
const SESSION: &str = "/org/freedesktop/secrets/session/1";

fn path(p: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(p).unwrap()
}

/// The fake keyring: one collection, holding at most our item.
#[derive(Default)]
struct Keyring {
    /// The item's attributes and secret, once stored.
    item: Option<(HashMap<String, String>, Vec<u8>)>,
    locked: bool,
    /// Lists nothing while locked, as some keyrings do.
    hide_locked: bool,
    /// What the user does with the unlock dialog: unlock (true) or dismiss.
    unlock: bool,
    prompts: u32,
}

type Shared = Arc<Mutex<Keyring>>;

#[derive(Serialize, Deserialize, Type)]
struct Secret {
    session: OwnedObjectPath,
    parameters: Vec<u8>,
    value: Vec<u8>,
    content_type: String,
}

struct FakeService(Shared);

#[interface(name = "org.freedesktop.Secret.Service")]
impl FakeService {
    fn open_session(
        &self,
        algorithm: String,
        _input: OwnedValue,
    ) -> fdo::Result<(Value<'static>, OwnedObjectPath)> {
        if algorithm != "plain" {
            return Err(fdo::Error::NotSupported(algorithm));
        }
        Ok((Value::from(""), path(SESSION)))
    }

    fn search_items(
        &self,
        attributes: HashMap<String, String>,
    ) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
        let keyring = self.0.lock().unwrap();
        let found = keyring
            .item
            .as_ref()
            .is_some_and(|(attrs, _)| attributes.iter().all(|(k, v)| attrs.get(k) == Some(v)));
        match (found, keyring.locked) {
            (false, _) => (vec![], vec![]),
            (true, false) => (vec![path(ITEM)], vec![]),
            (true, true) if keyring.hide_locked => (vec![], vec![]),
            (true, true) => (vec![], vec![path(ITEM)]),
        }
    }

    fn unlock(&self, objects: Vec<OwnedObjectPath>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
        if self.0.lock().unwrap().locked {
            (vec![], path(PROMPT))
        } else {
            (objects, path("/"))
        }
    }

    fn read_alias(&self, name: String) -> OwnedObjectPath {
        path(if name == "default" { COLLECTION } else { "/" })
    }
}

struct FakeCollection(Shared);

#[interface(name = "org.freedesktop.Secret.Collection")]
impl FakeCollection {
    fn create_item(
        &self,
        properties: HashMap<String, OwnedValue>,
        secret: Secret,
        replace: bool,
    ) -> fdo::Result<(OwnedObjectPath, OwnedObjectPath)> {
        let mut keyring = self.0.lock().unwrap();
        if keyring.locked {
            return Err(fdo::Error::Failed("locked".into()));
        }
        assert!(replace);
        assert_eq!(secret.session, path(SESSION));
        assert!(properties.contains_key("org.freedesktop.Secret.Item.Label"));
        let attributes = properties["org.freedesktop.Secret.Item.Attributes"].clone();
        let attributes = HashMap::<String, String>::try_from(attributes).unwrap();
        keyring.item = Some((attributes, secret.value));
        Ok((path(ITEM), path("/")))
    }

    #[zbus(property)]
    fn locked(&self) -> bool {
        self.0.lock().unwrap().locked
    }
}

struct FakeItem(Shared);

#[interface(name = "org.freedesktop.Secret.Item")]
impl FakeItem {
    fn get_secret(&self, session: OwnedObjectPath) -> fdo::Result<Secret> {
        let keyring = self.0.lock().unwrap();
        if keyring.locked {
            return Err(fdo::Error::Failed("locked".into()));
        }
        let (_, value) = keyring
            .item
            .clone()
            .ok_or(fdo::Error::Failed("gone".into()))?;
        Ok(Secret {
            session,
            parameters: vec![],
            value,
            content_type: "application/octet-stream".into(),
        })
    }
}

struct FakePrompt(Shared);

#[interface(name = "org.freedesktop.Secret.Prompt")]
impl FakePrompt {
    async fn prompt(&self, _window_id: String, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        let unlock = {
            let mut keyring = self.0.lock().unwrap();
            keyring.prompts += 1;
            if keyring.unlock {
                keyring.locked = false;
            }
            keyring.unlock
        };
        let result = if unlock {
            Value::from(vec![path(COLLECTION)])
        } else {
            Value::from("")
        };
        Self::completed(&emitter, !unlock, result).await.unwrap();
    }

    fn dismiss(&self) {}

    #[zbus(signal)]
    async fn completed(
        emitter: &SignalEmitter<'_>,
        dismissed: bool,
        result: Value<'_>,
    ) -> zbus::Result<()>;
}

struct FakeSession;

#[interface(name = "org.freedesktop.Secret.Session")]
impl FakeSession {
    fn close(&self) {}
}

/// A Secret Service that never answers.
struct StuckService;

#[interface(name = "org.freedesktop.Secret.Service")]
impl StuckService {
    async fn open_session(
        &self,
        _algorithm: String,
        _input: OwnedValue,
    ) -> (Value<'static>, OwnedObjectPath) {
        tokio::time::sleep(Duration::from_secs(3600)).await;
        (Value::from(""), path(SESSION))
    }
}

/// Puts the fake Secret Service on `bus`; it lasts as long as the connection.
async fn serve(bus: &PrivateBus, keyring: &Shared) -> Connection {
    let conn = bus.connect().await;
    let server = conn.object_server();
    server
        .at(SERVICE, FakeService(keyring.clone()))
        .await
        .unwrap();
    server
        .at(COLLECTION, FakeCollection(keyring.clone()))
        .await
        .unwrap();
    server.at(ITEM, FakeItem(keyring.clone())).await.unwrap();
    server
        .at(PROMPT, FakePrompt(keyring.clone()))
        .await
        .unwrap();
    server.at(SESSION, FakeSession).await.unwrap();
    conn.request_name("org.freedesktop.secrets").await.unwrap();
    conn
}

async fn serve_stuck(bus: &PrivateBus) -> Connection {
    let conn = bus.connect().await;
    conn.object_server()
        .at(SERVICE, StuckService)
        .await
        .unwrap();
    conn.request_name("org.freedesktop.secrets").await.unwrap();
    conn
}

/// One start of `tawamd` with `keyring` as the Secret Service, on a bus of
/// its own.
async fn start_with(keyring: &Shared, state: &Path) -> Result<Loaded, Failed> {
    let bus = PrivateBus::start_without_activation();
    let _service = serve(&bus, keyring).await;
    load_or_create(&bus.connect().await, state).await
}

/// One start with no Secret Service at all.
async fn start_without(state: &Path) -> Result<Loaded, Failed> {
    let bus = PrivateBus::start_without_activation();
    load_or_create(&bus.connect().await, state).await
}

/// One start with a Secret Service that never answers; also how long it took.
async fn start_stuck(state: &Path) -> (Result<Loaded, Failed>, Duration) {
    let bus = PrivateBus::start_without_activation();
    let _service = serve_stuck(&bus).await;
    let client = bus.connect().await;
    let started = Instant::now();
    let result = load_or_create(&client, state).await;
    (result, started.elapsed())
}

fn identity_file(state: &TempDir) -> std::path::PathBuf {
    state.path().join("identity.json")
}

fn stored_key(keyring: &Shared) -> Vec<u8> {
    keyring.lock().unwrap().item.clone().expect("an item").1
}

fn assert_key_in_keyring(state: &TempDir, loaded: &Loaded) {
    assert_eq!(
        key_location(&identity_file(state)).unwrap(),
        KeyLocation::Keyring {
            cert: loaded.identity.cert_der().to_vec()
        }
    );
}

fn assert_key_in_private_file(state: &TempDir) {
    let file = identity_file(state);
    assert_eq!(key_location(&file).unwrap(), KeyLocation::File);
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

fn assert_keystore_error(failed: &Failed) {
    assert!(
        matches!(failed.error, IdentityError::Keystore(_)),
        "{:?}",
        failed.error
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_key_goes_into_the_secret_service_not_a_file() {
    let state = tempfile::tempdir().unwrap();
    let keyring = Shared::default();
    let first = start_with(&keyring, state.path()).await.unwrap();
    assert!(first.note.is_none());
    assert_key_in_keyring(&state, &first);
    assert_eq!(stored_key(&keyring), first.identity.key_der());
    let attributes = keyring.lock().unwrap().item.clone().unwrap().0;
    assert_eq!(attributes["xdg:schema"], "app.tawam.DeviceKey");
    assert_eq!(attributes["state"], state.path().to_str().unwrap());

    let again = start_with(&keyring, state.path()).await.unwrap();
    assert_eq!(again.identity.id(), first.identity.id());
    assert_eq!(again.identity.key_der(), first.identity.key_der());
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_secret_service_the_key_is_in_a_private_file() {
    let state = tempfile::tempdir().unwrap();
    let first = start_without(state.path()).await.unwrap();
    let note = first.note.unwrap();
    assert!(note.contains("identity.json"), "{note}");
    assert_key_in_private_file(&state);

    let again = start_without(state.path()).await.unwrap();
    assert_eq!(again.identity.id(), first.identity.id());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_kept_in_the_file_moves_into_the_secret_service() {
    let state = tempfile::tempdir().unwrap();
    let first = start_without(state.path()).await.unwrap();
    assert_key_in_private_file(&state);

    let keyring = Shared::default();
    let moved = start_with(&keyring, state.path()).await.unwrap();
    assert_eq!(moved.identity.id(), first.identity.id());
    assert!(moved.note.as_deref().unwrap().contains("moved"));
    assert_key_in_keyring(&state, &moved);
    assert_eq!(stored_key(&keyring), first.identity.key_der());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stuck_secret_service_doesnt_hold_a_new_identity_up() {
    let state = tempfile::tempdir().unwrap();
    let (loaded, took) = start_stuck(state.path()).await;
    assert!(took < TIMEOUT + Duration::from_secs(2), "{took:?}");
    assert!(loaded.unwrap().note.unwrap().contains("didn't answer"));
    assert_key_in_private_file(&state);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_in_a_stuck_secret_service_is_an_error_not_a_new_identity() {
    let state = tempfile::tempdir().unwrap();
    let keyring = Shared::default();
    let first = start_with(&keyring, state.path()).await.unwrap();
    let marker = std::fs::read(identity_file(&state)).unwrap();

    let (failed, took) = start_stuck(state.path()).await;
    let failed = failed.unwrap_err();
    assert!(took < TIMEOUT + Duration::from_secs(2), "{took:?}");
    assert_keystore_error(&failed);
    assert!(!failed.stayed_locked);
    // No new key, in a file or anywhere: the file still just points to the keyring.
    assert_eq!(std::fs::read(identity_file(&state)).unwrap(), marker);
    assert!(!state.path().join("identity.json.tmp").exists());

    // Once it answers again, the identity is the same as ever.
    let again = start_with(&keyring, state.path()).await.unwrap();
    assert_eq!(again.identity.id(), first.identity.id());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_in_a_secret_service_that_went_away_is_an_error() {
    let state = tempfile::tempdir().unwrap();
    let keyring = Shared::default();
    start_with(&keyring, state.path()).await.unwrap();
    let marker = std::fs::read(identity_file(&state)).unwrap();

    let failed = start_without(state.path()).await.unwrap_err();
    assert_keystore_error(&failed);
    assert!(!failed.stayed_locked);
    assert_eq!(std::fs::read(identity_file(&state)).unwrap(), marker);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dismissed_unlock_of_a_keyring_that_hides_locked_items_is_an_error() {
    let state = tempfile::tempdir().unwrap();
    let keyring = Shared::default();
    start_with(&keyring, state.path()).await.unwrap();
    let marker = std::fs::read(identity_file(&state)).unwrap();
    {
        let mut keyring = keyring.lock().unwrap();
        keyring.locked = true;
        keyring.hide_locked = true;
        keyring.unlock = false;
    }

    let failed = start_with(&keyring, state.path()).await.unwrap_err();
    assert_keystore_error(&failed);
    assert!(failed.stayed_locked);
    assert_eq!(keyring.lock().unwrap().prompts, 1);
    assert_eq!(std::fs::read(identity_file(&state)).unwrap(), marker);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dismissed_unlock_of_the_key_is_an_error() {
    let state = tempfile::tempdir().unwrap();
    let keyring = Shared::default();
    start_with(&keyring, state.path()).await.unwrap();
    {
        let mut keyring = keyring.lock().unwrap();
        keyring.locked = true;
        keyring.unlock = false;
    }

    let failed = start_with(&keyring, state.path()).await.unwrap_err();
    assert_keystore_error(&failed);
    assert!(failed.stayed_locked);
    assert_eq!(keyring.lock().unwrap().prompts, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locked_keyring_is_unlocked_with_the_users_ok() {
    for hide_locked in [false, true] {
        let state = tempfile::tempdir().unwrap();
        let keyring = Shared::default();
        let first = start_with(&keyring, state.path()).await.unwrap();
        {
            let mut keyring = keyring.lock().unwrap();
            keyring.locked = true;
            keyring.hide_locked = hide_locked;
            keyring.unlock = true;
        }

        let again = start_with(&keyring, state.path()).await.unwrap();
        assert_eq!(again.identity.id(), first.identity.id());
        assert_eq!(keyring.lock().unwrap().prompts, 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_gone_from_the_keyring_is_an_error_that_says_what_to_do() {
    let state = tempfile::tempdir().unwrap();
    let keyring = Shared::default();
    start_with(&keyring, state.path()).await.unwrap();
    keyring.lock().unwrap().item = None;

    let failed = start_with(&keyring, state.path()).await.unwrap_err();
    assert_keystore_error(&failed);
    assert!(failed.to_string().contains("delete"), "{failed}");
    assert!(keyring.lock().unwrap().item.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_key_goes_to_the_file_if_the_keyring_stays_locked() {
    let state = tempfile::tempdir().unwrap();
    let keyring = Shared::new(Mutex::new(Keyring {
        locked: true,
        ..Keyring::default()
    }));
    let loaded = start_with(&keyring, state.path()).await.unwrap();
    assert!(loaded.note.unwrap().contains("stayed locked"));
    assert_eq!(keyring.lock().unwrap().prompts, 1);
    assert!(keyring.lock().unwrap().item.is_none());
    assert_key_in_private_file(&state);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_its_file_an_old_key_in_the_keyring_is_replaced() {
    let state = tempfile::tempdir().unwrap();
    let keyring = Shared::default();
    let old = start_with(&keyring, state.path()).await.unwrap();
    std::fs::remove_file(identity_file(&state)).unwrap();
    std::fs::write(state.path().join("identity.json.tmp"), b"half a key").unwrap();

    let new = start_with(&keyring, state.path()).await.unwrap();
    assert_ne!(new.identity.id(), old.identity.id());
    assert_eq!(stored_key(&keyring), new.identity.key_der());
    assert_key_in_keyring(&state, &new);
    assert!(!state.path().join("identity.json.tmp").exists());
}
