//! Optional Discord Rich Presence for Stillleaf on Windows, ported from the Mac's
//! `BooksPlatform/DiscordPresence.swift` and the sharing parts of `AppModel` (see `docs/DISCORD.md`).
//!
//! Stillleaf talks only to the Discord app on this PC, over its local IPC pipe. It never contacts
//! Discord's servers, signs in, or stores a token; the person supplies their own application ID.
//!
//! - `frame`: the IPC framing (opcode, length, JSON).
//! - `payload`: handshake, `SET_ACTIVITY` and clear payloads.
//! - `presence`: the connection, transport-agnostic and testable with an in-memory stream.
//! - `pipe`: the Windows transport, `\\.\pipe\discord-ipc-0` through `-9`.
//! - `sharing`: when to show what, using `ReadingPresencePolicy`.

pub mod frame;
pub mod payload;
pub mod pipe;
pub mod presence;
pub mod sharing;

pub use payload::ActivityContent;
pub use pipe::PipeConnector;
pub use presence::{Connector, DiscordPresence, PresenceCore, SharingConfig, Stream};
pub use sharing::{ReadingSample, SharingGlue};
