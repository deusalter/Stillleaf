//! Discord's IPC framing (`DiscordRPCFrame`, `DiscordRPCFrameParser`): a little-endian `u32` opcode,
//! a little-endian `u32` payload length, then that many bytes of JSON.

/// The largest payload the parser accepts; anything bigger is treated as a corrupt stream.
pub const MAXIMUM_PAYLOAD_BYTES: usize = 1_048_576;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opcode {
    Handshake = 0,
    Frame = 1,
    Close = 2,
    Ping = 3,
    Pong = 4,
}

impl Opcode {
    pub fn from_raw(raw: u32) -> Option<Self> {
        Some(match raw {
            0 => Opcode::Handshake,
            1 => Opcode::Frame,
            2 => Opcode::Close,
            3 => Opcode::Ping,
            4 => Opcode::Pong,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub opcode: Opcode,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn new(opcode: Opcode, payload: impl Into<Vec<u8>>) -> Self {
        Frame {
            opcode,
            payload: payload.into(),
        }
    }

    pub fn encoded(&self) -> Vec<u8> {
        let mut result = Vec::with_capacity(8 + self.payload.len());
        result.extend_from_slice(&(self.opcode as u32).to_le_bytes());
        result.extend_from_slice(&(self.payload.len() as u32).to_le_bytes());
        result.extend_from_slice(&self.payload);
        result
    }
}

/// Reassembles frames from reads of any size, including partial headers and several frames at once.
#[derive(Debug, Default)]
pub struct FrameParser {
    buffer: Vec<u8>,
}

impl FrameParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// The complete frames now available. An unknown opcode or an oversized length discards
    /// everything buffered, as the Mac does: the stream can no longer be trusted.
    pub fn append(&mut self, data: &[u8]) -> Vec<Frame> {
        self.buffer.extend_from_slice(data);
        let mut frames = vec![];
        while self.buffer.len() >= 8 {
            let raw = u32::from_le_bytes(self.buffer[0..4].try_into().unwrap());
            let length = u32::from_le_bytes(self.buffer[4..8].try_into().unwrap()) as usize;
            let Some(opcode) = Opcode::from_raw(raw).filter(|_| length <= MAXIMUM_PAYLOAD_BYTES)
            else {
                self.buffer = Vec::new();
                return frames;
            };
            if self.buffer.len() < 8 + length {
                return frames;
            }
            let payload = self.buffer[8..8 + length].to_vec();
            self.buffer.drain(..8 + length);
            frames.push(Frame { opcode, payload });
        }
        frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_handles_partial_header_and_payload() {
        let frame = Frame::new(Opcode::Frame, br#"{"evt":"READY"}"#.to_vec());
        let encoded = frame.encoded();
        let mut parser = FrameParser::new();

        assert_eq!(parser.append(&encoded[..5]), vec![]);
        assert_eq!(parser.append(&encoded[5..11]), vec![]);
        assert_eq!(parser.append(&encoded[11..]), vec![frame]);
    }

    #[test]
    fn parser_handles_partial_chunks_containing_multiple_frames() {
        let first = Frame::new(Opcode::Ping, b"one".to_vec());
        let second = Frame::new(Opcode::Pong, b"two".to_vec());
        let wire = [first.encoded(), second.encoded()].concat();
        let mut parser = FrameParser::new();

        assert_eq!(parser.append(&wire[..10]), vec![]);
        assert_eq!(parser.append(&wire[10..17]), vec![first]);
        assert_eq!(parser.append(&wire[17..]), vec![second]);
    }

    #[test]
    fn encoding_is_little_endian_opcode_then_length() {
        let encoded = Frame::new(Opcode::Close, b"{}".to_vec()).encoded();
        assert_eq!(encoded, vec![2, 0, 0, 0, 2, 0, 0, 0, b'{', b'}']);
    }

    #[test]
    fn unknown_opcode_or_oversized_length_discards_the_buffer() {
        let mut parser = FrameParser::new();
        let mut bad = vec![9, 0, 0, 0, 0, 0, 0, 0];
        bad.extend(Frame::new(Opcode::Ping, b"x".to_vec()).encoded());
        assert_eq!(parser.append(&bad), vec![]);
        // Nothing from the corrupt read survives into the next one.
        let good = Frame::new(Opcode::Ping, b"y".to_vec());
        assert_eq!(parser.append(&good.encoded()), vec![good]);

        let mut huge = vec![1, 0, 0, 0];
        huge.extend(((MAXIMUM_PAYLOAD_BYTES + 1) as u32).to_le_bytes());
        assert_eq!(parser.append(&huge), vec![]);
        let after = Frame::new(Opcode::Pong, b"z".to_vec());
        assert_eq!(parser.append(&after.encoded()), vec![after]);
    }
}
