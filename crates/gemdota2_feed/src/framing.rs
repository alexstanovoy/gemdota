//! What goes over a connection of its own for a page, where each frame is a message of a socket.
use crate::MatchError;
use dotaoss_proto::{
    MAX_PAYLOAD_LEN, PREAMBLE_LEN, ServerMsg, WIRE_PREAMBLE_MAGIC, check_preamble, decode_payload,
    encode_preamble,
};

/// Both sides begin a connection with the build that they are of.
#[derive(Default)]
pub(crate) struct Framing {
    is_preamble_sent: bool,
    is_preamble_verified: bool,
}

impl Framing {
    /// The first frame of this side, once.
    pub fn preamble(&mut self) -> Option<Vec<u8>> {
        let is_sent = std::mem::replace(&mut self.is_preamble_sent, true);
        let preamble = || encode_preamble(WIRE_PREAMBLE_MAGIC, dotaoss_core::BUILD_ID).to_vec();
        (!is_sent).then(preamble)
    }

    /// What the server says in a frame. Nothing in the first one, which tells its build.
    pub fn read(&mut self, frame: &[u8]) -> Result<Option<ServerMsg>, MatchError> {
        if !self.is_preamble_verified {
            let raw: &[u8; PREAMBLE_LEN] = frame
                .try_into()
                .map_err(|_| MatchError::PreambleLength { got: frame.len() })?;
            check_preamble(raw, WIRE_PREAMBLE_MAGIC, dotaoss_core::BUILD_ID)
                .map_err(MatchError::Preamble)?;
            self.is_preamble_verified = true;
            return Ok(None);
        }
        let (size, payload) = frame.split_first_chunk::<4>().ok_or(MatchError::Length)?;
        if payload.len() > MAX_PAYLOAD_LEN || u32::from_le_bytes(*size) as usize != payload.len() {
            return Err(MatchError::Length);
        }
        decode_payload(payload).map(Some).map_err(MatchError::Codec)
    }
}
