//! Clipboard images over real links: each way on a bulk stream of its own,
//! bigger than a control frame, sorted apart from file streams.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use tawam_core::Platform;
use tawam_core::clipboard::{self, Bulk, Image};
use tawam_core::files;
use tawam_core::identity::DeviceIdentity;
use tawam_core::link::desktop::{DesktopEvent, DesktopHub};
use tawam_core::link::phone::{LinkStatus, PhoneLink};
use tawam_core::outbox::Outbox;
use tawam_core::protocol::{LocalInfo, v1};
use tawam_core::transport::desktop::Desktop;
use tawam_core::transport::framing::MAX_FRAME;
use tawam_core::transport::phone::Phone;
use tawam_core::trust::TrustStore;

const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

fn image(size: usize) -> Image {
    Image {
        mime: "image/png".into(),
        bytes: (0..size).map(|i| (i * 13 % 251) as u8).collect(),
    }
}

async fn in_time<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), future)
        .await
        .expect("in time")
}

#[tokio::test]
async fn images_go_both_ways_and_files_are_told_apart() {
    let dir = tempfile::tempdir().unwrap();
    let desktop = Arc::new(
        Desktop::bind(
            DeviceIdentity::generate().unwrap(),
            TrustStore::open(dir.path().join("desktop.json")).unwrap(),
            LocalInfo::new("Laptop", Platform::Linux),
            std::net::SocketAddr::new(LOCALHOST, 0),
        )
        .unwrap(),
    );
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
        Default::default(),
        Outbox::open(dir.path().join("d-outbox")),
    );
    let (peer, session) = phone.pair_with_invite(&invite).await.unwrap();
    desktop.confirm(&phone.id()).unwrap();
    let mut link = PhoneLink::spawn_paired(
        phone.clone(),
        Default::default(),
        false,
        Outbox::open(dir.path().join("p-outbox")),
        session,
    );
    assert_eq!(peer.id, desktop.id());
    let mut status = link.watch_status();
    in_time(status.wait_for(|s| matches!(s, LinkStatus::Connected { .. })))
        .await
        .unwrap();
    let mut phone_bulk = link.take_bulk().unwrap();

    // Phone → desktop, more than a control frame holds.
    // Sent while the desktop reads, as flow control holds back the rest.
    let sent = image(MAX_FRAME * 3);
    let stream = link.open_bulk().await.unwrap();
    let image_to_send = sent.clone();
    let sending =
        tokio::spawn(async move { clipboard::send_image(stream, &image_to_send, false).await });
    let stream = in_time(async {
        loop {
            if let Some(DesktopEvent::Bulk { stream, .. }) = events.recv().await {
                return stream;
            }
        }
    })
    .await;
    match in_time(clipboard::read_bulk(stream)).await {
        Some(Bulk::Image(got, manual)) => assert_eq!((got, manual), (sent, false)),
        _ => panic!("expected the image"),
    }
    sending.await.unwrap().unwrap();

    // Desktop → phone.
    let sent = image(1000);
    let stream = hub.open_bulk(&phone.id()).await.unwrap();
    clipboard::send_image(stream, &sent, true).await.unwrap();
    let stream = in_time(phone_bulk.recv()).await.unwrap();
    match in_time(clipboard::read_bulk(stream)).await {
        Some(Bulk::Image(got, manual)) => {
            assert_eq!((got, manual), (sent, true), "sent on purpose")
        }
        _ => panic!("expected the image"),
    }

    // A file's stream is handed on with its header, for the transfer engine.
    let mut stream = hub.open_bulk(&phone.id()).await.unwrap();
    let header = v1::BulkHeader {
        transfer_id: vec![7; 16],
        index: 1,
        offset: 0,
        ..Default::default()
    };
    files::write_header(&mut stream, &header).await.unwrap();
    let stream = in_time(phone_bulk.recv()).await.unwrap();
    match in_time(clipboard::read_bulk(stream)).await {
        Some(Bulk::File(got, _)) => assert_eq!(got, header),
        _ => panic!("expected a file's header"),
    }

    // An image of a type we don't sync is turned down.
    let odd = Image {
        mime: "image/tiff".into(),
        bytes: vec![1, 2, 3].into(),
    };
    clipboard::send_image(hub.open_bulk(&phone.id()).await.unwrap(), &odd, false)
        .await
        .unwrap();
    let stream = in_time(phone_bulk.recv()).await.unwrap();
    assert!(in_time(clipboard::read_bulk(stream)).await.is_none());
}
