//! The connection to the local Discord client (`DiscordPresence`): handshake, `SET_ACTIVITY` with
//! acknowledgement, a 15-second publish limit, ping/pong, backed-off reconnects and clears.
//!
//! `PresenceCore` is the whole protocol, driven by `poll(now)` with an explicit clock so tests can run
//! it against an in-memory stream. `DiscordPresence` runs one on its own thread, sleeping until the
//! next deadline the core asks for, or forever when there is nothing to do.
//!
//! Streams are polled rather than waited on: a synchronous Windows pipe handle serialises I/O, so a
//! blocking read on one thread would stall every write on another. Reads therefore ask how much is
//! available first (`WouldBlock` when nothing is).

use std::io::{self, ErrorKind, Read, Write};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::frame::{Frame, FrameParser, Opcode};
use crate::payload::{self, ActivityContent};

/// The fewest seconds between two ordinary activity updates.
pub const PUBLISH_SPACING: Duration = Duration::from_secs(15);
const FIRST_RECONNECT: Duration = Duration::from_secs(1);
const LONGEST_RECONNECT: Duration = Duration::from_secs(30);
/// How often an open connection is read while an answer is expected, and while it is quiet.
const ATTENTIVE_READ: Duration = Duration::from_millis(100);
const QUIET_READ: Duration = Duration::from_secs(1);
/// A connection with nothing to show is closed after this, so an idle app does no work at all.
const IDLE_CLOSE: Duration = Duration::from_secs(10);

pub const STATUS_OFF: &str = "Discord sharing is off";
pub const STATUS_NEEDS_ID: &str = "Discord application ID needed";
pub const STATUS_CONNECTING: &str = "Connecting to Discord…";
pub const STATUS_NOT_RUNNING: &str = "Discord isn't running; retrying";
pub const STATUS_SENT: &str = "Discord activity sent; waiting for confirmation";
pub const STATUS_SHARED: &str = "Discord activity shared";
pub const STATUS_CLEARED: &str = "Discord activity cleared";

/// A connected byte stream. `read` returns `WouldBlock` when nothing has arrived and `Ok(0)` once the
/// peer has gone; `write` may accept only part of its buffer.
pub trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

/// Opens a new connection to Discord, or `None` when it is not running.
pub trait Connector: Send {
    fn connect(&mut self) -> Option<Box<dyn Stream>>;
}

impl<F: FnMut() -> Option<Box<dyn Stream>> + Send> Connector for F {
    fn connect(&mut self) -> Option<Box<dyn Stream>> {
        self()
    }
}

/// What the person has configured.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SharingConfig {
    pub enabled: bool,
    pub application_id: String,
    pub asset_key: String,
}

impl SharingConfig {
    pub fn needs_application_id(&self) -> bool {
        self.enabled && self.application_id.trim().is_empty()
    }
}

#[derive(Clone, Debug)]
struct Desired {
    content: ActivityContent,
    application_id: String,
    asset_key: String,
    publish_immediately: bool,
}

pub struct PresenceCore {
    connector: Box<dyn Connector>,
    pid: u32,
    status: String,
    desired: Option<Desired>,
    apply_pending: bool,
    stream: Option<Box<dyn Stream>>,
    connected_application_id: Option<String>,
    parser: FrameParser,
    outbound: Vec<u8>,
    ready: bool,
    last_publish: Option<Instant>,
    publish_at: Option<Instant>,
    reconnect_at: Option<Instant>,
    reconnect_delay: Duration,
    idle_close_at: Option<Instant>,
    pending_nonce: Option<String>,
    activity_may_be_visible: bool,
    transport_diagnostic: Option<String>,
    stopped: bool,
}

impl PresenceCore {
    pub fn new(connector: Box<dyn Connector>) -> Self {
        PresenceCore {
            connector,
            pid: std::process::id(),
            status: STATUS_OFF.to_owned(),
            desired: None,
            apply_pending: false,
            stream: None,
            connected_application_id: None,
            parser: FrameParser::new(),
            outbound: vec![],
            ready: false,
            last_publish: None,
            publish_at: None,
            reconnect_at: None,
            reconnect_delay: FIRST_RECONNECT,
            idle_close_at: None,
            pending_nonce: None,
            activity_may_be_visible: false,
            transport_diagnostic: None,
            stopped: false,
        }
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn is_connected(&self) -> bool {
        self.stream.is_some()
    }

    /// Records what should be shown; the next `poll` acts on it. `None`, sharing off, an excluded book
    /// or a missing application ID all clear the card.
    pub fn update(&mut self, content: Option<ActivityContent>, config: &SharingConfig) {
        if self.stopped {
            return;
        }
        let application_id = config.application_id.trim();
        match content.filter(|c| config.enabled && !c.book.sharing_excluded) {
            Some(content) if !application_id.is_empty() => {
                let begins_new_session = self
                    .desired
                    .as_ref()
                    .is_none_or(|d| d.application_id != application_id);
                let paused_changed = self
                    .desired
                    .as_ref()
                    .is_some_and(|d| d.content.paused != content.paused);
                self.desired = Some(Desired {
                    content,
                    application_id: application_id.to_owned(),
                    asset_key: config.asset_key.clone(),
                    publish_immediately: paused_changed,
                });
                // Ordinary ticks must not hide a useful state such as a rejection or a retry.
                if begins_new_session {
                    self.status = STATUS_CONNECTING.to_owned();
                    // A new session tries at once rather than waiting out an old backoff.
                    self.reconnect_at = None;
                }
            }
            _ => {
                self.desired = None;
                self.status = if config.needs_application_id() {
                    STATUS_NEEDS_ID
                } else {
                    STATUS_OFF
                }
                .to_owned();
            }
        }
        self.apply_pending = true;
    }

    pub fn clear(&mut self) {
        if self.stopped {
            return;
        }
        self.desired = None;
        self.status = STATUS_CLEARED.to_owned();
        self.apply_pending = true;
    }

    /// Clears the card, closes the connection and ignores everything after.
    pub fn shutdown(&mut self) {
        self.desired = None;
        self.status = STATUS_OFF.to_owned();
        self.stopped = true;
        self.reconnect_at = None;
        self.publish_at = None;
        self.clear_immediately(Instant::now());
        self.disconnect(false, None, Instant::now());
    }

    /// Does whatever is due and returns when it next needs to run (`None`: only when told to).
    pub fn poll(&mut self, now: Instant) -> Option<Instant> {
        if self.stopped {
            return None;
        }
        if std::mem::take(&mut self.apply_pending) {
            self.apply_latest(now);
        }
        if self.reconnect_at.is_some_and(|at| at <= now) {
            self.reconnect_at = None;
            self.apply_latest(now);
        }
        if self.publish_at.is_some_and(|at| at <= now) {
            self.publish_at = None;
            if let Some(desired) = self.desired.clone() {
                self.publish(&desired, now);
            }
        }
        if self.stream.is_some() {
            self.read_available(now);
            self.flush_outbound(now);
        }
        if self.idle_close_at.is_some_and(|at| at <= now) {
            self.idle_close_at = None;
            if self.desired.is_none() && self.outbound.is_empty() {
                self.disconnect(false, None, now);
            }
        }
        let reading = self.stream.is_some().then(|| {
            let attentive =
                !self.ready || self.pending_nonce.is_some() || !self.outbound.is_empty();
            now + if attentive {
                ATTENTIVE_READ
            } else {
                QUIET_READ
            }
        });
        [
            self.publish_at,
            self.reconnect_at,
            self.idle_close_at,
            reading,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn apply_latest(&mut self, now: Instant) {
        if self.stopped {
            return;
        }
        let Some(desired) = self.desired.clone() else {
            self.reconnect_at = None;
            self.clear_immediately(now);
            if self.stream.is_some() && self.idle_close_at.is_none() {
                self.idle_close_at = Some(now + IDLE_CLOSE);
            }
            return;
        };
        self.idle_close_at = None;
        if self.stream.is_some()
            && self.connected_application_id.as_deref() != Some(desired.application_id.as_str())
        {
            // A connection owns its activity: closing it clears that activity without ever mixing
            // a partly written frame for one application with another.
            self.disconnect(false, None, now);
        }
        if self.stream.is_none() {
            if self.reconnect_at.is_some() {
                return;
            }
            self.connect(&desired.application_id, now);
        }
        if !self.ready {
            return;
        }
        let due = if desired.publish_immediately {
            now
        } else {
            self.last_publish
                .map_or(now, |last| (last + PUBLISH_SPACING).max(now))
        };
        if due <= now {
            self.publish(&desired, now);
        } else {
            self.publish_at = Some(due);
        }
    }

    fn publish(&mut self, desired: &Desired, now: Instant) {
        if !self.ready {
            return;
        }
        self.publish_at = None;
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64());
        match payload::activity(
            &desired.content,
            &desired.application_id,
            &desired.asset_key,
            self.pid,
            now_unix,
        ) {
            Ok(prepared) => {
                self.pending_nonce = Some(prepared.nonce);
                self.activity_may_be_visible = true;
                self.transport_diagnostic = None;
                self.last_publish = Some(now);
                if let Some(d) = self.desired.as_mut() {
                    d.publish_immediately = false;
                }
                self.status = STATUS_SENT.to_owned();
                self.enqueue(Frame::new(Opcode::Frame, prepared.payload), now);
            }
            Err(_) => self.status = "Could not prepare Discord activity".to_owned(),
        }
    }

    fn clear_immediately(&mut self, now: Instant) {
        self.publish_at = None;
        self.pending_nonce = None;
        if !self.ready || !self.activity_may_be_visible {
            return;
        }
        // Unwritten output may be the tail of an activity frame; a clear frame cannot follow it
        // safely, but closing the connection clears its activity just the same.
        if !self.outbound.is_empty() {
            self.disconnect(false, None, now);
            return;
        }
        // Marked before sending, so repeated clears produce one frame.
        self.activity_may_be_visible = false;
        self.enqueue(Frame::new(Opcode::Frame, payload::clear(self.pid)), now);
    }

    fn connect(&mut self, application_id: &str, now: Instant) {
        // A new attempt replaces the previous peer diagnostic with its own result.
        self.transport_diagnostic = None;
        let Some(stream) = self.connector.connect() else {
            self.schedule_reconnect(now, STATUS_NOT_RUNNING);
            return;
        };
        self.stream = Some(stream);
        self.connected_application_id = Some(application_id.to_owned());
        self.parser = FrameParser::new();
        self.outbound.clear();
        self.ready = false;
        self.pending_nonce = None;
        self.activity_may_be_visible = false;
        self.status = STATUS_CONNECTING.to_owned();
        self.enqueue(
            Frame::new(Opcode::Handshake, payload::handshake(application_id)),
            now,
        );
    }

    fn read_available(&mut self, now: Instant) {
        let mut buffer = [0u8; 8192];
        loop {
            let Some(stream) = self.stream.as_mut() else {
                return;
            };
            match stream.read(&mut buffer) {
                Ok(0) => {
                    let status = self
                        .transport_diagnostic
                        .clone()
                        .unwrap_or_else(|| "Discord connection closed".to_owned());
                    self.disconnect(self.desired.is_some(), Some(status), now);
                    return;
                }
                Ok(count) => {
                    for frame in self.parser.append(&buffer[..count]) {
                        self.handle(frame, now);
                        if self.stream.is_none() {
                            return;
                        }
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.disconnect(
                        self.desired.is_some(),
                        Some("Discord connection lost".to_owned()),
                        now,
                    );
                    return;
                }
            }
        }
    }

    fn handle(&mut self, frame: Frame, now: Instant) {
        match frame.opcode {
            Opcode::Ping => self.enqueue(Frame::new(Opcode::Pong, frame.payload), now),
            Opcode::Close => {
                let status = serde_json::from_slice::<Value>(&frame.payload)
                    .ok()
                    .and_then(|o| payload::diagnostic_message(&o))
                    .map(|m| format!("Discord connection closed: {m}"))
                    .or_else(|| self.transport_diagnostic.clone())
                    .unwrap_or_else(|| "Discord connection closed".to_owned());
                self.disconnect(self.desired.is_some(), Some(status), now);
            }
            Opcode::Frame => {
                let Ok(object) = serde_json::from_slice::<Value>(&frame.payload) else {
                    return;
                };
                let event = object.get("evt").and_then(Value::as_str);
                if event == Some("READY") {
                    self.ready = true;
                    self.reconnect_delay = FIRST_RECONNECT;
                    if let Some(desired) = self.desired.clone() {
                        self.publish(&desired, now);
                    }
                } else if event == Some("ERROR") {
                    // An error for an older request can arrive while a newer one awaits its answer.
                    // Only a connection error (no nonce) or the current request may change the status.
                    if let Some(nonce) = payload::nonce_of(&object) {
                        if Some(nonce) != self.pending_nonce.as_deref() {
                            return;
                        }
                        self.pending_nonce = None;
                    }
                    let status = match payload::diagnostic_message(&object) {
                        Some(message) => format!("Discord rejected activity: {message}"),
                        None => "Discord rejected the activity update".to_owned(),
                    };
                    self.transport_diagnostic = Some(status.clone());
                    self.status = status;
                } else if object.get("cmd").and_then(Value::as_str) == Some("SET_ACTIVITY")
                    && payload::nonce_of(&object).is_some()
                    && payload::nonce_of(&object) == self.pending_nonce.as_deref()
                {
                    self.pending_nonce = None;
                    self.transport_diagnostic = None;
                    self.status = STATUS_SHARED.to_owned();
                }
            }
            Opcode::Handshake | Opcode::Pong => {}
        }
    }

    fn enqueue(&mut self, frame: Frame, now: Instant) {
        self.outbound.extend_from_slice(&frame.encoded());
        self.flush_outbound(now);
    }

    fn flush_outbound(&mut self, now: Instant) {
        while !self.outbound.is_empty() {
            let Some(stream) = self.stream.as_mut() else {
                return;
            };
            match stream.write(&self.outbound) {
                Ok(0) => break,
                Ok(written) => {
                    self.outbound.drain(..written);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(_) => break,
            }
        }
        if !self.outbound.is_empty() {
            self.disconnect(
                self.desired.is_some(),
                Some("Discord connection lost".to_owned()),
                now,
            );
        } else if let Some(stream) = self.stream.as_mut() {
            let _ = stream.flush();
        }
    }

    fn disconnect(&mut self, reconnect: bool, status: Option<String>, now: Instant) {
        if let Some(status) = status {
            self.transport_diagnostic = Some(status.clone());
            self.status = status;
        }
        // Dropping the stream closes it, which also clears its activity in Discord.
        self.stream = None;
        self.connected_application_id = None;
        self.ready = false;
        self.pending_nonce = None;
        self.activity_may_be_visible = false;
        self.outbound.clear();
        self.idle_close_at = None;
        if reconnect && !self.stopped {
            let status = self.status.clone();
            self.schedule_reconnect(now, &status);
        }
    }

    fn schedule_reconnect(&mut self, now: Instant, status: &str) {
        if self.desired.is_none() || self.stopped || self.reconnect_at.is_some() {
            return;
        }
        let delay = self.reconnect_delay;
        self.reconnect_delay = (delay * 2).min(LONGEST_RECONNECT);
        self.reconnect_at = Some(now + delay);
        if self.transport_diagnostic.is_none() {
            self.status = status.to_owned();
        }
    }
}

/// A `PresenceCore` on its own thread.
pub struct DiscordPresence {
    core: Arc<Mutex<PresenceCore>>,
    wake: Mutex<Option<Sender<()>>>,
}

impl DiscordPresence {
    pub fn start(connector: Box<dyn Connector>) -> io::Result<Self> {
        let core = Arc::new(Mutex::new(PresenceCore::new(connector)));
        let (wake, wakes) = channel::<()>();
        let worker = Arc::clone(&core);
        std::thread::Builder::new()
            .name("stillleaf-discord".into())
            .spawn(move || loop {
                let next = {
                    let mut core = worker.lock().unwrap();
                    if core.stopped {
                        break;
                    }
                    core.poll(Instant::now())
                };
                let outcome = match next {
                    Some(at) => wakes
                        .recv_timeout(at.saturating_duration_since(Instant::now()))
                        .map_err(|e| e == RecvTimeoutError::Disconnected),
                    None => wakes.recv().map_err(|_| true),
                };
                if outcome == Err(true) {
                    break;
                }
            })?;
        Ok(DiscordPresence {
            core,
            wake: Mutex::new(Some(wake)),
        })
    }

    fn wake(&self) {
        if let Some(wake) = self.wake.lock().unwrap().as_ref() {
            let _ = wake.send(());
        }
    }

    pub fn status(&self) -> String {
        self.core.lock().unwrap().status().to_owned()
    }

    pub fn update(&self, content: Option<ActivityContent>, config: &SharingConfig) {
        self.core.lock().unwrap().update(content, config);
        self.wake();
    }

    pub fn clear(&self) {
        self.core.lock().unwrap().clear();
        self.wake();
    }

    /// Clears and disconnects on the caller's thread, then lets the worker end.
    pub fn shutdown(&self) {
        self.core.lock().unwrap().shutdown();
        self.wake.lock().unwrap().take();
    }
}

impl Drop for DiscordPresence {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::payload::ActivityContent;
    use serde_json::json;
    use std::collections::VecDeque;
    use stillleaf_core::{BookRecord, SwiftDate};

    #[derive(Default)]
    struct Wire {
        to_server: VecDeque<u8>,
        to_client: VecDeque<u8>,
        closed: bool,
        /// Bytes the client may write before the "pipe" is full, when limited.
        capacity: Option<usize>,
    }

    /// The client end of an in-memory connection.
    struct Client(Arc<Mutex<Wire>>);

    impl Read for Client {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut wire = self.0.lock().unwrap();
            if wire.to_client.is_empty() {
                return if wire.closed {
                    Ok(0)
                } else {
                    Err(ErrorKind::WouldBlock.into())
                };
            }
            let count = buf.len().min(wire.to_client.len());
            for (slot, byte) in buf.iter_mut().zip(wire.to_client.drain(..count)) {
                *slot = byte;
            }
            Ok(count)
        }
    }

    impl Write for Client {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut wire = self.0.lock().unwrap();
            if wire.closed {
                return Err(ErrorKind::BrokenPipe.into());
            }
            let room = wire
                .capacity
                .map_or(buf.len(), |c| c.saturating_sub(wire.to_server.len()));
            if room == 0 {
                return Err(ErrorKind::WouldBlock.into());
            }
            let count = room.min(buf.len());
            wire.to_server.extend(&buf[..count]);
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for Client {
        fn drop(&mut self) {
            self.0.lock().unwrap().closed = true;
        }
    }

    /// Discord's end of an in-memory connection.
    #[derive(Clone)]
    pub(crate) struct Server {
        wire: Arc<Mutex<Wire>>,
        parser: Arc<Mutex<FrameParser>>,
        received: Arc<Mutex<VecDeque<Frame>>>,
    }

    impl Server {
        pub(crate) fn frames(&self) -> Vec<Frame> {
            let bytes: Vec<u8> = self.wire.lock().unwrap().to_server.drain(..).collect();
            let mut received = self.received.lock().unwrap();
            received.extend(self.parser.lock().unwrap().append(&bytes));
            received.drain(..).collect()
        }

        pub(crate) fn send(&self, frame: Frame) {
            self.wire.lock().unwrap().to_client.extend(frame.encoded());
        }

        pub(crate) fn send_json(&self, value: Value) {
            self.send(Frame::new(
                Opcode::Frame,
                serde_json::to_vec(&value).unwrap(),
            ));
        }

        pub(crate) fn hang_up(&self) {
            self.wire.lock().unwrap().closed = true;
        }

        pub(crate) fn is_closed(&self) -> bool {
            self.wire.lock().unwrap().closed
        }

        fn set_capacity(&self, capacity: Option<usize>) {
            self.wire.lock().unwrap().capacity = capacity;
        }
    }

    /// A connector that hands out prepared connections, then reports Discord as not running.
    #[derive(Clone, Default)]
    pub(crate) struct Fake {
        waiting: Arc<Mutex<VecDeque<Server>>>,
        pub(crate) attempts: Arc<Mutex<usize>>,
    }

    impl Fake {
        pub(crate) fn offer(&self) -> Server {
            let server = Server {
                wire: Arc::default(),
                parser: Arc::default(),
                received: Arc::default(),
            };
            self.waiting.lock().unwrap().push_back(server.clone());
            server
        }

        pub(crate) fn connector(&self) -> Box<dyn Connector> {
            let fake = self.clone();
            Box::new(move || -> Option<Box<dyn Stream>> {
                *fake.attempts.lock().unwrap() += 1;
                let server = fake.waiting.lock().unwrap().pop_front()?;
                Some(Box::new(Client(Arc::clone(&server.wire))))
            })
        }
    }

    pub(crate) fn config() -> SharingConfig {
        SharingConfig {
            enabled: true,
            application_id: "123".into(),
            asset_key: String::new(),
        }
    }

    pub(crate) fn content(author: Option<&str>) -> ActivityContent {
        let mut book = BookRecord::new("book", "A Book", "stillleaf-epub", SwiftDate::now());
        book.author = author.map(str::to_owned);
        ActivityContent::new(book)
    }

    pub(crate) fn activity(frame: &Frame) -> Value {
        let object: Value = serde_json::from_slice(&frame.payload).unwrap();
        object["args"]["activity"].clone()
    }

    pub(crate) fn nonce(frame: &Frame) -> String {
        let object: Value = serde_json::from_slice(&frame.payload).unwrap();
        object["nonce"].as_str().unwrap().to_owned()
    }

    fn acknowledge(server: &Server, frame: &Frame) {
        server.send_json(json!({ "cmd": "SET_ACTIVITY", "nonce": nonce(frame) }));
    }

    /// Connects, completes the handshake and returns the first activity frame.
    fn ready(core: &mut PresenceCore, server: &Server, now: Instant) -> Frame {
        core.poll(now);
        let hello = server.frames();
        assert_eq!(hello.len(), 1);
        assert_eq!(hello[0].opcode, Opcode::Handshake);
        let hello: Value = serde_json::from_slice(&hello[0].payload).unwrap();
        assert_eq!(hello, json!({ "v": 1, "client_id": "123" }));
        server.send_json(json!({ "evt": "READY" }));
        core.poll(now);
        let mut frames = server.frames();
        assert_eq!(frames.len(), 1, "READY publishes the current activity");
        frames.remove(0)
    }

    #[test]
    fn activity_is_not_shared_until_its_own_confirmation_arrives() {
        let fake = Fake::default();
        let server = fake.offer();
        let mut core = PresenceCore::new(fake.connector());
        let mut card = content(Some("An Author"));
        card.current_page = Some(12);
        card.current_total_pages = Some(286);
        card.pages_turned = Some(0);
        core.update(Some(card), &config());
        assert_eq!(core.status(), STATUS_CONNECTING);
        let t0 = Instant::now();
        let sent = ready(&mut core, &server, t0);
        assert_eq!(
            activity(&sent)["state"],
            "An Author • Page 12 of 286 • 0 pages this session"
        );
        server.send_json(json!({ "evt": "ERROR", "nonce": "stale-request", "data": { "message": "Old request failed" } }));
        core.poll(t0);
        assert_eq!(core.status(), STATUS_SENT);
        server.send_json(json!({ "cmd": "SET_ACTIVITY", "nonce": "someone-else" }));
        core.poll(t0);
        assert_eq!(core.status(), STATUS_SENT);
        acknowledge(&server, &sent);
        core.poll(t0);
        assert_eq!(core.status(), STATUS_SHARED);
    }

    #[test]
    fn error_and_close_keep_safe_diagnostics_until_the_next_attempt() {
        let fake = Fake::default();
        let server = fake.offer();
        let mut core = PresenceCore::new(fake.connector());
        core.update(Some(content(None)), &config());
        let t0 = Instant::now();
        ready(&mut core, &server, t0);
        server.send_json(json!({ "evt": "ERROR", "data": { "message": "Invalid\tactivity\n" } }));
        core.poll(t0);
        assert_eq!(core.status(), "Discord rejected activity: Invalidactivity");
        // Ordinary updates keep the diagnostic.
        core.update(Some(content(None)), &config());
        core.poll(t0);
        assert_eq!(core.status(), "Discord rejected activity: Invalidactivity");

        server.send(Frame::new(
            Opcode::Close,
            serde_json::to_vec(&json!({ "message": "Session ended" })).unwrap(),
        ));
        let next = core.poll(t0).unwrap();
        assert_eq!(core.status(), "Discord connection closed: Session ended");
        assert!(!core.is_connected());
        assert!(server.is_closed());
        // The retry is backed off, and its own result replaces the old diagnostic.
        assert_eq!(next, t0 + FIRST_RECONNECT);
        core.poll(t0 + FIRST_RECONNECT);
        assert_eq!(core.status(), STATUS_NOT_RUNNING);
    }

    #[test]
    fn updates_are_spaced_but_pause_changes_publish_at_once() {
        let fake = Fake::default();
        let server = fake.offer();
        let mut core = PresenceCore::new(fake.connector());
        core.update(Some(content(Some("An Author"))), &config());
        let t0 = Instant::now();
        let first = ready(&mut core, &server, t0);
        assert!(activity(&first)["timestamps"]["start"].is_i64());
        acknowledge(&server, &first);
        core.poll(t0);
        assert_eq!(core.status(), STATUS_SHARED);

        // A tick a second later waits for the spacing.
        let mut later = content(Some("An Author"));
        later.elapsed = 1.0;
        core.update(Some(later.clone()), &config());
        core.poll(t0 + Duration::from_secs(1));
        assert!(server.frames().is_empty());
        assert_eq!(core.publish_at, Some(t0 + PUBLISH_SPACING));
        core.poll(t0 + Duration::from_millis(14_900));
        assert!(server.frames().is_empty());
        core.poll(t0 + PUBLISH_SPACING);
        let spaced = server.frames();
        assert_eq!(spaced.len(), 1);
        acknowledge(&server, &spaced[0]);

        // Pausing is shown at once, without a running timestamp.
        let mut paused = later.clone();
        paused.paused = true;
        let t1 = t0 + PUBLISH_SPACING + Duration::from_secs(1);
        core.update(Some(paused.clone()), &config());
        core.poll(t1);
        let frames = server.frames();
        assert_eq!(frames.len(), 1);
        assert_eq!(activity(&frames[0])["state"], "An Author • Paused");
        assert!(activity(&frames[0]).get("timestamps").is_none());
        acknowledge(&server, &frames[0]);
        // Staying paused does not publish again early.
        core.update(Some(paused), &config());
        core.poll(t1 + Duration::from_secs(1));
        assert!(server.frames().is_empty());
        // Resuming is shown at once too.
        core.update(Some(later), &config());
        core.poll(t1 + Duration::from_secs(2));
        let frames = server.frames();
        assert_eq!(frames.len(), 1);
        assert_eq!(activity(&frames[0])["state"], "An Author");
        assert!(activity(&frames[0])["timestamps"].is_object());
        acknowledge(&server, &frames[0]);
        core.poll(t1 + Duration::from_secs(2));
        assert_eq!(core.status(), STATUS_SHARED);
    }

    #[test]
    fn repeated_disable_and_clear_send_one_clear_then_close_when_idle() {
        let fake = Fake::default();
        let server = fake.offer();
        let mut core = PresenceCore::new(fake.connector());
        core.update(Some(content(None)), &config());
        let t0 = Instant::now();
        let sent = ready(&mut core, &server, t0);
        acknowledge(&server, &sent);
        core.poll(t0);

        let off = SharingConfig {
            enabled: false,
            ..config()
        };
        for _ in 0..3 {
            core.update(None, &off);
            core.poll(t0);
        }
        assert_eq!(core.status(), STATUS_OFF);
        core.clear();
        core.clear();
        core.poll(t0);
        let frames = server.frames();
        assert_eq!(frames.len(), 1);
        assert!(activity(&frames[0]).is_null());
        assert_eq!(core.status(), STATUS_CLEARED);

        // Nothing left to show: the connection closes and polling stops.
        assert!(core.is_connected());
        assert_eq!(core.poll(t0 + IDLE_CLOSE), None);
        assert!(!core.is_connected());
        assert!(server.is_closed());
        assert!(server.frames().is_empty());
    }

    #[test]
    fn missing_application_id_or_excluded_book_shows_nothing() {
        let fake = Fake::default();
        let mut core = PresenceCore::new(fake.connector());
        let mut needs = config();
        needs.application_id = "  ".into();
        core.update(Some(content(None)), &needs);
        assert_eq!(core.status(), STATUS_NEEDS_ID);
        assert_eq!(core.poll(Instant::now()), None);

        let mut excluded = content(None);
        excluded.book.sharing_excluded = true;
        core.update(Some(excluded), &config());
        assert_eq!(core.status(), STATUS_OFF);
        assert_eq!(core.poll(Instant::now()), None);
        assert_eq!(*fake.attempts.lock().unwrap(), 0);
    }

    #[test]
    fn discord_not_running_backs_off_without_busy_looping() {
        let fake = Fake::default();
        let mut core = PresenceCore::new(fake.connector());
        let t0 = Instant::now();
        core.update(Some(content(None)), &config());
        assert_eq!(core.poll(t0), Some(t0 + Duration::from_secs(1)));
        assert_eq!(core.status(), STATUS_NOT_RUNNING);
        // Ordinary ticks while waiting do not try again early.
        for second in 0..5 {
            core.update(Some(content(None)), &config());
            core.poll(t0 + Duration::from_millis(100 * second));
        }
        assert_eq!(*fake.attempts.lock().unwrap(), 1);
        let mut at = t0;
        let mut gaps = vec![];
        for _ in 0..7 {
            let next = core.poll(at).unwrap();
            if next > at {
                gaps.push((next - at).as_secs());
                at = next;
            }
        }
        assert_eq!(gaps, vec![1, 2, 4, 8, 16, 30, 30]);
        assert_eq!(core.status(), STATUS_NOT_RUNNING);

        // Once there is nothing to show, nothing more is scheduled.
        core.update(None, &config());
        assert_eq!(core.poll(at), None);
        let attempts = *fake.attempts.lock().unwrap();
        core.poll(at + Duration::from_secs(600));
        assert_eq!(*fake.attempts.lock().unwrap(), attempts);

        // Discord starting later is found by the next session.
        let server = fake.offer();
        core.update(Some(content(None)), &config());
        let sent = ready(&mut core, &server, at + Duration::from_secs(601));
        assert!(activity(&sent).is_object());
    }

    #[test]
    fn ping_is_answered_even_while_writes_are_partial() {
        let fake = Fake::default();
        let server = fake.offer();
        let mut core = PresenceCore::new(fake.connector());
        core.update(Some(content(None)), &config());
        let t0 = Instant::now();
        let sent = ready(&mut core, &server, t0);
        acknowledge(&server, &sent);
        core.poll(t0);
        assert_eq!(core.poll(t0), Some(t0 + QUIET_READ));

        server.send(Frame::new(Opcode::Ping, b"awake".to_vec()));
        core.poll(t0);
        assert_eq!(
            server.frames(),
            vec![Frame::new(Opcode::Pong, b"awake".to_vec())]
        );

        // A pipe that takes only a little at a time still delivers the whole pong intact.
        server.set_capacity(Some(1024));
        let large = vec![b'A'; 200_000];
        server.send(Frame::new(Opcode::Ping, large.clone()));
        // While output is waiting, the connection is serviced attentively.
        assert_eq!(core.poll(t0), Some(t0 + ATTENTIVE_READ));
        let mut received = server.frames();
        for step in 1..1000 {
            core.poll(t0 + Duration::from_millis(step));
            received.extend(server.frames());
            if !received.is_empty() {
                break;
            }
        }
        assert_eq!(received, vec![Frame::new(Opcode::Pong, large)]);
    }

    #[test]
    fn clear_while_output_is_buffered_disconnects_instead_of_corrupting_the_stream() {
        let fake = Fake::default();
        let server = fake.offer();
        let mut core = PresenceCore::new(fake.connector());
        core.update(Some(content(None)), &config());
        let t0 = Instant::now();
        let sent = ready(&mut core, &server, t0);
        acknowledge(&server, &sent);
        core.poll(t0);
        server.set_capacity(Some(4));
        core.update(Some(content(None)), &config());
        core.poll(t0 + PUBLISH_SPACING);
        core.clear();
        core.poll(t0 + PUBLISH_SPACING);
        assert!(!core.is_connected());
        assert!(server.is_closed());
    }

    #[test]
    fn peer_hang_up_reconnects_and_a_new_application_id_starts_a_new_connection() {
        let fake = Fake::default();
        let first = fake.offer();
        let mut core = PresenceCore::new(fake.connector());
        core.update(Some(content(None)), &config());
        let t0 = Instant::now();
        ready(&mut core, &first, t0);
        first.hang_up();
        let next = core.poll(t0).unwrap();
        assert_eq!(core.status(), "Discord connection closed");
        let second = fake.offer();
        core.poll(next);
        assert_eq!(second.frames()[0].opcode, Opcode::Handshake);

        let third = fake.offer();
        let other = SharingConfig {
            application_id: "456".into(),
            ..config()
        };
        core.update(Some(content(None)), &other);
        assert_eq!(core.status(), STATUS_CONNECTING);
        core.poll(next);
        assert!(second.is_closed());
        let hello: Value = serde_json::from_slice(&third.frames()[0].payload).unwrap();
        assert_eq!(hello["client_id"], "456");
    }

    #[test]
    fn shutdown_clears_and_closes() {
        let fake = Fake::default();
        let server = fake.offer();
        let mut core = PresenceCore::new(fake.connector());
        core.update(Some(content(None)), &config());
        let t0 = Instant::now();
        let sent = ready(&mut core, &server, t0);
        acknowledge(&server, &sent);
        core.poll(t0);
        core.shutdown();
        let frames = server.frames();
        assert_eq!(frames.len(), 1);
        assert!(activity(&frames[0]).is_null());
        assert!(server.is_closed());
        core.update(Some(content(None)), &config());
        assert_eq!(core.poll(t0), None);
        assert_eq!(core.status(), STATUS_OFF);
    }

    #[test]
    fn the_worker_thread_publishes_and_shuts_down() {
        let fake = Fake::default();
        let server = fake.offer();
        let presence = DiscordPresence::start(fake.connector()).unwrap();
        presence.update(Some(content(None)), &config());
        let wait_for = |what: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                if what() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        };
        let received = Mutex::new(vec![]);
        let take = |count: usize| {
            wait_for(&|| {
                received.lock().unwrap().extend(server.frames());
                received.lock().unwrap().len() >= count
            })
        };
        assert!(take(1), "handshake");
        server.send_json(json!({ "evt": "READY" }));
        assert!(take(2), "activity after READY");
        let sent = received.lock().unwrap()[1].clone();
        acknowledge(&server, &sent);
        assert!(wait_for(&|| presence.status() == STATUS_SHARED));
        presence.shutdown();
        assert!(take(3), "clear on shutdown");
        assert!(activity(&received.lock().unwrap()[2]).is_null());
        assert!(server.is_closed());
    }
}
