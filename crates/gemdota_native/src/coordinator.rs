//! Native binary WebSocket transport for host-managed coordinator links.
//!
//! Runs tokio-free `tungstenite` over explicit `rustls` (pinned strictly to TLS 1.3
//! with `webpki-roots`, supporting IPv6 bracketed literals) on one background I/O
//! thread per active coordinator [`LinkId`]. Plaintext `ws://` is allowed strictly
//! for syntactic loopback IP literals (`127.0.0.0/8` or `[::1]`); all other targets
//! require `wss://`.
//!
//! Shutdown never joins worker threads on the UI thread: `hang_up`, `dial`, `sync`,
//! and `Drop` signal stop, shut down the underlying TCP socket, wake any backpressured
//! reader, and detach. Inbound frames are strictly bounded by count and total byte
//! budget so a flooding peer applies TCP backpressure instead of growing memory.

use gemdota_present::api::{
    Dial, Instant as EngineInstant, LinkEnd, LinkId, Presenter, is_loopback_address,
};
use rustls::pki_types::ServerName;
use std::{
    collections::{BTreeMap, VecDeque},
    error::Error as StdError,
    io::{self, ErrorKind, Read, Write},
    net::{IpAddr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    task::Waker,
    thread,
    time::{Duration, Instant},
};
use tungstenite::{
    Message, WebSocket,
    client::{IntoClientRequest, client_with_config},
    protocol::WebSocketConfig,
};

/// Single overall wall-clock deadline covering resolve + TCP connect + TLS/WS handshake (10 s).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Socket write timeout once the WebSocket handshake has completed (10 s).
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Fast socket read poll timeout while traffic was recently observed.
const ACTIVE_POLL_TIMEOUT: Duration = Duration::from_millis(2);

/// Idle socket read poll timeout matching `dotaoss_wire` when a link is quiet (20 ms).
const IDLE_POLL_TIMEOUT: Duration = Duration::from_millis(20);

/// Quiet interval before stepping down from [`ACTIVE_POLL_TIMEOUT`] to [`IDLE_POLL_TIMEOUT`].
const QUIET_AFTER: Duration = Duration::from_millis(200);

/// Silence interval before sending an active WebSocket Ping keepalive (30 s).
const KEEPALIVE_PING_AFTER: Duration = Duration::from_secs(30);

/// Maximum total silence from the peer before treating a half-open link as dead (45 s).
const SILENCE_TIMEOUT: Duration = Duration::from_secs(45);

/// Maximum unread inbound binary frames buffered before applying TCP backpressure.
const MAX_INBOX_FRAMES: usize = 64;

/// Maximum total unread inbound payload bytes buffered across all links (8 MiB).
const MAX_INBOX_BYTES: usize = 8 * 1024 * 1024;

/// Maximum outbound frames queued per active link.
const MAX_OUTBOUND_FRAMES: usize = 128;

/// Maximum inbound frames delivered in a single [`CoordinatorSockets::sync`] call.
const MAX_FRAMES_PER_SYNC: usize = 32;

/// Standard TCP port for encrypted `wss://` control endpoints.
const DEFAULT_WSS_PORT: u16 = 443;

/// Standard TCP port for local loopback `ws://` control endpoints.
const DEFAULT_WS_PORT: u16 = 80;

#[expect(
    clippy::disallowed_methods,
    reason = "native coordinator socket I/O deadlines and keepalive"
)]
fn socket_now() -> Instant {
    Instant::now()
}

#[expect(
    deprecated,
    reason = "rustls ring provider matches dotaoss_wire without aws-lc-rs C build dependencies"
)]
fn tls_crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn build_tls_config(
    roots: rustls::RootCertStore,
) -> Result<Arc<rustls::ClientConfig>, rustls::Error> {
    let config = rustls::ClientConfig::builder_with_provider(tls_crypto_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

fn default_tls_config() -> Result<Arc<rustls::ClientConfig>, rustls::Error> {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    build_tls_config(roots)
}

#[derive(Clone, Copy)]
struct LinkTimeouts {
    connect: Duration,
    keepalive: Duration,
    silence: Duration,
}

impl Default for LinkTimeouts {
    fn default() -> Self {
        Self {
            connect: CONNECT_TIMEOUT,
            keepalive: KEEPALIVE_PING_AFTER,
            silence: SILENCE_TIMEOUT,
        }
    }
}

/// TCP stream enforcing one overall wall-clock deadline across every read/write during
/// TLS + WebSocket handshake so a slow-loris peer dripping 1 byte at a time cannot extend
/// the handshake indefinitely.
struct DeadlineTcpStream {
    inner: TcpStream,
    deadline: Option<Instant>,
    stop: Arc<AtomicBool>,
}

impl DeadlineTcpStream {
    fn new(inner: TcpStream, deadline: Instant, stop: Arc<AtomicBool>) -> Self {
        Self {
            inner,
            deadline: Some(deadline),
            stop,
        }
    }

    fn clear_deadline(&mut self) {
        self.deadline = None;
        drop(self.inner.set_read_timeout(Some(ACTIVE_POLL_TIMEOUT)));
        drop(self.inner.set_write_timeout(Some(WRITE_TIMEOUT)));
    }

    fn tcp(&self) -> &TcpStream {
        &self.inner
    }

    fn check_deadline(&self, is_read: bool) -> io::Result<()> {
        if self.stop.load(Ordering::Acquire) {
            return Err(io::Error::new(
                ErrorKind::ConnectionAborted,
                "coordinator socket stopped",
            ));
        }
        if let Some(deadline) = self.deadline {
            let remaining = deadline.saturating_duration_since(socket_now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    ErrorKind::TimedOut,
                    "coordinator handshake deadline exceeded",
                ));
            }
            if is_read {
                drop(self.inner.set_read_timeout(Some(remaining)));
            } else {
                drop(self.inner.set_write_timeout(Some(remaining)));
            }
        }
        Ok(())
    }
}

impl Read for DeadlineTcpStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check_deadline(true)?;
        self.inner.read(buf)
    }
}

impl Write for DeadlineTcpStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.check_deadline(false)?;
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.check_deadline(false)?;
        self.inner.flush()
    }
}

enum WsStream {
    Plain(DeadlineTcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, DeadlineTcpStream>>),
}

impl WsStream {
    fn clear_deadline(&mut self) {
        match self {
            Self::Plain(stream) => stream.clear_deadline(),
            Self::Tls(stream) => stream.get_mut().clear_deadline(),
        }
    }

    fn tcp(&self) -> &TcpStream {
        match self {
            Self::Plain(stream) => stream.tcp(),
            Self::Tls(stream) => stream.get_ref().tcp(),
        }
    }
}

impl Read for WsStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.read(buf),
            Self::Tls(stream) => stream.read(buf),
        }
    }
}

impl Write for WsStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.write(buf),
            Self::Tls(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(stream) => stream.flush(),
            Self::Tls(stream) => stream.flush(),
        }
    }
}

type Ws = WebSocket<WsStream>;

#[derive(Debug)]
enum SocketEvent {
    Message { link: LinkId, bytes: Vec<u8> },
    Closed { link: LinkId, why: LinkEnd },
}

#[derive(Default)]
struct InboxState {
    queue: VecDeque<SocketEvent>,
    message_count: usize,
    message_bytes: usize,
}

#[derive(Default)]
struct SharedInbox {
    state: Mutex<InboxState>,
    space_available: Condvar,
    event_available: Condvar,
}

impl SharedInbox {
    /// Enqueues an inbound binary frame, blocking the worker (applying TCP backpressure)
    /// while the frame count or byte cap is reached, and waking immediately if `stop` is set.
    fn push_message(
        &self,
        link: LinkId,
        bytes: Vec<u8>,
        stop: &AtomicBool,
        waker: &Option<Waker>,
    ) -> bool {
        let len = bytes.len();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !stop.load(Ordering::Acquire)
            && (guard.message_count >= MAX_INBOX_FRAMES
                || (guard.message_bytes > 0
                    && guard.message_bytes.saturating_add(len) > MAX_INBOX_BYTES))
        {
            guard = self
                .space_available
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if stop.load(Ordering::Acquire) {
            return false;
        }
        guard.message_count += 1;
        guard.message_bytes = guard.message_bytes.saturating_add(len);
        guard.queue.push_back(SocketEvent::Message { link, bytes });
        self.event_available.notify_one();
        drop(guard);
        if let Some(waker) = waker {
            waker.wake_by_ref();
        }
        true
    }

    /// Always enqueues a link-closed notification without blocking.
    fn push_closed(&self, link: LinkId, why: LinkEnd, waker: &Option<Waker>) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.queue.push_back(SocketEvent::Closed { link, why });
        self.event_available.notify_one();
        drop(guard);
        if let Some(waker) = waker {
            waker.wake_by_ref();
        }
    }

    fn try_pop(&self) -> Option<SocketEvent> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let event = guard.queue.pop_front()?;
        if let SocketEvent::Message { ref bytes, .. } = event {
            guard.message_count = guard.message_count.saturating_sub(1);
            guard.message_bytes = guard.message_bytes.saturating_sub(bytes.len());
            self.space_available.notify_all();
        }
        Some(event)
    }

    fn has_pending(&self) -> bool {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !guard.queue.is_empty()
    }

    /// Purges unread frames queued for a closed link and wakes any worker waiting for space.
    fn purge_and_notify(&self, dead_link: LinkId) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut removed_count = 0usize;
        let mut removed_bytes = 0usize;
        guard.queue.retain(|ev| match ev {
            SocketEvent::Message { link, bytes } if *link == dead_link => {
                removed_count += 1;
                removed_bytes = removed_bytes.saturating_add(bytes.len());
                false
            }
            _ => true,
        });
        guard.message_count = guard.message_count.saturating_sub(removed_count);
        guard.message_bytes = guard.message_bytes.saturating_sub(removed_bytes);
        self.space_available.notify_all();
    }

    #[cfg(test)]
    fn recv_event(&self) -> Option<SocketEvent> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut guard, _) = self
            .event_available
            .wait_timeout_while(guard, gemdota_scratch::hang_guard(), |st| {
                st.queue.is_empty()
            })
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let event = guard.queue.pop_front()?;
        if let SocketEvent::Message { ref bytes, .. } = event {
            guard.message_count = guard.message_count.saturating_sub(1);
            guard.message_bytes = guard.message_bytes.saturating_sub(bytes.len());
            self.space_available.notify_all();
        }
        Some(event)
    }

    #[cfg(test)]
    fn wait_until_at_cap(&self) -> (usize, usize) {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (guard, _) = self
            .event_available
            .wait_timeout_while(guard, gemdota_scratch::hang_guard(), |st| {
                st.message_count < MAX_INBOX_FRAMES && st.message_bytes < MAX_INBOX_BYTES
            })
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (guard.message_count, guard.message_bytes)
    }

    #[cfg(test)]
    fn stats(&self) -> (usize, usize) {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (guard.message_count, guard.message_bytes)
    }
}

struct LinkHandle {
    outbound: mpsc::SyncSender<Vec<u8>>,
    stop: Arc<AtomicBool>,
    active_tcp: Arc<Mutex<Option<TcpStream>>>,
    inbox: Arc<SharedInbox>,
    link: LinkId,
}

impl LinkHandle {
    /// Signals the worker to stop, shuts down the live TCP socket, wakes any backpressured
    /// inbound push, and detaches immediately — NEVER joining on the UI thread.
    fn shutdown(self) {
        self.stop.store(true, Ordering::Release);
        drop(self.outbound);
        if let Some(tcp) = self
            .active_tcp
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            drop(tcp.shutdown(Shutdown::Both));
        }
        self.inbox.purge_and_notify(self.link);
    }
}

#[cfg(test)]
#[derive(Default)]
struct WorkerTracker {
    active: Mutex<usize>,
    done: Condvar,
}

#[cfg(test)]
impl WorkerTracker {
    fn spawn_guard(self: &Arc<Self>) -> WorkerGuard {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *active += 1;
        WorkerGuard {
            tracker: Arc::clone(self),
        }
    }

    fn wait_zero(&self) -> usize {
        let active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (active, _) = self
            .done
            .wait_timeout_while(active, gemdota_scratch::hang_guard(), |count| *count > 0)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *active
    }
}

#[cfg(test)]
struct WorkerGuard {
    tracker: Arc<WorkerTracker>,
}

#[cfg(test)]
impl Drop for WorkerGuard {
    fn drop(&mut self) {
        let mut active = self
            .tracker
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *active = active.saturating_sub(1);
        if *active == 0 {
            self.tracker.done.notify_all();
        }
    }
}

/// Manages active native WebSocket connections opened on behalf of `Desk`.
pub struct CoordinatorSockets {
    links: BTreeMap<LinkId, LinkHandle>,
    inbox: Arc<SharedInbox>,
    waker: Option<Waker>,
    tls: Result<Arc<rustls::ClientConfig>, rustls::Error>,
    timeouts: LinkTimeouts,
    #[cfg(test)]
    workers: Arc<WorkerTracker>,
}

impl Default for CoordinatorSockets {
    fn default() -> Self {
        Self {
            links: BTreeMap::new(),
            inbox: Arc::new(SharedInbox::default()),
            waker: None,
            tls: default_tls_config(),
            timeouts: LinkTimeouts::default(),
            #[cfg(test)]
            workers: Arc::new(WorkerTracker::default()),
        }
    }
}

impl CoordinatorSockets {
    /// Registers a [`Waker`] notified whenever a frame arrives or a socket closes.
    pub fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Returns `true` if `url` uses `wss://` or syntactic loopback-only `ws://`.
    #[must_use]
    pub fn is_allowed_url(url: &str) -> bool {
        let trimmed = url.trim();
        let Some((scheme, _)) = trimmed.split_once("://") else {
            return false;
        };
        if scheme.eq_ignore_ascii_case("wss") {
            return true;
        }
        scheme.eq_ignore_ascii_case("ws") && is_loopback_address(trimmed)
    }

    /// Opens a background binary WebSocket connection for `link`.
    pub fn dial(&mut self, link: LinkId, dial: Dial) {
        self.hang_up(link);
        if !Self::is_allowed_url(&dial.url) {
            self.inbox
                .push_closed(link, LinkEnd::NotTrusted, &self.waker);
            return;
        }
        let (outbound_tx, outbound_rx) = mpsc::sync_channel(MAX_OUTBOUND_FRAMES);
        let stop = Arc::new(AtomicBool::new(false));
        let active_tcp = Arc::new(Mutex::new(None));
        let worker = LinkWorker {
            link,
            dial,
            outbound_rx,
            stop: Arc::clone(&stop),
            active_tcp: Arc::clone(&active_tcp),
            inbox: Arc::clone(&self.inbox),
            waker: self.waker.clone(),
            tls: self.tls.clone(),
            timeouts: self.timeouts,
            #[cfg(test)]
            _guard: self.workers.spawn_guard(),
        };
        let builder = thread::Builder::new().name(format!("gemdota-coord-{link}"));
        match builder.spawn(move || worker.run()) {
            Ok(_detached_worker) => {
                self.links.insert(
                    link,
                    LinkHandle {
                        outbound: outbound_tx,
                        stop,
                        active_tcp,
                        inbox: Arc::clone(&self.inbox),
                        link,
                    },
                );
            }
            Err(_) => {
                self.inbox
                    .push_closed(link, LinkEnd::Unreachable, &self.waker);
            }
        }
    }

    /// Closes and removes a previously dialed coordinator socket without blocking the caller.
    pub fn hang_up(&mut self, link: LinkId) {
        if let Some(handle) = self.links.remove(&link) {
            handle.shutdown();
        }
    }

    /// Delivers up to [`MAX_FRAMES_PER_SYNC`] received frames and close events to `presenter`,
    /// then flushes outgoing frames.
    pub fn sync(&mut self, presenter: &mut Presenter, mut now: impl FnMut() -> EngineInstant) {
        let mut delivered_messages = 0usize;
        while delivered_messages < MAX_FRAMES_PER_SYNC {
            let Some(event) = self.inbox.try_pop() else {
                break;
            };
            match event {
                SocketEvent::Message { link, bytes } => {
                    delivered_messages += 1;
                    if self.links.contains_key(&link)
                        && let Err(err) = presenter.on_coordinator_message(now(), link, &bytes)
                    {
                        tracing::warn!(%link, error = %err, "coordinator message error");
                    }
                }
                SocketEvent::Closed { link, why } => {
                    if let Some(handle) = self.links.remove(&link) {
                        handle.shutdown();
                    }
                    if let Err(err) = presenter.on_coordinator_closed(now(), link, why) {
                        tracing::warn!(%link, error = %err, "coordinator close error");
                    }
                }
            }
        }
        if self.inbox.has_pending() {
            self.wake();
        }
        self.flush(presenter);
    }

    /// Drains queued outgoing frames from `presenter` onto every open coordinator socket.
    pub fn flush(&mut self, presenter: &mut Presenter) {
        for (&link, handle) in &self.links {
            while let Some(frame) = presenter.next_coordinator_outgoing(link) {
                match handle.outbound.try_send(frame) {
                    Ok(()) => {}
                    Err(mpsc::TrySendError::Full(_) | mpsc::TrySendError::Disconnected(_)) => {
                        break;
                    }
                }
            }
        }
    }

    /// Returns `true` if at least one coordinator socket is currently tracked.
    #[must_use]
    pub fn has_links(&self) -> bool {
        !self.links.is_empty()
    }

    fn wake(&self) {
        if let Some(waker) = &self.waker {
            waker.wake_by_ref();
        }
    }

    #[cfg(test)]
    fn with_trusted_pem(pem: &str) -> Self {
        use rustls::pki_types::CertificateDer;
        use rustls::pki_types::pem::PemObject;

        let mut roots = rustls::RootCertStore::empty();
        for cert in CertificateDer::pem_slice_iter(pem.as_bytes()) {
            roots
                .add(cert.expect("valid test cert"))
                .expect("add test root");
        }
        Self {
            links: BTreeMap::new(),
            inbox: Arc::new(SharedInbox::default()),
            waker: None,
            tls: build_tls_config(roots),
            timeouts: LinkTimeouts::default(),
            #[cfg(test)]
            workers: Arc::new(WorkerTracker::default()),
        }
    }

    #[cfg(test)]
    fn wait_workers_zero(&self) -> usize {
        self.workers.wait_zero()
    }

    #[cfg(test)]
    fn set_timeouts(&mut self, connect: Duration, keepalive: Duration, silence: Duration) {
        self.timeouts = LinkTimeouts {
            connect,
            keepalive,
            silence,
        };
    }
}

impl Drop for CoordinatorSockets {
    fn drop(&mut self) {
        let keys: Vec<LinkId> = self.links.keys().copied().collect();
        for link in keys {
            self.hang_up(link);
        }
    }
}

struct LinkWorker {
    link: LinkId,
    dial: Dial,
    outbound_rx: mpsc::Receiver<Vec<u8>>,
    stop: Arc<AtomicBool>,
    active_tcp: Arc<Mutex<Option<TcpStream>>>,
    inbox: Arc<SharedInbox>,
    waker: Option<Waker>,
    tls: Result<Arc<rustls::ClientConfig>, rustls::Error>,
    timeouts: LinkTimeouts,
    #[cfg(test)]
    _guard: WorkerGuard,
}

impl LinkWorker {
    fn run(self) {
        let mut ws = match open_websocket(
            &self.dial,
            &self.stop,
            &self.active_tcp,
            &self.tls,
            self.timeouts.connect,
        ) {
            Ok(ws) => ws,
            Err(why) => {
                self.close_active_tcp();
                if !self.stop.load(Ordering::Acquire) {
                    self.inbox.push_closed(self.link, why, &self.waker);
                }
                return;
            }
        };
        ws.get_mut().clear_deadline();

        let end = self.pump(&mut ws);
        drop(ws.get_ref().tcp().shutdown(Shutdown::Both));
        self.close_active_tcp();
        if !self.stop.load(Ordering::Acquire) {
            self.inbox.push_closed(self.link, end, &self.waker);
        }
    }

    fn close_active_tcp(&self) {
        if let Some(tcp) = self
            .active_tcp
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            drop(tcp.shutdown(Shutdown::Both));
        }
    }

    fn pump(&self, ws: &mut Ws) -> LinkEnd {
        let mut last_activity = socket_now();
        let mut last_heard = last_activity;
        let mut ping_sent = false;
        let mut current_poll = ACTIVE_POLL_TIMEOUT;

        loop {
            if self.stop.load(Ordering::Acquire) {
                drop(ws.close(None));
                return LinkEnd::Closed;
            }
            match flush_outbound(ws, &self.outbound_rx) {
                OutboundStatus::Sent => last_activity = socket_now(),
                OutboundStatus::Empty => {}
                OutboundStatus::Closed => return LinkEnd::Closed,
            }

            let now = socket_now();
            let silent = now.saturating_duration_since(last_heard);
            if silent >= self.timeouts.silence {
                drop(ws.close(None));
                return LinkEnd::Closed;
            }
            if !ping_sent && silent >= self.timeouts.keepalive {
                if ws.write(Message::Ping(Vec::new().into())).is_err() || ws.flush().is_err() {
                    return LinkEnd::Closed;
                }
                ping_sent = true;
                last_activity = now;
            }

            let wanted_poll = if now.saturating_duration_since(last_activity) < QUIET_AFTER {
                ACTIVE_POLL_TIMEOUT
            } else {
                IDLE_POLL_TIMEOUT
            };
            if wanted_poll != current_poll {
                drop(ws.get_ref().tcp().set_read_timeout(Some(wanted_poll)));
                current_poll = wanted_poll;
            }

            match ws.read() {
                Ok(Message::Binary(data)) => {
                    let heard = socket_now();
                    last_activity = heard;
                    last_heard = heard;
                    ping_sent = false;
                    if data.len() > self.dial.max_message_bytes {
                        drop(ws.close(None));
                        return LinkEnd::NotThisService;
                    }
                    if !self
                        .inbox
                        .push_message(self.link, data.to_vec(), &self.stop, &self.waker)
                    {
                        drop(ws.close(None));
                        return LinkEnd::Closed;
                    }
                }
                Ok(Message::Ping(_)) => {
                    let heard = socket_now();
                    last_activity = heard;
                    last_heard = heard;
                    ping_sent = false;
                    // `tungstenite` automatically queues the Pong frame; flush it immediately.
                    if ws.flush().is_err() {
                        return LinkEnd::Closed;
                    }
                }
                Ok(Message::Pong(_) | Message::Frame(_)) => {
                    last_heard = socket_now();
                    ping_sent = false;
                }
                Ok(Message::Text(_)) => {
                    drop(ws.close(None));
                    return LinkEnd::NotThisService;
                }
                Ok(Message::Close(_)) => return LinkEnd::Closed,
                Err(tungstenite::Error::Io(err))
                    if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(tungstenite::Error::Capacity(_)) => {
                    drop(ws.close(None));
                    return LinkEnd::NotThisService;
                }
                Err(_) => return LinkEnd::Closed,
            }
        }
    }
}

enum OutboundStatus {
    Sent,
    Empty,
    Closed,
}

fn flush_outbound(ws: &mut Ws, outbound_rx: &mpsc::Receiver<Vec<u8>>) -> OutboundStatus {
    let mut wrote = false;
    loop {
        match outbound_rx.try_recv() {
            Ok(frame) => {
                if ws.write(Message::Binary(frame.into())).is_err() {
                    return OutboundStatus::Closed;
                }
                wrote = true;
            }
            Err(mpsc::TryRecvError::Empty) => break,
            Err(mpsc::TryRecvError::Disconnected) => return OutboundStatus::Closed,
        }
    }
    if !wrote {
        return OutboundStatus::Empty;
    }
    if ws.flush().is_ok() {
        OutboundStatus::Sent
    } else {
        OutboundStatus::Closed
    }
}

fn open_websocket(
    dial: &Dial,
    stop: &Arc<AtomicBool>,
    active_tcp: &Arc<Mutex<Option<TcpStream>>>,
    tls: &Result<Arc<rustls::ClientConfig>, rustls::Error>,
    timeout: Duration,
) -> Result<Ws, LinkEnd> {
    let deadline = socket_now() + timeout;
    let request = dial
        .url
        .as_str()
        .into_client_request()
        .map_err(|_| LinkEnd::NotTrusted)?;
    let uri = request.uri();
    let scheme = uri.scheme_str().ok_or(LinkEnd::NotTrusted)?;
    let host = uri.host().ok_or(LinkEnd::NotTrusted)?;
    let port = match (uri.port_u16(), scheme) {
        (Some(port), _) => port,
        (None, "wss") => DEFAULT_WSS_PORT,
        (None, "ws") => DEFAULT_WS_PORT,
        _ => return Err(LinkEnd::NotTrusted),
    };
    let stream = connect_tcp(host, port, deadline, stop).map_err(|_| LinkEnd::Unreachable)?;
    if let Ok(cloned) = stream.try_clone() {
        *active_tcp
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cloned);
    }
    if stop.load(Ordering::Acquire) {
        drop(stream.shutdown(Shutdown::Both));
        return Err(LinkEnd::Closed);
    }
    let deadline_stream = DeadlineTcpStream::new(stream, deadline, Arc::clone(stop));
    let transport = match scheme {
        "wss" => open_tls_over(host, tls, deadline_stream)?,
        "ws" => WsStream::Plain(deadline_stream),
        _ => return Err(LinkEnd::NotTrusted),
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(dial.max_message_bytes))
        .max_frame_size(Some(dial.max_message_bytes));
    let (ws, _) =
        client_with_config(request, transport, Some(config)).map_err(classify_handshake_error)?;
    Ok(ws)
}

/// Wraps `stream` in a TLS 1.3 `rustls::ClientConnection`, stripping `[...]` brackets from
/// IPv6 URL hosts so `wss://[::1]:port` connects cleanly (matching `dotaoss_wire`).
fn open_tls_over(
    host: &str,
    tls: &Result<Arc<rustls::ClientConfig>, rustls::Error>,
    stream: DeadlineTcpStream,
) -> Result<WsStream, LinkEnd> {
    let bare = host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host);
    let name = ServerName::try_from(bare.to_owned()).map_err(|_| LinkEnd::NotTrusted)?;
    let config = tls
        .as_ref()
        .map(Arc::clone)
        .map_err(|_| LinkEnd::NotTrusted)?;
    let connection =
        rustls::ClientConnection::new(config, name).map_err(|_| LinkEnd::NotTrusted)?;
    Ok(WsStream::Tls(Box::new(rustls::StreamOwned::new(
        connection, stream,
    ))))
}

fn connect_tcp(
    host: &str,
    port: u16,
    deadline: Instant,
    stop: &AtomicBool,
) -> io::Result<TcpStream> {
    let bare = host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host);
    let addrs: Vec<SocketAddr> = if let Ok(ip) = bare.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        if stop.load(Ordering::Acquire) {
            return Err(io::Error::new(ErrorKind::ConnectionAborted, "stopped"));
        }
        (bare, port).to_socket_addrs()?.collect()
    };
    let mut last_err = io::Error::new(ErrorKind::AddrNotAvailable, "no resolved address");
    for addr in addrs {
        if stop.load(Ordering::Acquire) {
            return Err(io::Error::new(ErrorKind::ConnectionAborted, "stopped"));
        }
        let remaining = deadline.saturating_duration_since(socket_now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                "coordinator connect deadline exceeded",
            ));
        }
        match TcpStream::connect_timeout(&addr, remaining) {
            Ok(stream) => {
                drop(stream.set_nodelay(true));
                return Ok(stream);
            }
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

fn has_rustls_error(err: &(dyn StdError + 'static)) -> bool {
    let mut cur: Option<&(dyn StdError + 'static)> = Some(err);
    while let Some(node) = cur {
        if node.is::<rustls::Error>() {
            return true;
        }
        cur = node.source();
    }
    false
}

fn classify_handshake_error(
    err: tungstenite::HandshakeError<tungstenite::ClientHandshake<WsStream>>,
) -> LinkEnd {
    match err {
        tungstenite::HandshakeError::Interrupted(_) => LinkEnd::Unreachable,
        tungstenite::HandshakeError::Failure(error) => match error {
            tungstenite::Error::Tls(_) => LinkEnd::NotTrusted,
            tungstenite::Error::Io(io_err)
                if has_rustls_error(&io_err)
                    || io_err
                        .get_ref()
                        .is_some_and(|inner| has_rustls_error(inner)) =>
            {
                LinkEnd::NotTrusted
            }
            tungstenite::Error::Http(_) | tungstenite::Error::Protocol(_) => {
                LinkEnd::NotThisService
            }
            _ => LinkEnd::Unreachable,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
    use std::net::TcpListener;

    const LOOPBACK_CA_PEM: &str = include_str!("../tests/tls/ip_loopback_ca.pem");
    const LOOPBACK_CERT_PEM: &str = include_str!("../tests/tls/ip_loopback_cert.pem");
    const LOOPBACK_KEY_PEM: &str = include_str!("../tests/tls/ip_loopback_key.pem");

    fn test_server_tls(
        versions: &[&'static rustls::SupportedProtocolVersion],
    ) -> Arc<rustls::ServerConfig> {
        let certs: Vec<CertificateDer<'static>> =
            CertificateDer::pem_slice_iter(LOOPBACK_CERT_PEM.as_bytes())
                .map(|cert| cert.expect("cert"))
                .collect();
        let key = PrivateKeyDer::from_pem_slice(LOOPBACK_KEY_PEM.as_bytes()).expect("private key");
        let cfg = rustls::ServerConfig::builder_with_provider(tls_crypto_provider())
            .with_protocol_versions(versions)
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .expect("single cert");
        Arc::new(cfg)
    }

    #[test]
    fn enforces_wss_or_loopback_ws_only() {
        assert!(CoordinatorSockets::is_allowed_url(
            "wss://play.example.org/control"
        ));
        assert!(CoordinatorSockets::is_allowed_url(
            "ws://127.0.0.1:4460/control"
        ));
        assert!(CoordinatorSockets::is_allowed_url(
            "ws://[::1]:4460/control"
        ));
        for forbidden in [
            "ws://play.example.org/control",
            "ws://localhost:4460/control",
            "ws://10.0.0.1:4460/control",
            "http://127.0.0.1:4460/control",
            "tcp://127.0.0.1:4460",
            "",
        ] {
            assert!(
                !CoordinatorSockets::is_allowed_url(forbidden),
                "expected forbidden URL {forbidden:?}"
            );
        }
    }

    #[test]
    fn dialing_non_loopback_ws_reports_not_trusted_immediately() {
        let mut sockets = CoordinatorSockets::default();
        let link = LinkId::from_raw(1);
        sockets.dial(
            link,
            Dial {
                url: "ws://example.org:4460/control".into(),
                max_message_bytes: 64 * 1024,
            },
        );
        let event = sockets.inbox.recv_event().expect("closed event");
        assert!(matches!(
            event,
            SocketEvent::Closed {
                link: id,
                why: LinkEnd::NotTrusted
            } if id == link
        ));
    }

    #[test]
    fn loopback_websocket_roundtrips_binary_frames() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let server = thread::spawn(move || {
            let (tcp, _) = listener.accept().expect("accept");
            let mut ws = tungstenite::accept(tcp).expect("ws handshake");
            let msg = ws.read().expect("read binary");
            assert_eq!(msg, Message::Binary(vec![1, 2, 3, 4].into()));
            ws.send(Message::Binary(vec![9, 8, 7].into()))
                .expect("send reply");
            drop(ws.close(None));
        });

        let mut sockets = CoordinatorSockets::default();
        let link = LinkId::from_raw(7);
        sockets.dial(
            link,
            Dial {
                url: format!("ws://{addr}/control"),
                max_message_bytes: 64 * 1024,
            },
        );
        sockets
            .links
            .get(&link)
            .expect("link tracked")
            .outbound
            .send(vec![1, 2, 3, 4])
            .expect("send frame");

        let received = sockets.inbox.recv_event().expect("receive echo");
        assert!(matches!(
            received,
            SocketEvent::Message { link: id, bytes } if id == link && bytes == vec![9, 8, 7]
        ));

        sockets.hang_up(link);
        server.join().expect("server thread");
    }

    #[test]
    fn hang_up_returns_without_blocking_on_silent_server_and_slow_loris_hits_overall_deadline() {
        // 1. Silent server holds TCP socket open until AFTER hang_up returns. If hang_up joined
        //    the worker or waited for the 10s handshake timeout, this would stall/deadlock; instead
        //    hang_up shuts down the TCP socket immediately so the server observes EOF right away.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind silent");
        let addr = listener.local_addr().expect("silent addr");
        let (accepted_tx, accepted_rx) = mpsc::channel();
        let (eof_tx, eof_rx) = mpsc::channel();
        let silent_server = thread::spawn(move || {
            let (mut tcp, _) = listener.accept().expect("accept silent");
            drop(tcp.set_read_timeout(Some(gemdota_scratch::hang_guard())));
            // Drain client's HTTP upgrade request, then stay silent until client shuts down.
            let mut buf = [0u8; 512];
            drop(tcp.read(&mut buf));
            accepted_tx.send(()).expect("signal accepted");
            let saw_eof = loop {
                match tcp.read(&mut buf) {
                    Ok(0) | Err(_) => break true,
                    Ok(_) => {}
                }
            };
            eof_tx.send(saw_eof).expect("signal eof");
        });

        let mut sockets = CoordinatorSockets::default();
        let link = LinkId::from_raw(11);
        sockets.dial(
            link,
            Dial {
                url: format!("ws://{addr}/control"),
                max_message_bytes: 64 * 1024,
            },
        );
        accepted_rx
            .recv_timeout(gemdota_scratch::hang_guard())
            .expect("server accepted silent connection");
        // Returns immediately without waiting for server or 10s timeout, and shuts down TCP.
        sockets.hang_up(link);
        assert!(
            eof_rx
                .recv_timeout(gemdota_scratch::hang_guard())
                .expect("server saw EOF")
        );
        silent_server.join().expect("silent server");

        // 2. Slow-loris server writes partial bytes of HTTP 101 response and stalls; client hits
        //    its ONE overall wall-clock deadline and reports Unreachable cleanly.
        let slow_listener = TcpListener::bind("127.0.0.1:0").expect("bind slow-loris");
        let slow_addr = slow_listener.local_addr().expect("slow addr");
        let slow_server = thread::spawn(move || {
            let (mut tcp, _) = slow_listener.accept().expect("accept slow");
            drop(tcp.set_read_timeout(Some(gemdota_scratch::hang_guard())));
            let mut req = [0u8; 512];
            drop(tcp.read(&mut req));
            // Send partial bytes in separate writes (resetting any naive per-read timeout),
            // then wait for client to drop at its overall deadline.
            for &byte in b"HTTP/1.1 101" {
                if tcp.write_all(&[byte]).is_err() || tcp.flush().is_err() {
                    return;
                }
            }
            drop(tcp.read(&mut req));
        });

        let mut slow_sockets = CoordinatorSockets::default();
        slow_sockets.set_timeouts(
            Duration::from_millis(120),
            KEEPALIVE_PING_AFTER,
            SILENCE_TIMEOUT,
        );
        let slow_link = LinkId::from_raw(12);
        slow_sockets.dial(
            slow_link,
            Dial {
                url: format!("ws://{slow_addr}/control"),
                max_message_bytes: 64 * 1024,
            },
        );
        let closed = slow_sockets.inbox.recv_event().expect("slow-loris closed");
        assert!(matches!(
            closed,
            SocketEvent::Closed {
                link: id,
                why: LinkEnd::Unreachable
            } if id == slow_link
        ));
        slow_server.join().expect("slow server");
    }

    #[test]
    fn wss_tls13_enforces_trust_rejects_tls12_and_connects_ipv4_and_ipv6() {
        // 1. Self-signed TLS 1.3 server with default webpki roots -> LinkEnd::NotTrusted!
        let tls13_cfg = test_server_tls(&[&rustls::version::TLS13]);
        {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind wss untrusted");
            let addr = listener.local_addr().expect("addr");
            let cfg = Arc::clone(&tls13_cfg);
            let server = thread::spawn(move || {
                let (tcp, _) = listener.accept().expect("accept");
                drop(tcp.set_read_timeout(Some(gemdota_scratch::hang_guard())));
                let conn = rustls::ServerConnection::new(cfg).expect("server conn");
                let mut tls_stream = rustls::StreamOwned::new(conn, tcp);
                drop(tls_stream.read(&mut [0u8; 64]));
            });

            let mut sockets = CoordinatorSockets::default();
            let link = LinkId::from_raw(21);
            sockets.dial(
                link,
                Dial {
                    url: format!("wss://{addr}/control"),
                    max_message_bytes: 64 * 1024,
                },
            );
            let ev = sockets.inbox.recv_event().expect("untrusted event");
            assert!(
                matches!(
                    ev,
                    SocketEvent::Closed {
                        link: id,
                        why: LinkEnd::NotTrusted
                    } if id == link
                ),
                "self-signed cert must report LinkEnd::NotTrusted, got {ev:?}"
            );
            server.join().expect("untrusted server");
        }

        // 2. TLS 1.2-only server EVEN WITH trusted cert -> rejected as LinkEnd::NotTrusted!
        {
            let tls12_cfg = test_server_tls(&[&rustls::version::TLS12]);
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind wss tls12");
            let addr = listener.local_addr().expect("addr");
            let server = thread::spawn(move || {
                let (tcp, _) = listener.accept().expect("accept");
                drop(tcp.set_read_timeout(Some(gemdota_scratch::hang_guard())));
                let conn = rustls::ServerConnection::new(tls12_cfg).expect("server conn");
                let mut tls_stream = rustls::StreamOwned::new(conn, tcp);
                drop(tls_stream.read(&mut [0u8; 64]));
            });

            let mut sockets = CoordinatorSockets::with_trusted_pem(LOOPBACK_CA_PEM);
            let link = LinkId::from_raw(22);
            sockets.dial(
                link,
                Dial {
                    url: format!("wss://{addr}/control"),
                    max_message_bytes: 64 * 1024,
                },
            );
            let ev = sockets.inbox.recv_event().expect("tls12 event");
            assert!(
                matches!(
                    ev,
                    SocketEvent::Closed {
                        link: id,
                        why: LinkEnd::NotTrusted
                    } if id == link
                ),
                "TLS 1.2 server must be rejected as LinkEnd::NotTrusted, got {ev:?}"
            );
            server.join().expect("tls12 server");
        }

        // 3. Trusted TLS 1.3 over BOTH IPv4 (127.0.0.1) AND bracketed IPv6 ([::1]) succeeds!
        for bind_addr in ["127.0.0.1:0", "[::1]:0"] {
            let Ok(listener) = TcpListener::bind(bind_addr) else {
                // Skip IPv6 only if the host OS disables ::1 entirely.
                assert_ne!(bind_addr, "127.0.0.1:0");
                continue;
            };
            let addr = listener.local_addr().expect("addr");
            let cfg = Arc::clone(&tls13_cfg);
            let server = thread::spawn(move || {
                let (tcp, _) = listener.accept().expect("accept");
                let conn = rustls::ServerConnection::new(cfg).expect("server conn");
                let tls_stream = rustls::StreamOwned::new(conn, tcp);
                let mut ws = tungstenite::accept(tls_stream).expect("wss accept");
                let msg = ws.read().expect("read wss");
                assert_eq!(msg, Message::Binary(vec![7, 7, 7].into()));
                ws.send(Message::Binary(vec![4, 2].into()))
                    .expect("send wss");
                drop(ws.close(None));
            });

            let mut sockets = CoordinatorSockets::with_trusted_pem(LOOPBACK_CA_PEM);
            let link = LinkId::from_raw(23);
            sockets.dial(
                link,
                Dial {
                    url: format!("wss://{addr}/control"),
                    max_message_bytes: 64 * 1024,
                },
            );
            sockets
                .links
                .get(&link)
                .expect("wss link")
                .outbound
                .send(vec![7, 7, 7])
                .expect("send wss frame");
            let ev = sockets.inbox.recv_event().expect("wss reply");
            assert!(
                matches!(
                    ev,
                    SocketEvent::Message { link: id, ref bytes } if id == link && bytes.as_slice() == [4, 2]
                ),
                "expected TLS 1.3 wss roundtrip on {addr}, got {ev:?}"
            );
            sockets.hang_up(link);
            server.join().expect("wss server");
        }
    }

    #[test]
    fn bounded_inbox_applies_backpressure_and_hang_up_unblocks_flooding_worker() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind flood");
        let addr = listener.local_addr().expect("flood addr");
        let server = thread::spawn(move || {
            let (tcp, _) = listener.accept().expect("accept flood");
            drop(tcp.set_write_timeout(Some(gemdota_scratch::hang_guard())));
            let mut ws = tungstenite::accept(tcp).expect("ws accept");
            let payload = vec![0xab_u8; 256 * 1024];
            for _ in 0..(MAX_INBOX_FRAMES * 4) {
                if ws.send(Message::Binary(payload.clone().into())).is_err() {
                    break;
                }
            }
        });

        let mut sockets = CoordinatorSockets::default();
        let link = LinkId::from_raw(31);
        sockets.dial(
            link,
            Dial {
                url: format!("ws://{addr}/control"),
                max_message_bytes: 1024 * 1024,
            },
        );
        // Wait until the worker hits the byte/frame cap and enters backpressure.
        let (count, bytes) = sockets.inbox.wait_until_at_cap();
        assert_eq!(bytes, MAX_INBOX_BYTES);
        assert!(
            count <= MAX_INBOX_FRAMES && bytes <= MAX_INBOX_BYTES,
            "inbox exceeded bounds: count={count}, bytes={bytes}"
        );
        // hang_up must immediately unblock the backpressured worker and purge dead link frames.
        sockets.hang_up(link);
        assert_eq!(sockets.inbox.stats(), (0, 0));
        server.join().expect("flood server");
    }

    #[test]
    fn half_open_silent_link_is_pinged_and_closed_after_silence_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind silent ws");
        let addr = listener.local_addr().expect("addr");
        let (done_tx, done_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (tcp, _) = listener.accept().expect("accept");
            // Complete WebSocket handshake, then leave the socket half-open (never reading/ponging).
            let ws = tungstenite::accept(tcp).expect("ws accept");
            done_rx
                .recv_timeout(gemdota_scratch::hang_guard())
                .expect("test signals silent ws server shutdown");
            drop(ws);
        });

        let mut sockets = CoordinatorSockets::default();
        sockets.set_timeouts(
            CONNECT_TIMEOUT,
            Duration::from_millis(40),
            Duration::from_millis(120),
        );
        let link = LinkId::from_raw(41);
        sockets.dial(
            link,
            Dial {
                url: format!("ws://{addr}/control"),
                max_message_bytes: 64 * 1024,
            },
        );
        let ev = sockets.inbox.recv_event().expect("silence timeout close");
        assert!(matches!(
            ev,
            SocketEvent::Closed {
                link: id,
                why: LinkEnd::Closed
            } if id == link
        ));
        done_tx
            .send(())
            .expect("silent ws server waits for shutdown signal");
        server.join().expect("silent ws server");
    }

    #[test]
    fn wss_hang_up_while_peer_streams_exits_every_worker_thread_cleanly() {
        const LINK_COUNT: u32 = 16;

        let tls13_cfg = test_server_tls(&[&rustls::version::TLS13]);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind streaming wss");
        let addr = listener.local_addr().expect("streaming wss addr");
        let server_stop = Arc::new(AtomicBool::new(false));
        let (stream_started_tx, stream_started_rx) = mpsc::channel();

        let accept_cfg = Arc::clone(&tls13_cfg);
        let accept_stop = Arc::clone(&server_stop);
        let server = thread::spawn(move || {
            let mut peers = Vec::new();
            for _ in 0..LINK_COUNT {
                let (tcp, _) = listener.accept().expect("accept streaming wss");
                let cfg = Arc::clone(&accept_cfg);
                let stop = Arc::clone(&accept_stop);
                let started = stream_started_tx.clone();
                peers.push(thread::spawn(move || {
                    drop(tcp.set_read_timeout(Some(gemdota_scratch::hang_guard())));
                    drop(tcp.set_write_timeout(Some(gemdota_scratch::hang_guard())));
                    let conn = rustls::ServerConnection::new(cfg).expect("server tls conn");
                    let tls_stream = rustls::StreamOwned::new(conn, tcp);
                    let Ok(mut ws) = tungstenite::accept(tls_stream) else {
                        return;
                    };
                    if started.send(()).is_err() {
                        return;
                    }
                    let payload = vec![0x5a_u8; 512];
                    while !stop.load(Ordering::Acquire) {
                        if ws.send(Message::Binary(payload.clone().into())).is_err() {
                            break;
                        }
                    }
                }));
            }
            for peer in peers {
                drop(peer.join());
            }
        });

        let mut sockets = CoordinatorSockets::with_trusted_pem(LOOPBACK_CA_PEM);
        for i in 1..=LINK_COUNT {
            sockets.dial(
                LinkId::from_raw(100 + i),
                Dial {
                    url: format!("wss://{addr}/control"),
                    max_message_bytes: 64 * 1024,
                },
            );
        }
        // Wait until every peer has completed TLS+WS handshake and is actively streaming frames.
        for _ in 0..LINK_COUNT {
            stream_started_rx
                .recv_timeout(gemdota_scratch::hang_guard())
                .expect("streaming wss peer accepted");
        }
        // Drain a few frames to confirm live TLS reads are actively pumping before hang_up.
        assert!(matches!(
            sockets.inbox.recv_event(),
            Some(SocketEvent::Message { .. })
        ));

        // Hang up every streaming wss:// link simultaneously; rustls must abort immediately
        // instead of retrying ErrorKind::Interrupted in an infinite spin loop.
        for i in 1..=LINK_COUNT {
            sockets.hang_up(LinkId::from_raw(100 + i));
        }
        assert_eq!(
            sockets.wait_workers_zero(),
            0,
            "every streaming wss:// worker thread must exit promptly after hang_up"
        );
        server_stop.store(true, Ordering::Release);
        server.join().expect("streaming wss server");

        // Also confirm hanging up during a stalled wss:// TLS handshake exits the worker cleanly.
        let stalled_listener = TcpListener::bind("127.0.0.1:0").expect("bind stalled wss");
        let stalled_addr = stalled_listener.local_addr().expect("stalled addr");
        let (handshake_rx_tx, handshake_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let stalled_server = thread::spawn(move || {
            let (mut tcp, _) = stalled_listener.accept().expect("accept stalled");
            drop(tcp.set_read_timeout(Some(gemdota_scratch::hang_guard())));
            let mut buf = [0u8; 256];
            drop(tcp.read(&mut buf));
            handshake_rx_tx.send(()).expect("signal ClientHello read");
            release_rx
                .recv_timeout(gemdota_scratch::hang_guard())
                .expect("stalled server release signal");
        });

        let mut handshake_sockets = CoordinatorSockets::with_trusted_pem(LOOPBACK_CA_PEM);
        let hs_link = LinkId::from_raw(200);
        handshake_sockets.dial(
            hs_link,
            Dial {
                url: format!("wss://{stalled_addr}/control"),
                max_message_bytes: 64 * 1024,
            },
        );
        handshake_rx
            .recv_timeout(gemdota_scratch::hang_guard())
            .expect("stalled server observed TLS ClientHello");
        handshake_sockets.hang_up(hs_link);
        assert_eq!(
            handshake_sockets.wait_workers_zero(),
            0,
            "wss:// worker stopped mid-handshake must exit promptly without spinning"
        );
        release_tx.send(()).expect("release stalled wss server");
        stalled_server.join().expect("stalled wss server");
    }
}
