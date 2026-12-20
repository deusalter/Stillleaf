//! Discord's local transport on Windows: the named pipes `\\.\pipe\discord-ipc-0` through `-9`, the
//! Windows counterpart of the Mac's `discord-ipc-N` Unix sockets.

use std::io::{self, Read, Write};

use crate::presence::{Connector, Stream};

/// Finds the first Discord pipe that accepts a connection.
#[derive(Clone, Copy, Debug, Default)]
pub struct PipeConnector;

impl Connector for PipeConnector {
    fn connect(&mut self) -> Option<Box<dyn Stream>> {
        #[cfg(windows)]
        {
            (0..10).find_map(|index| {
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(format!(r"\\.\pipe\discord-ipc-{index}"))
                    .ok()
                    .map(|file| Box::new(Pipe(file)) as Box<dyn Stream>)
            })
        }
        #[cfg(not(windows))]
        {
            None
        }
    }
}

/// A connected pipe whose reads never block: they take only what has already arrived.
pub struct Pipe(std::fs::File);

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match available(&self.0)? {
            None => Ok(0),
            Some(0) => Err(io::ErrorKind::WouldBlock.into()),
            Some(waiting) => {
                let limit = buf.len().min(waiting);
                self.0.read(&mut buf[..limit])
            }
        }
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// Bytes waiting in the pipe, or `None` once Discord has closed it.
#[cfg(windows)]
fn available(file: &std::fs::File) -> io::Result<Option<usize>> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, HANDLE};
    use windows::Win32::System::Pipes::PeekNamedPipe;

    let mut total = 0u32;
    // SAFETY: the handle belongs to `file`, which outlives the call; only the count is written.
    let peeked = unsafe {
        PeekNamedPipe(
            HANDLE(file.as_raw_handle()),
            None,
            0,
            None,
            Some(&mut total),
            None,
        )
    };
    match peeked {
        Ok(()) => Ok(Some(total as usize)),
        // The error carries an HRESULT, not the bare Win32 code.
        Err(error)
            if error.code() == ERROR_BROKEN_PIPE.to_hresult()
                || error.code() == ERROR_PIPE_NOT_CONNECTED.to_hresult() =>
        {
            Ok(None)
        }
        Err(error) => Err(io::Error::from(error)),
    }
}

#[cfg(not(windows))]
fn available(_file: &std::fs::File) -> io::Result<Option<usize>> {
    Ok(Some(0))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    use crate::frame::{Frame, FrameParser, Opcode};
    use std::time::{Duration, Instant};

    /// Needs the Discord app running on this PC: `cargo test -p stillleaf-discord -- --ignored`.
    /// It sends only a handshake with an application ID Discord rejects, so nothing is ever shown.
    #[test]
    #[ignore = "talks to the Discord app on this PC"]
    fn live_discord_answers_a_rejected_handshake_over_the_pipe() {
        let mut stream = PipeConnector.connect().expect("Discord is not running");
        let mut buffer = [0u8; 4096];
        let fresh = stream.read(&mut buffer);
        assert!(
            matches!(&fresh, Err(e) if e.kind() == io::ErrorKind::WouldBlock),
            "a fresh pipe reads without blocking: {fresh:?}"
        );
        let hello = Frame::new(Opcode::Handshake, crate::payload::handshake("1"));
        stream.write_all(&hello.encoded()).unwrap();
        let mut parser = FrameParser::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut frames = vec![];
        let mut closed = false;
        while Instant::now() < deadline && !closed {
            match stream.read(&mut buffer) {
                Ok(0) => closed = true,
                Ok(count) => frames.extend(parser.append(&buffer[..count])),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Err(e) => panic!("read failed: {e}"),
            }
        }
        let close = frames
            .iter()
            .find(|f| f.opcode == Opcode::Close)
            .unwrap_or_else(|| panic!("expected a close frame, got {frames:?}"));
        let object: serde_json::Value = serde_json::from_slice(&close.payload).unwrap();
        eprintln!("Discord said: {object}");
        assert!(crate::payload::diagnostic_message(&object).is_some());
        assert!(closed, "a closed pipe reads as end of stream");
    }
}
