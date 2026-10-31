//! Bytes a peer sends on the control stream: read frames until the end or an
//! error. Nothing may panic, and every message that decodes must encode and
//! decode back to itself.

#![no_main]

use std::pin::pin;
use std::task::{Context, Poll, Waker};

use libfuzzer_sys::fuzz_target;
use prost::Message;
use tawam_core::outbox::DeliveryId;
use tawam_core::protocol::Envelope;
use tawam_core::transport::framing::read_frame;

/// Runs a future that never waits (reading from a byte slice doesn't).
fn now<F: Future>(future: F) -> F::Output {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => output,
        Poll::Pending => unreachable!("reading a byte slice never waits"),
    }
}

fuzz_target!(|data: &[u8]| {
    let mut reader = data;
    while let Ok(Some(envelope)) = now(read_frame::<_, Envelope>(&mut reader)) {
        let again = Envelope::decode(envelope.encode_to_vec().as_slice()).expect("re-decodes");
        assert_eq!(again, envelope);
        let _ = DeliveryId::from_bytes(&envelope.delivery_id);
    }
});
