//! Two Tawam devices in one process, talking real QUIC over localhost:
//! pairing (QR and code), reconnecting, and every way trust should fail.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use tawam_core::Platform;
use tawam_core::identity::DeviceIdentity;
use tawam_core::pairing::code::PairingCode;
use tawam_core::pairing::invite::{PairingInvite, PairingSecret};
use tawam_core::protocol::v1::{Ping, Pong};
use tawam_core::protocol::{Body, ErrorCode, LocalInfo};
use tawam_core::transport::TransportError;
use tawam_core::transport::desktop::{Accepted, Desktop};
use tawam_core::transport::phone::Phone;
use tawam_core::trust::TrustStore;
use tempfile::TempDir;
use tokio::task::JoinHandle;

const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

struct World {
    _dir: TempDir,
    desktop: Arc<Desktop>,
    phone: Phone,
    desktop_addr: SocketAddr,
}

fn phone(dir: &TempDir, name: &str) -> Phone {
    Phone::new(
        DeviceIdentity::generate().unwrap(),
        TrustStore::open(dir.path().join(format!("{name}-peers.json"))).unwrap(),
        LocalInfo::new(name, Platform::Android),
    )
    .unwrap()
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let desktop = Desktop::bind(
        DeviceIdentity::generate().unwrap(),
        TrustStore::open(dir.path().join("desktop-peers.json")).unwrap(),
        LocalInfo::new("Kim's laptop", Platform::Linux),
        SocketAddr::new(LOCALHOST, 0),
    )
    .unwrap();
    let desktop_addr = desktop.local_addr().unwrap();
    let phone = phone(&dir, "Pixel");
    World {
        _dir: dir,
        desktop: Arc::new(desktop),
        phone,
        desktop_addr,
    }
}

/// Accepts one connection on the desktop in the background.
fn accept_one(desktop: &Arc<Desktop>) -> JoinHandle<Result<Accepted, TransportError>> {
    let desktop = desktop.clone();
    tokio::spawn(async move { desktop.accept().await.unwrap().establish().await })
}

async fn pair_by_qr(world: &World) -> (tawam_core::transport::session::Session, Accepted) {
    let invite = world.desktop.open_pairing(vec![LOCALHOST]).unwrap();
    let accepting = accept_one(&world.desktop);
    let (_, phone_session) = world.phone.pair_with_invite(&invite).await.unwrap();
    (phone_session, accepting.await.unwrap().unwrap())
}

#[tokio::test]
async fn qr_pairing_then_messages_flow_both_ways() {
    let world = world();
    let (mut phone_session, accepted) = pair_by_qr(&world).await;

    let Accepted::Paired { mut session, peer } = accepted else {
        panic!("expected a fresh pairing");
    };
    assert_eq!(peer.id, world.phone.id());
    assert_eq!(peer.name, "Pixel");
    assert_eq!(peer.platform, Platform::Android);
    assert!(!peer.confirmed, "desktop must ask the user to confirm");

    let desktop_on_phone = &world.phone.trusted_peers()[0];
    assert_eq!(desktop_on_phone.id, world.desktop.id());
    assert_eq!(desktop_on_phone.name, "Kim's laptop");
    assert!(
        desktop_on_phone.confirmed,
        "the phone user chose this desktop"
    );

    phone_session
        .send(Body::Ping(Ping { nonce: 42 }))
        .await
        .unwrap();
    assert_eq!(
        session.recv().await.unwrap().body,
        Some(Body::Ping(Ping { nonce: 42 }))
    );
    session.send(Body::Pong(Pong { nonce: 42 })).await.unwrap();
    assert_eq!(
        phone_session.recv().await.unwrap().body,
        Some(Body::Pong(Pong { nonce: 42 }))
    );
}

#[tokio::test]
async fn paired_phone_reconnects() {
    let world = world();
    pair_by_qr(&world).await;
    world.desktop.confirm(&world.phone.id()).unwrap();

    let accepting = accept_one(&world.desktop);
    let session = world
        .phone
        .connect(world.desktop_addr, world.desktop.id())
        .await
        .unwrap();
    assert_eq!(session.peer(), world.desktop.id());
    match accepting.await.unwrap().unwrap() {
        Accepted::Known { session, confirmed } => {
            assert!(confirmed);
            assert_eq!(session.peer(), world.phone.id());
            assert_eq!(session.peer_hello().device_name, "Pixel");
        }
        Accepted::Paired { .. } => panic!("should be a known phone"),
    }
}

#[tokio::test]
async fn unconfirmed_phone_connects_but_is_flagged() {
    let world = world();
    pair_by_qr(&world).await;

    let accepting = accept_one(&world.desktop);
    world
        .phone
        .connect(world.desktop_addr, world.desktop.id())
        .await
        .unwrap();
    assert!(matches!(
        accepting.await.unwrap().unwrap(),
        Accepted::Known {
            confirmed: false,
            ..
        }
    ));
}

#[tokio::test]
async fn qr_code_pairs_only_one_phone() {
    let world = world();
    let invite = world.desktop.open_pairing(vec![LOCALHOST]).unwrap();
    let accepting = accept_one(&world.desktop);
    world.phone.pair_with_invite(&invite).await.unwrap();
    accepting.await.unwrap().unwrap();

    // Someone who photographed the same QR code arrives second: refused at the
    // TLS handshake, because the window closed when the first phone paired.
    let late = phone(&world._dir, "Thief");
    let _accepting = accept_one(&world.desktop);
    assert!(late.pair_with_invite(&invite).await.is_err());
    assert_eq!(world.desktop.trusted_peers().len(), 1);
}

#[tokio::test]
async fn qr_pairing_also_closes_the_code_window() {
    let world = world();
    let code = world.desktop.open_code_pairing();
    pair_by_qr(&world).await;

    // Someone who read the code over the user's shoulder arrives after the
    // phone paired by QR: the session is over, so the code is dead too.
    let late = phone(&world._dir, "Thief");
    let typed = PairingCode::parse(code.as_str()).unwrap();
    let _accepting = accept_one(&world.desktop);
    assert!(
        late.pair_with_code(world.desktop_addr, &typed)
            .await
            .is_err()
    );
    assert_eq!(world.desktop.trusted_peers().len(), 1);
}

#[tokio::test]
async fn code_pairing_also_closes_the_qr_window() {
    let world = world();
    let code = world.desktop.open_code_pairing();
    let invite = world.desktop.open_pairing(vec![LOCALHOST]).unwrap();
    let typed = PairingCode::parse(code.as_str()).unwrap();
    let accepting = accept_one(&world.desktop);
    world
        .phone
        .pair_with_code(world.desktop_addr, &typed)
        .await
        .unwrap();
    accepting.await.unwrap().unwrap();

    let late = phone(&world._dir, "Thief");
    let _accepting = accept_one(&world.desktop);
    assert!(late.pair_with_invite(&invite).await.is_err());
    assert_eq!(world.desktop.trusted_peers().len(), 1);
}

#[tokio::test]
async fn closed_pairing_refuses_the_code_and_the_qr_code() {
    let world = world();
    let code = world.desktop.open_code_pairing();
    let invite = world.desktop.open_pairing(vec![LOCALHOST]).unwrap();
    world.desktop.close_pairing();

    let _accepting = accept_one(&world.desktop);
    let err = world.phone.pair_with_invite(&invite).await.unwrap_err();
    assert!(matches!(err, TransportError::Refused), "{err:?}");
    let typed = PairingCode::parse(code.as_str()).unwrap();
    let _accepting = accept_one(&world.desktop);
    let err = world
        .phone
        .pair_with_code(world.desktop_addr, &typed)
        .await
        .unwrap_err();
    assert!(matches!(err, TransportError::Refused), "{err:?}");
    assert!(world.desktop.trusted_peers().is_empty());
}

#[tokio::test]
async fn phone_refuses_a_desktop_with_the_wrong_id() {
    let world = world();
    let mut invite = world.desktop.open_pairing(vec![LOCALHOST]).unwrap();
    // A different desktop answering at the scanned address (spoofed or swapped).
    invite.desktop_id = DeviceIdentity::generate().unwrap().id();
    let _accepting = accept_one(&world.desktop);
    let err = world.phone.pair_with_invite(&invite).await.unwrap_err();
    assert!(matches!(err, TransportError::UnexpectedPeer), "{err:?}");
    assert!(world.phone.trusted_peers().is_empty());
}

#[tokio::test]
async fn unknown_phone_is_refused_outside_pairing() {
    let world = world();
    pair_by_qr(&world).await;
    world.desktop.forget(&world.phone.id()).unwrap();

    let _accepting = accept_one(&world.desktop);
    let err = world
        .phone
        .connect(world.desktop_addr, world.desktop.id())
        .await
        .unwrap_err();
    assert!(matches!(err, TransportError::Refused), "{err:?}");
}

#[tokio::test]
async fn phone_wont_connect_to_an_unpaired_desktop() {
    let world = world();
    let err = world
        .phone
        .connect(world.desktop_addr, world.desktop.id())
        .await
        .unwrap_err();
    assert!(matches!(err, TransportError::NotPaired));
}

#[tokio::test]
async fn code_pairing_works() {
    let world = world();
    let code = world.desktop.open_code_pairing();
    let typed = PairingCode::parse(code.as_str()).unwrap();
    let accepting = accept_one(&world.desktop);

    let (peer, _session) = world
        .phone
        .pair_with_code(world.desktop_addr, &typed)
        .await
        .unwrap();
    assert_eq!(peer.id, world.desktop.id());
    assert!(matches!(
        accepting.await.unwrap().unwrap(),
        Accepted::Paired { .. }
    ));
}

#[tokio::test]
async fn wrong_codes_fail_then_lock_out() {
    let world = world();
    let code = world.desktop.open_code_pairing();
    let wrong = PairingCode::parse(if code.as_str() == "000000" {
        "000001"
    } else {
        "000000"
    })
    .unwrap();

    for (attempt, expected) in [
        (1, ErrorCode::PairingFailed),
        (2, ErrorCode::PairingFailed),
        (3, ErrorCode::PairingRateLimited),
    ] {
        let accepting = accept_one(&world.desktop);
        let err = world
            .phone
            .pair_with_code(world.desktop_addr, &wrong)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, TransportError::Remote { code, .. } if *code == expected),
            "attempt {attempt}: {err:?}"
        );
        assert!(accepting.await.unwrap().is_err());
    }

    // Even the right code is refused now; the window no longer admits unknown phones.
    let right = PairingCode::parse(code.as_str()).unwrap();
    let _accepting = accept_one(&world.desktop);
    assert!(
        world
            .phone
            .pair_with_code(world.desktop_addr, &right)
            .await
            .is_err()
    );
    assert!(world.desktop.trusted_peers().is_empty());
}

#[tokio::test]
async fn unknown_phone_is_refused_when_no_pairing_window_is_open() {
    let world = world();
    // A well-formed invite for this desktop that it never issued.
    let invite = PairingInvite {
        hosts: vec![LOCALHOST],
        port: world.desktop_addr.port(),
        desktop_id: world.desktop.id(),
        secret: PairingSecret::generate(),
        name: "Kim's laptop".into(),
    };
    let _accepting = accept_one(&world.desktop);
    let err = world.phone.pair_with_invite(&invite).await.unwrap_err();
    assert!(matches!(err, TransportError::Refused), "{err:?}");
}

#[tokio::test]
async fn unpair_reaches_the_desktop() {
    let world = world();
    let (phone_session, accepted) = pair_by_qr(&world).await;
    let Accepted::Paired { mut session, .. } = accepted else {
        panic!("expected a fresh pairing");
    };

    world.phone.unpair(phone_session).await.unwrap();
    assert!(world.phone.trusted_peers().is_empty());
    match session.recv().await.unwrap().body {
        Some(Body::Unpair(_)) => {
            world.desktop.forget(&session.peer()).unwrap();
        }
        other => panic!("expected Unpair, got {other:?}"),
    }
    assert!(world.desktop.trusted_peers().is_empty());
}

#[tokio::test]
async fn pairing_remembers_where_the_desktop_was() {
    let world = world();
    pair_by_qr(&world).await;
    let last = world.phone.trusted_peers()[0]
        .last_addr
        .expect("address recorded");
    assert_eq!(last.port(), world.desktop_addr.port());
    assert_eq!(normalize(last.ip()), LOCALHOST);
}

#[tokio::test]
async fn reconnect_skips_a_stale_address() {
    let dir = tempfile::tempdir().unwrap();
    let identity = DeviceIdentity::generate().unwrap();
    let copy = |i: &DeviceIdentity| {
        DeviceIdentity::from_parts(i.cert_der().to_vec(), i.key_der().to_vec()).unwrap()
    };
    let bind = |identity| {
        Arc::new(
            Desktop::bind(
                identity,
                TrustStore::open(dir.path().join("desktop-peers.json")).unwrap(),
                LocalInfo::new("Kim's laptop", Platform::Linux),
                SocketAddr::new(LOCALHOST, 0),
            )
            .unwrap(),
        )
    };
    let phone = phone(&dir, "Pixel");

    // Pair, confirm, then the desktop restarts on a different port.
    let desktop = bind(copy(&identity));
    let invite = desktop.open_pairing(vec![LOCALHOST]).unwrap();
    let accepting = accept_one(&desktop);
    phone.pair_with_invite(&invite).await.unwrap();
    accepting.await.unwrap().unwrap();
    desktop.confirm(&phone.id()).unwrap();
    let old_addr = desktop.local_addr().unwrap();
    desktop.close();
    drop(desktop);

    let desktop = bind(identity);
    let new_addr = desktop.local_addr().unwrap();
    assert_ne!(old_addr, new_addr);
    let accepting = accept_one(&desktop);

    // The remembered (now dead) address is tried first, then the one mDNS found.
    let session = phone
        .reconnect(desktop.id(), &[], &[new_addr])
        .await
        .unwrap();
    assert_eq!(session.peer(), desktop.id());
    assert!(matches!(
        accepting.await.unwrap().unwrap(),
        Accepted::Known {
            confirmed: true,
            ..
        }
    ));
    let last = phone.trusted_peers()[0].last_addr.unwrap();
    assert_eq!(last.port(), new_addr.port(), "last address updated");
}

#[tokio::test]
async fn reconnect_tries_every_address_then_reports_a_refusal() {
    let world = world();
    pair_by_qr(&world).await;
    world.desktop.forget(&world.phone.id()).unwrap();
    // A refusal is no proof it's the desktop, so the remembered address
    // refusing doesn't stop the announced one being tried: both are refused.
    let desktop = world.desktop.clone();
    let _accepting = tokio::spawn(async move {
        while let Some(incoming) = desktop.accept().await {
            let _ = incoming.establish().await;
        }
    });
    let started = std::time::Instant::now();
    let err = world
        .phone
        .reconnect(world.desktop.id(), &[], &[world.desktop_addr])
        .await
        .unwrap_err();
    assert!(matches!(err, TransportError::Refused), "{err:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
}

/// A dual-stack socket may report IPv4 peers as IPv4-mapped IPv6.
fn normalize(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

#[tokio::test]
async fn reconnect_skips_another_desktop_at_the_old_address() {
    let dir = tempfile::tempdir().unwrap();
    let identity = DeviceIdentity::generate().unwrap();
    let copy = |i: &DeviceIdentity| {
        DeviceIdentity::from_parts(i.cert_der().to_vec(), i.key_der().to_vec()).unwrap()
    };
    let bind = |identity, file: &str, addr| {
        Desktop::bind(
            identity,
            TrustStore::open(dir.path().join(file)).unwrap(),
            LocalInfo::new("Kim's laptop", Platform::Linux),
            addr,
        )
        .map(Arc::new)
    };
    let phone = phone(&dir, "Pixel");

    let desktop = bind(
        copy(&identity),
        "desktop.json",
        SocketAddr::new(LOCALHOST, 0),
    )
    .unwrap();
    let invite = desktop.open_pairing(vec![LOCALHOST]).unwrap();
    let accepting = accept_one(&desktop);
    phone.pair_with_invite(&invite).await.unwrap();
    accepting.await.unwrap().unwrap();
    desktop.confirm(&phone.id()).unwrap();
    let old_addr = desktop.local_addr().unwrap();
    desktop.close();
    drop(desktop);

    // Another Tawam desktop takes over the remembered address (say, DHCP handed
    // out our desktop's old IP); ours comes back somewhere else.
    let mut other = None;
    for _ in 0..50 {
        match bind(DeviceIdentity::generate().unwrap(), "other.json", old_addr) {
            Ok(d) => {
                other = Some(d);
                break;
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    }
    let other = other.expect("old port becomes free");
    let _other_accepting = accept_one(&other);
    let desktop = bind(identity, "desktop.json", SocketAddr::new(LOCALHOST, 0)).unwrap();
    let accepting = accept_one(&desktop);

    // The pin rejects the stranger at the old address, and the search moves on.
    let session = phone
        .reconnect(desktop.id(), &[], &[desktop.local_addr().unwrap()])
        .await
        .unwrap();
    assert_eq!(session.peer(), desktop.id());
    accepting.await.unwrap().unwrap();
}
