//! Staying connected: the phone link and desktop hub under drops, silent
//! network loss, desktop restarts and unpairing. Traffic goes through a UDP
//! proxy that can silently drop everything ("black hole"), which is what a
//! phone leaving Wi-Fi range looks like: no close, just silence.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tawam_core::Platform;
use tawam_core::identity::{DeviceId, DeviceIdentity};
use tawam_core::link::desktop::{DesktopEvent, DesktopHub};
use tawam_core::link::phone::{FailureKind, LinkStatus, PhoneLink};
use tawam_core::link::{Heartbeat, LinkConfig, OpenBulkError};
use tawam_core::outbox::Outbox;
use tawam_core::protocol::{Body, Envelope, Hello, LocalInfo};
use tawam_core::transport::TransportError;
use tawam_core::transport::desktop::Desktop;
use tawam_core::transport::phone::Phone;
use tawam_core::transport::tls::{self, PeerPolicy};
use tawam_core::trust::TrustStore;
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;

mod common;
use common::{LOCALHOST, Proxy};

/// Millisecond-scale heartbeats so tests run fast. As in the real config, an
/// idle ping is rarer than the active dead-after.
fn config() -> LinkConfig {
    LinkConfig {
        active: Heartbeat {
            ping_every: Duration::from_millis(50),
            dead_after: Duration::from_millis(400),
        },
        idle: Heartbeat {
            ping_every: Duration::from_millis(1500),
            dead_after: Duration::from_millis(6000),
        },
        max_backoff: Duration::from_millis(200),
    }
}

struct World {
    dir: TempDir,
    desktop_identity: DeviceIdentity,
    hub: Arc<DesktopHub>,
    events: UnboundedReceiver<DesktopEvent>,
    phone: Arc<Phone>,
    phone_outbox: Outbox,
    desktop_outbox: Outbox,
    proxy: Proxy,
}

impl World {
    /// A desktop and a phone, paired and confirmed through the proxy.
    async fn paired() -> Self {
        Self::pair(true).await
    }

    /// Paired through the proxy; `confirm` says whether the desktop user confirmed.
    async fn pair(confirm: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let desktop_identity = DeviceIdentity::generate().unwrap();
        let desktop = start_desktop(&dir, &desktop_identity);
        let proxy = Proxy::start(desktop.local_addr().unwrap()).await;
        let phone = Arc::new(
            Phone::new(
                DeviceIdentity::generate().unwrap(),
                TrustStore::open(dir.path().join("phone.json")).unwrap(),
                LocalInfo::new("Pixel", Platform::Android),
            )
            .unwrap(),
        );

        let mut invite = desktop.open_pairing(vec![LOCALHOST]).unwrap();
        invite.port = proxy.addr.port(); // pair via the proxy, so it's the remembered address
        let desktop_outbox = Outbox::open(dir.path().join("desktop-outbox"));
        let phone_outbox = Outbox::open(dir.path().join("phone-outbox"));
        let (hub, mut events) =
            DesktopHub::spawn(desktop.clone(), config(), desktop_outbox.clone());
        let (_, session) = phone.pair_with_invite(&invite).await.unwrap();
        session.close().await;
        assert!(matches!(next(&mut events).await, DesktopEvent::Paired(_)));
        if confirm {
            desktop.confirm(&phone.id()).unwrap();
        }
        // The pairing connection closing shows up as a disconnect.
        assert!(matches!(
            next(&mut events).await,
            DesktopEvent::Disconnected { .. }
        ));

        Self {
            dir,
            desktop_identity,
            hub,
            events,
            phone,
            phone_outbox,
            desktop_outbox,
            proxy,
        }
    }

    fn link(&self) -> PhoneLink {
        PhoneLink::spawn(
            self.phone.clone(),
            self.desktop_id(),
            config(),
            false,
            self.phone_outbox.clone(),
        )
    }

    fn desktop_id(&self) -> tawam_core::identity::DeviceId {
        self.desktop_identity.id()
    }
}

fn start_desktop(dir: &TempDir, identity: &DeviceIdentity) -> Arc<Desktop> {
    let copy =
        DeviceIdentity::from_parts(identity.cert_der().to_vec(), identity.key_der().to_vec())
            .unwrap();
    Arc::new(
        Desktop::bind(
            copy,
            TrustStore::open(dir.path().join("desktop.json")).unwrap(),
            LocalInfo::new("Kim's laptop", Platform::Linux),
            SocketAddr::new(LOCALHOST, 0),
        )
        .unwrap(),
    )
}

async fn next(events: &mut UnboundedReceiver<DesktopEvent>) -> DesktopEvent {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("desktop event within 5 s")
        .expect("hub running")
}

/// Waits until the link's status matches.
async fn status_becomes(link: &PhoneLink, wanted: impl Fn(&LinkStatus) -> bool) -> LinkStatus {
    let mut watch = link.watch_status();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let status = watch.borrow_and_update().clone();
            if wanted(&status) {
                return status;
            }
            watch.changed().await.expect("link running");
        }
    })
    .await
    .unwrap_or_else(|_| panic!("status didn't change in time; now {:?}", link.status()))
}

fn connected(s: &LinkStatus) -> bool {
    matches!(s, LinkStatus::Connected { .. })
}

/// Stand-in for a feature message (features add their own messages later).
fn feature_message(tag: &str) -> Body {
    Body::Hello(Hello {
        device_name: tag.to_string(),
        ..Default::default()
    })
}

/// Next feature message from the phone, skipping connects and disconnects.
async fn next_message(events: &mut UnboundedReceiver<DesktopEvent>) -> Envelope {
    loop {
        match next(events).await {
            DesktopEvent::Message { envelope, .. } => return envelope,
            DesktopEvent::Connected { .. } | DesktopEvent::Disconnected { .. } => {}
            other => panic!("expected Message, got {other:?}"),
        }
    }
}

/// Waits until `done` holds (for state that changes without an event).
async fn eventually(what: &str, done: impl Fn() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("never happened: {what}");
}

#[tokio::test]
async fn link_connects_and_measures_round_trip() {
    let mut world = World::paired().await;
    let link = world.link();
    status_becomes(&link, connected).await;
    assert!(matches!(
        next(&mut world.events).await,
        DesktopEvent::Connected {
            confirmed: true,
            ..
        }
    ));
    let status = status_becomes(&link, |s| {
        matches!(s, LinkStatus::Connected { rtt: Some(_), .. })
    })
    .await;
    let LinkStatus::Connected { rtt: Some(rtt), .. } = status else {
        unreachable!()
    };
    assert!(rtt < Duration::from_millis(200), "{rtt:?}");
}

#[tokio::test]
async fn messages_flow_both_ways() {
    let mut world = World::paired().await;
    let mut link = world.link();
    status_becomes(&link, connected).await;
    let DesktopEvent::Connected { peer, .. } = next(&mut world.events).await else {
        panic!("expected Connected");
    };

    link.send(feature_message("from phone"));
    match next(&mut world.events).await {
        DesktopEvent::Message { envelope, .. } => {
            assert_eq!(envelope.body, Some(feature_message("from phone")));
        }
        other => panic!("expected Message, got {other:?}"),
    }

    assert!(world.hub.send(&peer, feature_message("from desktop")));
    let envelope = tokio::time::timeout(Duration::from_secs(5), link.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(envelope.body, Some(feature_message("from desktop")));
}

#[tokio::test]
async fn unconfirmed_phone_gets_no_data_until_confirmed() {
    let mut world = World::pair(false).await;
    let link = world.link();
    status_becomes(&link, connected).await;
    let DesktopEvent::Connected { peer, confirmed } = next(&mut world.events).await else {
        panic!("expected Connected");
    };
    assert!(!confirmed);

    // Nothing goes either way while unconfirmed.
    assert!(!world.hub.send(&peer, feature_message("secret")));
    link.send(feature_message("ignored"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        world.events.try_recv().is_err(),
        "no Message from an unconfirmed phone"
    );

    // The user confirms; data flows on the same connection, no reconnect needed.
    world.hub.desktop().confirm(&peer).unwrap();
    link.send(feature_message("hello"));
    assert!(matches!(
        next(&mut world.events).await,
        DesktopEvent::Message { .. }
    ));
    assert!(world.hub.send(&peer, feature_message("welcome")));
}

#[tokio::test]
async fn silent_network_loss_is_detected_and_recovered() {
    let mut world = World::paired().await;
    let link = world.link();
    status_becomes(&link, connected).await;
    next(&mut world.events).await; // Connected

    // The network goes silent: no close, nothing.
    world.proxy.set_black_hole(true);
    status_becomes(&link, |s| matches!(s, LinkStatus::Searching { .. })).await;
    assert!(matches!(
        next(&mut world.events).await,
        DesktopEvent::Disconnected { .. }
    ));

    // Back in range: the next attempt (backoff ≤ 200 ms) gets through.
    world.proxy.set_black_hole(false);
    link.nudge();
    status_becomes(&link, connected).await;
    assert!(matches!(
        next(&mut world.events).await,
        DesktopEvent::Connected { .. }
    ));
}

#[tokio::test]
async fn a_failed_attempt_says_why_until_connected() {
    let mut world = World::paired().await;
    let link = world.link();
    status_becomes(&link, connected).await;
    next(&mut world.events).await; // Connected
    assert_eq!(link.last_failure(), None);

    world.proxy.set_black_hole(true);
    // Noticing the silence, then one attempt timing out, takes a few seconds.
    let failure = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(failure) = link.last_failure() {
                return failure;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("a failed attempt");
    assert_eq!(failure.kind, FailureKind::NoAnswer);
    assert_eq!(failure.tried, [world.proxy.addr]);

    world.proxy.set_black_hole(false);
    link.nudge();
    status_becomes(&link, connected).await;
    assert_eq!(link.last_failure(), None);
}

#[tokio::test]
async fn reconnects_after_the_desktop_restarts() {
    let mut world = World::paired().await;
    let link = world.link();
    status_becomes(&link, connected).await;
    next(&mut world.events).await;

    // The desktop app restarts (new port, same identity and trust store).
    world.hub.shutdown();
    let desktop = start_desktop(&world.dir, &world.desktop_identity);
    world.proxy.retarget(desktop.local_addr().unwrap());
    let (hub, mut events) = DesktopHub::spawn(
        desktop,
        config(),
        Outbox::open(world.dir.path().join("desktop-outbox")),
    );

    status_becomes(&link, |s| matches!(s, LinkStatus::Searching { .. })).await;
    status_becomes(&link, connected).await;
    assert!(matches!(
        next(&mut events).await,
        DesktopEvent::Connected {
            confirmed: true,
            ..
        }
    ));
    hub.shutdown();
}

/// After pairing, the link carries on with the pairing connection: the
/// desktop sees one connection, not a disconnect and a reconnect.
#[tokio::test]
async fn the_link_keeps_the_pairing_connection() {
    let dir = tempfile::tempdir().unwrap();
    let desktop_identity = DeviceIdentity::generate().unwrap();
    let desktop = start_desktop(&dir, &desktop_identity);
    let phone = Arc::new(
        Phone::new(
            DeviceIdentity::generate().unwrap(),
            TrustStore::open(dir.path().join("phone.json")).unwrap(),
            LocalInfo::new("Pixel", Platform::Android),
        )
        .unwrap(),
    );
    let invite = desktop.open_pairing(vec![LOCALHOST]).unwrap();
    let (hub, mut events) = DesktopHub::spawn(
        desktop.clone(),
        config(),
        Outbox::open(dir.path().join("desktop-outbox")),
    );
    let (_, session) = phone.pair_with_invite(&invite).await.unwrap();
    let link = PhoneLink::spawn_paired(
        phone.clone(),
        config(),
        false,
        Outbox::open(dir.path().join("phone-outbox")),
        session,
    );
    assert!(matches!(next(&mut events).await, DesktopEvent::Paired(_)));
    status_becomes(&link, connected).await;

    // Confirmed while connected: data flows on the same connection.
    desktop.confirm(&phone.id()).unwrap();
    link.send(feature_message("after pairing"));
    match next(&mut events).await {
        DesktopEvent::Message { envelope, .. } => {
            assert_eq!(envelope.body, Some(feature_message("after pairing")));
        }
        other => panic!("expected the message, got {other:?}"),
    }
    assert_eq!(hub.connected(), vec![phone.id()]);
    hub.shutdown();
}

/// The phone dials while the desktop is down and gives up after its
/// per-address timeout; the desktop starts just before that, so the first
/// packet it gets from that attempt is the phone's close. Not a failure.
#[tokio::test]
async fn an_attempt_the_phone_gave_up_on_is_not_a_failure() {
    let world = World::paired().await;
    world.hub.shutdown();
    let free = std::net::UdpSocket::bind((LOCALHOST, 0)).unwrap();
    let addr = free.local_addr().unwrap();
    drop(free);
    let phone = world.phone.clone();
    let desktop_id = world.desktop_id();
    let attempt = tokio::spawn(async move { phone.reconnect(desktop_id, &[addr], &[]).await });

    tokio::time::sleep(Duration::from_millis(3600)).await;
    let copy = DeviceIdentity::from_parts(
        world.desktop_identity.cert_der().to_vec(),
        world.desktop_identity.key_der().to_vec(),
    )
    .unwrap();
    let desktop = Arc::new(
        Desktop::bind(
            copy,
            TrustStore::open(world.dir.path().join("desktop.json")).unwrap(),
            LocalInfo::new("Kim's laptop", Platform::Linux),
            addr,
        )
        .unwrap(),
    );
    let (hub, mut events) = DesktopHub::spawn(
        desktop,
        config(),
        Outbox::open(world.dir.path().join("desktop-outbox")),
    );
    assert!(attempt.await.unwrap().is_err(), "the phone gave up on it");
    let quiet = tokio::time::timeout(Duration::from_secs(1), events.recv()).await;
    assert!(quiet.is_err(), "unexpected event: {quiet:?}");

    // The next attempt goes through as usual.
    world
        .phone
        .reconnect(desktop_id, &[addr], &[])
        .await
        .unwrap();
    assert!(matches!(
        next(&mut events).await,
        DesktopEvent::Connected { .. }
    ));
    hub.shutdown();
}

#[tokio::test]
async fn screen_off_slows_the_heartbeat_without_dropping() {
    let mut world = World::paired().await;
    let link = world.link();
    status_becomes(&link, connected).await;
    next(&mut world.events).await;

    link.set_screen_on(false);
    // Longer than the active dead-after (400 ms): the desktop must have switched
    // to the idle profile, or it would have dropped the phone.
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(connected(&link.status()));
    assert!(world.events.try_recv().is_err(), "no disconnect expected");
}

#[tokio::test]
async fn screen_on_after_a_quiet_spell_keeps_the_link() {
    let mut world = World::paired().await;
    let link = world.link();
    status_becomes(&link, connected).await;
    next(&mut world.events).await;

    link.set_screen_on(false);
    // Quiet for longer than the active dead-after (400 ms) but well within
    // the idle one: switching back mustn't judge that silence by the active
    // limit and drop a healthy link.
    tokio::time::sleep(Duration::from_millis(1000)).await;
    link.set_screen_on(true);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(connected(&link.status()));
    assert!(world.events.try_recv().is_err(), "no disconnect expected");
}

#[tokio::test]
async fn unpair_from_the_desktop_reaches_the_phone() {
    let mut world = World::paired().await;
    let link = world.link();
    status_becomes(&link, connected).await;
    let DesktopEvent::Connected { peer, .. } = next(&mut world.events).await else {
        panic!("expected Connected");
    };

    world.hub.unpair(&peer);
    status_becomes(&link, |s| *s == LinkStatus::Unpaired).await;
    assert!(
        world.phone.trusted_peers().is_empty(),
        "phone forgot the desktop"
    );
    assert!(matches!(
        next(&mut world.events).await,
        DesktopEvent::Unpaired { .. }
    ));
    assert!(world.hub.desktop().trusted_peers().is_empty());
}

#[tokio::test]
async fn unpair_from_the_phone_reaches_the_desktop() {
    let mut world = World::paired().await;
    let link = world.link();
    status_becomes(&link, connected).await;
    next(&mut world.events).await;

    link.unpair();
    status_becomes(&link, |s| *s == LinkStatus::Unpaired).await;
    assert!(world.phone.trusted_peers().is_empty());
    let event = next(&mut world.events).await;
    assert!(matches!(event, DesktopEvent::Unpaired { .. }), "{event:?}");
    assert!(
        world.hub.desktop().trusted_peers().is_empty(),
        "desktop forgot the phone on its own"
    );
}

#[tokio::test]
async fn unpaired_while_away_shows_as_refused_until_forgotten() {
    let mut world = World::paired().await;
    let link = world.link();
    status_becomes(&link, connected).await;
    next(&mut world.events).await;

    // Phone out of range; meanwhile the user unpairs it on the desktop.
    world.proxy.set_black_hole(true);
    status_becomes(&link, |s| matches!(s, LinkStatus::Searching { .. })).await;
    world.hub.desktop().forget(&world.phone.id()).unwrap();

    // Back in range: the desktop refuses it. A refusal is no proof, so the
    // phone says so but keeps the desktop until the user forgets it.
    world.proxy.set_black_hole(false);
    link.nudge();
    status_becomes(&link, |s| *s == LinkStatus::Refused).await;
    assert_eq!(world.phone.trusted_peers().len(), 1);

    link.unpair();
    status_becomes(&link, |s| *s == LinkStatus::Unpaired).await;
    assert!(world.phone.trusted_peers().is_empty());
}

/// A QUIC server that isn't the desktop, as anyone on the network can run (and
/// announce under the desktop's ID): it turns the phone down with a TLS alert
/// (no common ALPN) before showing any certificate.
fn start_impostor() -> quinn::Endpoint {
    #[derive(Debug)]
    struct AnyPhone;
    impl PeerPolicy for AnyPhone {
        fn allow(&self, _: &DeviceId) -> bool {
            true
        }
    }
    let identity = DeviceIdentity::generate().unwrap();
    let mut tls = tls::server_config(&identity, Arc::new(AnyPhone)).unwrap();
    tls.alpn_protocols = vec![b"not-tawam".to_vec()];
    let quic = quinn::crypto::rustls::QuicServerConfig::try_from(tls).unwrap();
    let endpoint = quinn::Endpoint::server(
        quinn::ServerConfig::with_crypto(Arc::new(quic)),
        SocketAddr::new(LOCALHOST, 0),
    )
    .unwrap();
    let accepting = endpoint.clone();
    tokio::spawn(async move {
        while let Some(incoming) = accepting.accept().await {
            let _ = incoming.await;
        }
    });
    endpoint
}

#[tokio::test]
async fn a_forged_refusal_keeps_the_pairing_and_the_outbox() {
    let mut world = World::paired().await;
    let impostor = start_impostor();
    let impostor_addr = impostor.local_addr().unwrap();
    // Without a link, the phone's own check: the impostor's alert reads as a refusal.
    world.proxy.retarget(impostor_addr);
    let err = world
        .phone
        .connect(world.proxy.addr, world.desktop_id())
        .await
        .unwrap_err();
    assert!(matches!(err, TransportError::Refused), "{err:?}");

    let link = world.link();
    link.send_reliable(feature_message("reply")).unwrap();
    status_becomes(&link, |s| *s == LinkStatus::Refused).await;
    // It keeps trying, and stays "refused" without forgetting anything.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(link.status(), LinkStatus::Refused);
    assert_eq!(world.phone.trusted_peers().len(), 1);
    assert_eq!(world.phone_outbox.pending(&world.desktop_id()).len(), 1);

    // The desktop answers again: connected, and the queued message goes out.
    world
        .proxy
        .retarget(world.hub.desktop().local_addr().unwrap());
    link.nudge();
    status_becomes(&link, connected).await;
    let envelope = next_message(&mut world.events).await;
    assert_eq!(envelope.body, Some(feature_message("reply")));
}

#[tokio::test]
async fn a_refusal_at_one_address_doesnt_hide_the_desktop_at_another() {
    let world = World::paired().await;
    let impostor = start_impostor();
    // The remembered address now leads to the impostor; the desktop's own
    // address is typed in, so it comes next.
    world.proxy.retarget(impostor.local_addr().unwrap());
    let desktop = world.hub.desktop().local_addr().unwrap();
    let session = world
        .phone
        .reconnect(world.desktop_id(), &[desktop], &[])
        .await
        .unwrap();
    assert_eq!(session.peer(), world.desktop_id());
}

/// Anyone who can reach the desktop can make attempts fail, as often as they
/// like; each failure would be a line in its log. One address gets one
/// report a minute, not one per attempt.
#[tokio::test]
async fn failed_attempts_from_one_address_are_reported_once_a_minute() {
    let mut world = World::paired().await;
    world.hub.desktop().forget(&world.phone.id()).unwrap();
    for _ in 0..5 {
        let attempt = world
            .phone
            .reconnect(world.desktop_id(), &[world.proxy.addr], &[])
            .await;
        assert!(
            matches!(attempt, Err(TransportError::Refused)),
            "{attempt:?}"
        );
    }
    let event = next(&mut world.events).await;
    assert!(
        matches!(event, DesktopEvent::ConnectionFailed { .. }),
        "{event:?}"
    );
    let quiet = tokio::time::timeout(Duration::from_secs(1), world.events.recv()).await;
    assert!(quiet.is_err(), "unexpected event: {quiet:?}");
}

#[tokio::test]
async fn shutdown_closes_cleanly() {
    let mut world = World::paired().await;
    let link = world.link();
    status_becomes(&link, connected).await;
    next(&mut world.events).await;

    link.shutdown().await;
    assert!(matches!(
        next(&mut world.events).await,
        DesktopEvent::Disconnected { .. }
    ));
}

#[tokio::test]
async fn queued_messages_arrive_after_reconnect_both_ways() {
    let mut world = World::paired().await;
    let mut link = world.link();
    status_becomes(&link, connected).await;
    let DesktopEvent::Connected { peer, .. } = next(&mut world.events).await else {
        panic!("expected Connected");
    };

    // Out of range: both sides queue must-deliver messages.
    world.proxy.set_black_hole(true);
    status_becomes(&link, |s| matches!(s, LinkStatus::Searching { .. })).await;
    let first = link.send_reliable(feature_message("reply 1")).unwrap();
    link.send_reliable(feature_message("reply 2")).unwrap();
    let from_desktop = world
        .hub
        .send_reliable(&peer, feature_message("open this"))
        .unwrap();
    assert_eq!(world.phone_outbox.pending(&world.desktop_id()).len(), 2);

    // Back in range: everything arrives, in order, tagged for acking.
    world.proxy.set_black_hole(false);
    link.nudge();
    let envelope = next_message(&mut world.events).await;
    assert_eq!(envelope.body, Some(feature_message("reply 1")));
    assert_eq!(envelope.delivery_id, first.as_bytes());
    let envelope = next_message(&mut world.events).await;
    assert_eq!(envelope.body, Some(feature_message("reply 2")));
    let envelope = tokio::time::timeout(Duration::from_secs(5), link.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(envelope.body, Some(feature_message("open this")));
    assert_eq!(envelope.delivery_id, from_desktop.as_bytes());

    // Acks empty both outboxes.
    eventually("phone outbox empty", || {
        world.phone_outbox.pending(&world.desktop_id()).is_empty()
    })
    .await;
    eventually("desktop outbox empty", || {
        world.desktop_outbox.pending(&peer).is_empty()
    })
    .await;
}

#[tokio::test]
async fn a_resend_after_a_lost_ack_is_handed_on_once() {
    let mut world = World::paired().await;
    let peer = world.phone.id();

    // Queued earlier (say, before the app was killed). The desktop already
    // handed it on, but its ack never made it back.
    let id = world
        .phone_outbox
        .push(&world.desktop_id(), feature_message("reply"))
        .unwrap();
    world.desktop_outbox.mark_seen(&peer, id);

    let link = world.link();
    status_becomes(&link, connected).await;
    // The desktop acks the repeat without handing it on again.
    eventually("phone outbox empty", || {
        world.phone_outbox.pending(&world.desktop_id()).is_empty()
    })
    .await;
    link.send_reliable(feature_message("next")).unwrap();
    let envelope = next_message(&mut world.events).await;
    assert_eq!(envelope.body, Some(feature_message("next")));
}

#[tokio::test]
async fn unconfirmed_phone_messages_wait_for_confirmation() {
    let mut world = World::pair(false).await;
    let link = world.link();
    status_becomes(&link, connected).await;
    let DesktopEvent::Connected { peer, .. } = next(&mut world.events).await else {
        panic!("expected Connected");
    };
    assert!(
        world
            .hub
            .send_reliable(&peer, feature_message("no"))
            .is_err(),
        "nothing queued for an unconfirmed phone"
    );

    link.send_reliable(feature_message("reply")).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(world.events.try_recv().is_err(), "held until confirmed");
    assert_eq!(world.phone_outbox.pending(&world.desktop_id()).len(), 1);

    // Confirmed: the phone's resend (no ack yet) gets through, same connection.
    world.hub.desktop().confirm(&peer).unwrap();
    let envelope = next_message(&mut world.events).await;
    assert_eq!(envelope.body, Some(feature_message("reply")));
    eventually("phone outbox empty", || {
        world.phone_outbox.pending(&world.desktop_id()).is_empty()
    })
    .await;
}

#[tokio::test]
async fn unpairing_drops_queued_messages() {
    let mut world = World::paired().await;
    let link = world.link();
    status_becomes(&link, connected).await;
    let DesktopEvent::Connected { peer, .. } = next(&mut world.events).await else {
        panic!("expected Connected");
    };

    world.proxy.set_black_hole(true);
    status_becomes(&link, |s| matches!(s, LinkStatus::Searching { .. })).await;
    link.send_reliable(feature_message("reply")).unwrap();
    world
        .hub
        .send_reliable(&peer, feature_message("open this"))
        .unwrap();

    link.unpair();
    status_becomes(&link, |s| *s == LinkStatus::Unpaired).await;
    assert!(world.phone_outbox.pending(&world.desktop_id()).is_empty());

    // The desktop never heard, but unpairing it there drops its queue too.
    world.hub.unpair(&peer);
    eventually("desktop outbox empty", || {
        world.desktop_outbox.pending(&peer).is_empty()
    })
    .await;
    assert_eq!(
        std::fs::read_dir(world.dir.path().join("phone-outbox"))
            .map(|d| d.count())
            .unwrap_or(0),
        0
    );
}

#[tokio::test]
async fn bulk_streams_flow_both_ways() {
    let mut world = World::paired().await;
    let phone_id = world.phone.id();
    assert!(matches!(
        world.hub.open_bulk(&phone_id).await,
        Err(OpenBulkError::NotConnected)
    ));
    let mut link = world.link();
    let mut from_desktop = link.take_bulk().unwrap();
    status_becomes(&link, connected).await;
    let DesktopEvent::Connected { peer, .. } = next(&mut world.events).await else {
        panic!("expected Connected");
    };

    // Phone → desktop, with a control message going past while it's open.
    let data: Vec<u8> = (0..2_000_000u32).map(|i| i as u8).collect();
    let mut out = link.open_bulk().await.unwrap();
    out.write_all(&data[..1000]).await.unwrap();
    let DesktopEvent::Bulk {
        peer: from,
        mut stream,
    } = next(&mut world.events).await
    else {
        panic!("expected Bulk");
    };
    assert_eq!(from, peer);
    link.send(feature_message("meanwhile"));
    assert_eq!(
        next_message(&mut world.events).await.body,
        Some(feature_message("meanwhile"))
    );
    let rest = data[1000..].to_vec();
    let writer = tokio::spawn(async move {
        out.write_all(&rest).await.unwrap();
        out.finish().unwrap();
    });
    let got = stream.read_to_end(10_000_000).await.unwrap();
    writer.await.unwrap();
    assert_eq!(got, data);

    // Desktop → phone.
    let mut out = world.hub.open_bulk(&peer).await.unwrap();
    out.write_all(b"file bytes").await.unwrap();
    out.finish().unwrap();
    let mut stream = tokio::time::timeout(Duration::from_secs(5), from_desktop.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stream.read_to_end(1000).await.unwrap(), b"file bytes");
}

#[tokio::test]
async fn unconfirmed_phone_gets_no_bulk_streams() {
    let mut world = World::pair(false).await;
    let link = world.link();
    status_becomes(&link, connected).await;
    let DesktopEvent::Connected { peer, .. } = next(&mut world.events).await else {
        panic!("expected Connected");
    };
    assert!(matches!(
        world.hub.open_bulk(&peer).await,
        Err(OpenBulkError::NotConfirmed)
    ));
    let mut out = link.open_bulk().await.unwrap();
    out.write_all(b"unwanted").await.unwrap();
    let stopped = tokio::time::timeout(Duration::from_secs(5), out.stopped())
        .await
        .unwrap()
        .unwrap();
    assert!(stopped.is_some(), "the desktop stops the stream");
    assert!(
        world.events.try_recv().is_err(),
        "and the app never sees it"
    );
}

/// iOS can close the UDP socket while the app is suspended. Rebinding a
/// fresh one, then nudging, brings the link back. Android never rebinds.
#[tokio::test]
async fn link_reconnects_after_the_endpoint_rebinds() {
    let mut world = World::paired().await;
    let link = world.link();
    status_becomes(&link, connected).await;
    assert!(matches!(
        next(&mut world.events).await,
        DesktopEvent::Connected { .. }
    ));

    world.phone.rebind().expect("fresh socket");
    link.nudge();

    // Quinn migrates a live connection onto the new socket; if the old one
    // was already dead (iOS while suspended), the supervisor searches and
    // the nudge brings it back. Either way the link is usable again.
    status_becomes(&link, connected).await;
    link.send(feature_message("after-rebind"));
    let envelope = next_message(&mut world.events).await;
    match envelope.body {
        Some(Body::Hello(hello)) => assert_eq!(hello.device_name, "after-rebind"),
        other => panic!("expected the message after rebind, got {other:?}"),
    }
}
