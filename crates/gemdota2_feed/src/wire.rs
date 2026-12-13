//! The host supplies a clock and transports only complete bota frames.
//! Link implementations with their own framing can pass decoded messages.
use crate::{Fault, Session};
use bota_proto::{
    ClientMsg, CodecError, MAX_PAYLOAD_LEN, ServerMsg, decode_payload, encode_frame_to_vec,
};
use gemdota2_engine::api::{
    AppError, ClientApp, Clock, ClockError, ClockPort, Duration, Input, Instant, QueueError,
    Source, TickContext,
};

#[derive(Debug, PartialEq, Eq)]
pub enum WireError {
    Length,
    Codec(CodecError),
    Clock(ClockError),
    Queue(QueueError),
    App(AppError<Fault>),
}

pub struct Wire<P> {
    clock: Clock<P>,
    app: ClientApp<Session>,
    dispatched: Option<(Instant, Source)>,
}

impl<P: ClockPort> Wire<P> {
    pub fn new(port: P) -> Self {
        Self {
            clock: Clock::new(port),
            app: ClientApp::new(Session::default()),
            dispatched: None,
        }
    }
    pub fn app(&self) -> &ClientApp<Session> {
        &self.app
    }
    pub fn last_dispatch(&self) -> Option<Instant> {
        self.dispatched.map(|(at, _)| at)
    }
    pub fn clock_mut(&mut self) -> &mut P {
        self.clock.port_mut()
    }

    // An input may already be on the wire when its reply arrives on the
    // same coarse browser clock reading. Only advance to the next nanosecond
    // if source rank would otherwise put that reply before its cause.
    fn stamp(&mut self, source: Source) -> Result<Instant, WireError> {
        let raw = self.clock.now().map_err(WireError::Clock)?;
        let at = match self.dispatched {
            Some((last, rank)) if raw <= last && source < rank => last
                .after(Duration::from_nanos(1))
                .map_err(WireError::Clock)?,
            Some((last, _)) => raw.max(last),
            None => raw,
        };
        self.dispatched = Some((at, source));
        Ok(at)
    }

    pub fn input(&mut self, input: Input) -> Result<(), WireError> {
        let at = self.stamp(Source::Input)?;
        self.app.input(at, input).map_err(WireError::Queue)?;
        self.app.advance_to(at, |_| {}).map_err(WireError::App)
    }

    pub fn asset(&mut self, event: gemdota2_engine::api::AssetEvent) -> Result<(), WireError> {
        let source = if matches!(event, gemdota2_engine::api::AssetEvent::Mount(_)) {
            Source::Control
        } else {
            Source::Asset
        };
        let at = self.stamp(source)?;
        self.app.assets_event(at, event).map_err(WireError::Queue)?;
        self.app.advance_to(at, |_| {}).map_err(WireError::App)
    }

    pub fn receive(&mut self, message: ServerMsg) -> Result<(), WireError> {
        self.receive_with(message, |_| {})
    }

    /// Publish every completed tick and skipped edge to event consumers,
    /// including when a single callback catches up multiple old records.
    pub fn receive_with(
        &mut self,
        message: ServerMsg,
        on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), WireError> {
        let at = self.stamp(Source::Server)?;
        self.app.server(at, message).map_err(WireError::Queue)?;
        self.app.advance_to(at, on_tick).map_err(WireError::App)
    }

    pub fn frame(&mut self, frame: &[u8]) -> Result<(), WireError> {
        self.frame_with(frame, |_| {})
    }

    pub fn frame_with(
        &mut self,
        frame: &[u8],
        on_tick: impl FnMut(TickContext<'_>),
    ) -> Result<(), WireError> {
        let (size, payload) = frame.split_first_chunk::<4>().ok_or(WireError::Length)?;
        if payload.len() > MAX_PAYLOAD_LEN || u32::from_le_bytes(*size) as usize != payload.len() {
            return Err(WireError::Length);
        }
        self.receive_with(decode_payload(payload).map_err(WireError::Codec)?, on_tick)
    }

    /// A sink must retain its own partial-write offset. Resume only when a
    /// blocked sink can accept that frame. Abandon the stream on transport loss.
    pub fn send_all<E>(
        &mut self,
        mut write: impl FnMut(&ClientMsg) -> Result<(), E>,
    ) -> Result<(), E> {
        while self.app.send_next(|out| write(out.message()))?.is_some() {}
        Ok(())
    }

    pub fn next_frame(&mut self) -> Result<Option<Vec<u8>>, WireError> {
        self.app
            .send_next(|out| encode_frame_to_vec(out.message()).map_err(WireError::Codec))
    }
}
