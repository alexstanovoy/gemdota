include!("../../../tools/product_guard.rs");

use bota_client_core::{DEFAULT_IO_TIMEOUT, Link, Redial, Transport};
use gemdota2_engine::api::{HostTime, Input};
use gemdota2_feed::Wire;
use std::io;
use std::time::Instant;

#[expect(clippy::disallowed_methods, reason = "native monotonic clock port")]
fn stamp(origin: Instant) -> HostTime {
    HostTime::measured(origin.elapsed())
}

#[expect(clippy::disallowed_methods, reason = "native process origin")]
fn main() -> io::Result<()> {
    let [address, name]: [String; 2] = std::env::args()
        .skip(1)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| io::Error::other("usage: gemdota2_native ADDRESS NAME"))?;
    let mut link = Link::connect(&address, DEFAULT_IO_TIMEOUT)?.with_redial(Redial::OFF);
    let origin = Instant::now();
    let mut wire = Wire::new(stamp(origin));
    let error = |cause| io::Error::other(format!("lobby connection failed: {cause:?}"));
    wire.input(Input::Connect(name)).map_err(error)?;
    wire.send_all(|msg| link.send(msg))?;
    for _ in 0..bota_client_core::MAX_MESSAGES_BEFORE_MATCH_START {
        let message = link
            .recv()?
            .ok_or_else(|| io::Error::other("server closed before lobby"))?;
        *wire.clock_mut() = stamp(origin);
        wire.receive(message).map_err(error)?;
        wire.send_all(|msg| link.send(msg))?;
        let lobby = wire.app().lobby();
        if !lobby.seats.is_empty() {
            println!(
                "DotaOSS {:?} seated at {:?} of {}",
                wire.app().phase(),
                lobby.slot,
                lobby.seats.len()
            );
            return Ok(());
        }
    }
    Err(io::Error::other("lobby message limit exceeded"))
}

const _: () = assert!(
    !cfg!(gemdota_product) || (gemdota2_engine::api::PRODUCT_SAFE && gemdota2_render::PRODUCT_SAFE),
    "DotaOSS product cannot contain test features"
);
