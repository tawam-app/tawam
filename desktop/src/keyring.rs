//! Where `tawamd` keeps the device key on Linux: in the Secret Service (GNOME
//! Keyring, KWallet, KeePassXC…), reached over the session bus, one item per
//! state folder. `identity.json` in the state folder says where the key is:
//!
//! - In the Secret Service: the file holds only the certificate
//!   ([`identity::save_keyring_marker`]). If the Secret Service then doesn't
//!   answer, stays locked or no longer has the key, there's no identity:
//!   `tawamd` never makes a new one while the old one may still be there.
//! - In the file, in plain text, readable only by the user (mode 0600,
//!   [`FileKeyStore`]): when no Secret Service took the key. Each start tries
//!   again to move it there.
//! - No file: a new identity, its key in the Secret Service if it takes it,
//!   else in the file. A key the Secret Service still has for this folder is
//!   replaced: without the file it's no longer this desktop's.
//!
//! The calls to the Secret Service get [`TIMEOUT`] all together, plus
//! [`PROMPT_TIMEOUT`] for the user to answer an unlock dialog, so it can't
//! hold `tawamd` up for long.

use std::cell::Cell;
use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::time::Duration;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tawam_core::identity::{
    self, DeviceIdentity, FileKeyStore, IdentityError, KeyLocation, KeyStore, Zeroizing,
};
use tokio::time::Instant;
use zbus::proxy::CacheProperties;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Type, Value};
use zbus::{Connection, proxy};

/// How long all the calls to the Secret Service may take, together.
pub const TIMEOUT: Duration = Duration::from_secs(5);

/// How long the user gets to answer the Secret Service's unlock dialog.
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(30);

/// The item's `xdg:schema` attribute.
const SCHEMA: &str = "app.tawam.DeviceKey";

/// What the keyring's own window shows for the item.
const LABEL: &str = "Tawam device key";

/// The identity, and what to log about where its key is.
#[derive(Debug)]
pub struct Loaded {
    pub identity: DeviceIdentity,
    pub note: Option<String>,
}

/// Why there's no identity.
#[derive(Debug)]
pub struct Failed {
    pub error: IdentityError,
    /// The key is in the Secret Service, which stayed locked: the user
    /// dismissed its unlock dialog, or didn't answer it in time. Trying again
    /// straight away would just show the dialog again.
    pub stayed_locked: bool,
}

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl From<IdentityError> for Failed {
    fn from(error: IdentityError) -> Self {
        Self {
            error,
            stayed_locked: false,
        }
    }
}

/// Loads this desktop's identity from `state`, or makes one, as the module
/// says.
pub async fn load_or_create(bus: &Connection, state: &Path) -> Result<Loaded, Failed> {
    let path = state.join("identity.json");
    identity::remove_leftover_temp(&path).map_err(IdentityError::from)?;
    let keyring = SecretService::new(bus, state);
    if let KeyLocation::Keyring { cert } = identity::key_location(&path)? {
        let mut key = keyring.fetch().await.map_err(|failure| Failed {
            stayed_locked: matches!(failure, Failure::Locked),
            error: IdentityError::Keystore(match failure {
                Failure::Missing => format!(
                    "the device key is no longer in the Secret Service; to start over \
                     with a new identity, and pair again, delete {}",
                    path.display()
                ),
                failure => format!(
                    "the device key is in the Secret Service, which {failure}; no new \
                     identity is made while that one may still be there"
                ),
            }),
        })?;
        let identity =
            DeviceIdentity::from_parts(cert, std::mem::take(&mut *key)).map_err(|e| {
                IdentityError::Keystore(format!(
                    "the Secret Service's device key doesn't go with {}: {e}",
                    path.display()
                ))
            })?;
        return Ok(Loaded {
            identity,
            note: None,
        });
    }

    let file = FileKeyStore::new(&path);
    let (identity, in_file) = match file.load()? {
        Some(identity) => (identity, true),
        None => (DeviceIdentity::generate()?, false),
    };
    match keyring.store(identity.key_der()).await {
        Ok(()) => {
            // Replaces a file with the key in it.
            identity::save_keyring_marker(&path, &identity)?;
            let note = in_file.then(|| {
                format!(
                    "moved the device key from {} into the Secret Service",
                    path.display()
                )
            });
            Ok(Loaded { identity, note })
        }
        Err(failure) => {
            if !in_file {
                file.save(&identity)?;
            }
            let note = format!(
                "couldn't keep the device key in the Secret Service ({failure}): it's in \
                 {}, readable only by you",
                path.display()
            );
            Ok(Loaded {
                identity,
                note: Some(note),
            })
        }
    }
}

/// Why the Secret Service didn't give or take the key.
enum Failure {
    /// Nothing within [`TIMEOUT`].
    NoAnswer,
    /// The user dismissed the unlock dialog, or didn't answer it in time.
    Locked,
    /// It answered, unlocked, without the key.
    Missing,
    /// No Secret Service, or an error from it.
    Error(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAnswer => write!(f, "didn't answer within {} s", TIMEOUT.as_secs()),
            Self::Locked => f.write_str("stayed locked"),
            Self::Missing => f.write_str("doesn't have the key"),
            Self::Error(e) => write!(f, "failed: {e}"),
        }
    }
}

impl From<zbus::Error> for Failure {
    fn from(e: zbus::Error) -> Self {
        Self::Error(e.to_string())
    }
}

/// A secret as the Secret Service passes it.
#[derive(Serialize, Deserialize, Type)]
struct Secret {
    session: OwnedObjectPath,
    parameters: Vec<u8>,
    value: Vec<u8>,
    content_type: String,
}

#[proxy(
    interface = "org.freedesktop.Secret.Service",
    default_service = "org.freedesktop.secrets",
    default_path = "/org/freedesktop/secrets",
    gen_blocking = false
)]
trait Service {
    fn open_session(
        &self,
        algorithm: &str,
        input: &Value<'_>,
    ) -> zbus::Result<(OwnedValue, OwnedObjectPath)>;

    fn search_items(
        &self,
        attributes: HashMap<&str, &str>,
    ) -> zbus::Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>)>;

    fn unlock(
        &self,
        objects: &[OwnedObjectPath],
    ) -> zbus::Result<(Vec<OwnedObjectPath>, OwnedObjectPath)>;

    fn read_alias(&self, name: &str) -> zbus::Result<OwnedObjectPath>;
}

#[proxy(
    interface = "org.freedesktop.Secret.Collection",
    default_service = "org.freedesktop.secrets",
    gen_blocking = false
)]
trait Collection {
    fn create_item(
        &self,
        properties: HashMap<&str, Value<'_>>,
        secret: &Secret,
        replace: bool,
    ) -> zbus::Result<(OwnedObjectPath, OwnedObjectPath)>;

    #[zbus(property)]
    fn locked(&self) -> zbus::Result<bool>;
}

#[proxy(
    interface = "org.freedesktop.Secret.Item",
    default_service = "org.freedesktop.secrets",
    gen_blocking = false
)]
trait Item {
    fn get_secret(&self, session: &OwnedObjectPath) -> zbus::Result<Secret>;
}

#[proxy(
    interface = "org.freedesktop.Secret.Prompt",
    default_service = "org.freedesktop.secrets",
    gen_blocking = false
)]
trait Prompt {
    fn prompt(&self, window_id: &str) -> zbus::Result<()>;

    fn dismiss(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn completed(&self, dismissed: bool, result: Value<'_>) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.freedesktop.Secret.Session",
    default_service = "org.freedesktop.secrets",
    gen_blocking = false
)]
trait Session {
    fn close(&self) -> zbus::Result<()>;
}

/// The Secret Service's item for one state folder.
struct SecretService<'a> {
    bus: &'a Connection,
    state: String,
    /// When the time for calls runs out; an unlock dialog moves it on by as
    /// long as the user took.
    deadline: Cell<Instant>,
}

impl<'a> SecretService<'a> {
    fn new(bus: &'a Connection, state: &Path) -> Self {
        Self {
            bus,
            state: state.to_string_lossy().into_owned(),
            deadline: Cell::new(Instant::now() + TIMEOUT),
        }
    }

    fn attributes(&self) -> HashMap<&str, &str> {
        HashMap::from([("xdg:schema", SCHEMA), ("state", self.state.as_str())])
    }

    /// `call`, if it's done in the time left.
    async fn bounded<T>(&self, call: impl Future<Output = zbus::Result<T>>) -> Result<T, Failure> {
        match tokio::time::timeout_at(self.deadline.get(), call).await {
            Ok(result) => Ok(result?),
            Err(_) => Err(Failure::NoAnswer),
        }
    }

    /// The key from the item, unlocking it with the user's OK if it must.
    async fn fetch(&self) -> Result<Zeroizing<Vec<u8>>, Failure> {
        let service = self.service().await?;
        let session = self.open_session(&service).await?;
        let result = self.fetch_in(&service, &session).await;
        self.close(session).await;
        result
    }

    async fn fetch_in(
        &self,
        service: &ServiceProxy<'_>,
        session: &OwnedObjectPath,
    ) -> Result<Zeroizing<Vec<u8>>, Failure> {
        let (unlocked, locked) = self
            .bounded(service.search_items(self.attributes()))
            .await?;
        let item = match (unlocked.into_iter().next(), locked.into_iter().next()) {
            (Some(item), _) => item,
            (None, Some(item)) => {
                self.unlock(service, item.clone()).await?;
                item
            }
            (None, None) => {
                // Some keyrings list nothing while locked: unlock, look again.
                let collection = self.default_collection(service).await?;
                if !self.locked(&collection).await? {
                    return Err(Failure::Missing);
                }
                self.unlock(service, collection).await?;
                let (unlocked, _) = self
                    .bounded(service.search_items(self.attributes()))
                    .await?;
                unlocked.into_iter().next().ok_or(Failure::Missing)?
            }
        };
        let item = self
            .bounded(self.builder::<ItemProxy>(item)?.build())
            .await?;
        let mut secret = self.bounded(item.get_secret(session)).await?;
        Ok(Zeroizing::new(std::mem::take(&mut secret.value)))
    }

    /// Puts `key` in the item, replacing what it held, unlocking the keyring
    /// with the user's OK if it must.
    async fn store(&self, key: &[u8]) -> Result<(), Failure> {
        let service = self.service().await?;
        let session = self.open_session(&service).await?;
        let result = self.store_in(&service, &session, key).await;
        self.close(session).await;
        result
    }

    async fn store_in(
        &self,
        service: &ServiceProxy<'_>,
        session: &OwnedObjectPath,
        key: &[u8],
    ) -> Result<(), Failure> {
        let collection = self.default_collection(service).await?;
        if self.locked(&collection).await? {
            self.unlock(service, collection.clone()).await?;
        }
        let collection = self
            .bounded(self.builder::<CollectionProxy>(collection)?.build())
            .await?;
        let properties = HashMap::from([
            ("org.freedesktop.Secret.Item.Label", Value::from(LABEL)),
            (
                "org.freedesktop.Secret.Item.Attributes",
                Value::from(self.attributes()),
            ),
        ]);
        let secret = Secret {
            session: session.clone(),
            parameters: Vec::new(),
            value: key.to_vec(),
            content_type: "application/octet-stream".into(),
        };
        let created = self
            .bounded(collection.create_item(properties, &secret, true))
            .await;
        drop(Zeroizing::new(secret.value));
        let (_, prompt) = created?;
        // Some keyrings ask the user first.
        self.prompt(prompt).await
    }

    async fn service(&self) -> Result<ServiceProxy<'a>, Failure> {
        let builder = ServiceProxy::builder(self.bus).cache_properties(CacheProperties::No);
        self.bounded(builder.build()).await
    }

    fn builder<P: From<zbus::Proxy<'a>> + proxy::Defaults>(
        &self,
        path: OwnedObjectPath,
    ) -> Result<proxy::Builder<'a, P>, Failure> {
        Ok(proxy::Builder::new(self.bus)
            .path(path)?
            .cache_properties(CacheProperties::No))
    }

    /// A session that passes secrets as they are ("plain"): only between
    /// `tawamd` and the Secret Service, through the session bus.
    async fn open_session(&self, service: &ServiceProxy<'_>) -> Result<OwnedObjectPath, Failure> {
        let (_, session) = self
            .bounded(service.open_session("plain", &Value::from("")))
            .await?;
        Ok(session)
    }

    async fn close(&self, session: OwnedObjectPath) {
        if let Ok(session) = self.builder::<SessionProxy>(session)
            && let Ok(session) = self.bounded(session.build()).await
        {
            let _ = self.bounded(session.close()).await;
        }
    }

    async fn default_collection(
        &self,
        service: &ServiceProxy<'_>,
    ) -> Result<OwnedObjectPath, Failure> {
        let collection = self.bounded(service.read_alias("default")).await?;
        if collection.as_str() == "/" {
            return Err(Failure::Error("there's no default keyring".into()));
        }
        Ok(collection)
    }

    async fn locked(&self, collection: &OwnedObjectPath) -> Result<bool, Failure> {
        let collection = self
            .bounded(self.builder::<CollectionProxy>(collection.clone())?.build())
            .await?;
        self.bounded(collection.locked()).await
    }

    async fn unlock(
        &self,
        service: &ServiceProxy<'_>,
        object: OwnedObjectPath,
    ) -> Result<(), Failure> {
        let (_, prompt) = self.bounded(service.unlock(&[object])).await?;
        self.prompt(prompt).await
    }

    /// Shows the Secret Service's dialog at `path` ("/" for none) and waits
    /// up to [`PROMPT_TIMEOUT`] for the user's answer.
    async fn prompt(&self, path: OwnedObjectPath) -> Result<(), Failure> {
        if path.as_str() == "/" {
            return Ok(());
        }
        let prompt = self
            .bounded(self.builder::<PromptProxy>(path)?.build())
            .await?;
        // Listen before asking: the answer can come before the call returns.
        let mut completed = self.bounded(prompt.receive_completed()).await?;
        self.bounded(prompt.prompt("")).await?;
        let asked = Instant::now();
        let answer = tokio::time::timeout(PROMPT_TIMEOUT, completed.next()).await;
        self.deadline.set(self.deadline.get() + asked.elapsed());
        match answer {
            Ok(Some(completed)) => match completed.args()?.dismissed {
                true => Err(Failure::Locked),
                false => Ok(()),
            },
            Ok(None) => Err(Failure::Error("the dialog went away".into())),
            Err(_) => {
                let _ = self.bounded(prompt.dismiss()).await;
                Err(Failure::Locked)
            }
        }
    }
}
