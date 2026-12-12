//! The host supplies a clock and transports only complete bota frames.
//! Link implementations with their own framing can pass decoded messages.
use crate::{Fault, Session};
use bota_proto::{
    ClientMsg, CodecError, MAX_PAYLOAD_LEN, ServerMsg, decode_payload, encode_frame_to_vec,
};
use gemdota2_engine::api::{AppError, ClientApp, Clock, ClockError, ClockPort, Input, QueueError};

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
}

impl<P: ClockPort> Wire<P> {
    pub fn new(port: P) -> Self {
        Self {
            clock: Clock::new(port),
            app: ClientApp::new(Session::default()),
        }
    }
    pub fn app(&self) -> &ClientApp<Session> {
        &self.app
    }
    pub fn clock_mut(&mut self) -> &mut P {
        self.clock.port_mut()
    }

    pub fn input(&mut self, input: Input) -> Result<(), WireError> {
        let at = self.clock.now().map_err(WireError::Clock)?;
        self.app.input(at, input).map_err(WireError::Queue)?;
        self.app.advance_to(at, |_| {}).map_err(WireError::App)
    }

    pub fn receive(&mut self, message: ServerMsg) -> Result<(), WireError> {
        let at = self.clock.now().map_err(WireError::Clock)?;
        self.app.server(at, message).map_err(WireError::Queue)?;
        self.app.advance_to(at, |_| {}).map_err(WireError::App)
    }

    pub fn frame(&mut self, frame: &[u8]) -> Result<(), WireError> {
        let (size, payload) = frame.split_first_chunk::<4>().ok_or(WireError::Length)?;
        if payload.len() > MAX_PAYLOAD_LEN || u32::from_le_bytes(*size) as usize != payload.len() {
            return Err(WireError::Length);
        }
        self.receive(decode_payload(payload).map_err(WireError::Codec)?)
    }

    pub fn send_all<E>(
        &mut self,
        mut write: impl FnMut(&ClientMsg) -> Result<(), E>,
    ) -> Result<(), E> {
        while let Some(out) = self.app.pop_outgoing() {
            write(out.message())?;
        }
        Ok(())
    }

    pub fn next_frame(&mut self) -> Result<Option<Vec<u8>>, WireError> {
        self.app
            .pop_outgoing()
            .map(|out| encode_frame_to_vec(out.message()).map_err(WireError::Codec))
            .transpose()
    }
}
