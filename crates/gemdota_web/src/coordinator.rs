//! Browser coordinator WebSocket transport (`BinaryType::Arraybuffer`) and
//! `sessionStorage` token persistence (never `localStorage`).

use gemdota_present::api::is_loopback_address;
#[cfg(any(test, target_arch = "wasm32"))]
use gemdota_present::api::{LinkEnd, LinkId};
#[cfg(any(test, target_arch = "wasm32"))]
use std::collections::VecDeque;

/// Key under browser `sessionStorage` holding renewable coordinator bearer tokens.
#[cfg(target_arch = "wasm32")]
const SESSIONS_STORAGE_KEY: &str = "gemdota.sessions";

/// Maximum outbound binary frames queued while a browser WebSocket handshake is pending.
#[cfg(target_arch = "wasm32")]
const MAX_PENDING_OUTGOING: usize = 128;

/// Maximum unread inbound binary frames buffered before closing a flooding link.
#[cfg(any(test, target_arch = "wasm32"))]
const MAX_INBOX_FRAMES: usize = 64;

/// Maximum total unread inbound payload bytes buffered before closing a flooding link (8 MiB).
#[cfg(any(test, target_arch = "wasm32"))]
const MAX_INBOX_BYTES: usize = 8 * 1024 * 1024;

/// Maximum inbound frames delivered to `Presenter` in a single `pump()` call.
#[cfg(target_arch = "wasm32")]
const MAX_FRAMES_PER_SYNC: usize = 32;

/// Returns `true` if `url` uses `wss://` or syntactic loopback-only `ws://`.
pub(crate) fn is_allowed_coordinator_url(url: &str) -> bool {
    let trimmed = url.trim();
    let Some((scheme, _)) = trimmed.split_once("://") else {
        return false;
    };
    if scheme.eq_ignore_ascii_case("wss") {
        return true;
    }
    scheme.eq_ignore_ascii_case("ws") && is_loopback_address(trimmed)
}

#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Debug, PartialEq, Eq)]
enum InboundEvent {
    Message {
        link: LinkId,
        micros: Option<u64>,
        bytes: Vec<u8>,
    },
    Closed {
        link: LinkId,
        micros: Option<u64>,
        why: LinkEnd,
    },
}

/// Bounded inbound coordinator queue enforcing both frame count and total buffered byte caps.
#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Default)]
struct BoundedInbox {
    queue: VecDeque<InboundEvent>,
    frames: usize,
    bytes: usize,
}

#[cfg(any(test, target_arch = "wasm32"))]
impl BoundedInbox {
    /// Enqueues a binary frame if within both frame count and byte budgets; returns `false`
    /// if the budget would be exceeded (caller should close the flooding socket).
    fn try_push_message(&mut self, link: LinkId, micros: Option<u64>, bytes: Vec<u8>) -> bool {
        let len = bytes.len();
        if self.frames >= MAX_INBOX_FRAMES || self.bytes.saturating_add(len) > MAX_INBOX_BYTES {
            return false;
        }
        self.frames += 1;
        self.bytes = self.bytes.saturating_add(len);
        self.queue.push_back(InboundEvent::Message {
            link,
            micros,
            bytes,
        });
        true
    }

    fn push_closed(&mut self, link: LinkId, micros: Option<u64>, why: LinkEnd) {
        self.queue
            .push_back(InboundEvent::Closed { link, micros, why });
    }

    fn pop_front(&mut self) -> Option<InboundEvent> {
        let event = self.queue.pop_front()?;
        if let InboundEvent::Message { ref bytes, .. } = event {
            self.frames = self.frames.saturating_sub(1);
            self.bytes = self.bytes.saturating_sub(bytes.len());
        }
        Some(event)
    }

    fn purge_messages(&mut self, dead_link: LinkId) {
        let mut removed_frames = 0usize;
        let mut removed_bytes = 0usize;
        self.queue.retain(|event| match event {
            InboundEvent::Message { link, bytes, .. } if *link == dead_link => {
                removed_frames += 1;
                removed_bytes = removed_bytes.saturating_add(bytes.len());
                false
            }
            _ => true,
        });
        self.frames = self.frames.saturating_sub(removed_frames);
        self.bytes = self.bytes.saturating_sub(removed_bytes);
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn load_sessions() -> Option<String> {
    let storage = web_sys::window()?.session_storage().ok()??;
    storage.get_item(SESSIONS_STORAGE_KEY).ok()?
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn store_sessions(text: Option<&str>) {
    let Some(storage) = web_sys::window().and_then(|w| w.session_storage().ok().flatten()) else {
        return;
    };
    match text {
        Some(value) => drop(storage.set_item(SESSIONS_STORAGE_KEY, value)),
        None => drop(storage.remove_item(SESSIONS_STORAGE_KEY)),
    }
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::{
        BoundedInbox, InboundEvent, MAX_FRAMES_PER_SYNC, MAX_PENDING_OUTGOING,
        is_allowed_coordinator_url,
    };
    use gemdota_present::api::{Dial, Instant, LinkEnd, LinkId, Presenter};
    use std::{
        cell::{Cell, RefCell},
        collections::{BTreeMap, VecDeque},
        rc::Rc,
    };
    use wasm_bindgen::{JsCast, closure::Closure};
    use web_sys::{BinaryType, CloseEvent, Event, MessageEvent, WebSocket};

    /// DOM event name dispatched on `window` whenever an asynchronous coordinator WebSocket
    /// event arrives, allowing `client.js` to drain coordinator messages even while the tab is
    /// hidden and animation frames are paused.
    const COORDINATOR_WAKE_EVENT: &str = "gemdota:coordinator";

    fn event_micros(event: &Event) -> Option<u64> {
        let ms = event.time_stamp();
        (ms.is_finite() && ms >= 0.0).then_some((ms * 1000.0) as u64)
    }

    fn notify_host() {
        if let Some(window) = web_sys::window()
            && let Ok(event) = Event::new(COORDINATOR_WAKE_EVENT)
        {
            drop(window.dispatch_event(&event));
        }
    }

    struct BrowserLink {
        ws: WebSocket,
        is_open: Rc<Cell<bool>>,
        pending: Rc<RefCell<VecDeque<Vec<u8>>>>,
        _onopen: Closure<dyn FnMut(Event)>,
        _onmessage: Closure<dyn FnMut(MessageEvent)>,
        _onerror: Closure<dyn FnMut(Event)>,
        _onclose: Closure<dyn FnMut(CloseEvent)>,
    }

    impl Drop for BrowserLink {
        fn drop(&mut self) {
            self.ws.set_onopen(None);
            self.ws.set_onmessage(None);
            self.ws.set_onerror(None);
            self.ws.set_onclose(None);
            drop(self.ws.close());
        }
    }

    #[derive(Default)]
    pub(crate) struct CoordinatorSockets {
        links: BTreeMap<LinkId, BrowserLink>,
        inbox: Rc<RefCell<BoundedInbox>>,
    }

    impl CoordinatorSockets {
        pub(crate) fn dial(&mut self, link: LinkId, dial: Dial) {
            self.hang_up(link);
            if !is_allowed_coordinator_url(&dial.url) {
                self.inbox
                    .borrow_mut()
                    .push_closed(link, None, LinkEnd::NotTrusted);
                return;
            }
            let Ok(ws) = WebSocket::new(&dial.url) else {
                self.inbox
                    .borrow_mut()
                    .push_closed(link, None, LinkEnd::Unreachable);
                return;
            };
            ws.set_binary_type(BinaryType::Arraybuffer);

            let is_open = Rc::new(Cell::new(false));
            let closed_reported = Rc::new(Cell::new(false));
            let pending = Rc::new(RefCell::new(VecDeque::<Vec<u8>>::new()));

            let open_flag = Rc::clone(&is_open);
            let open_pending = Rc::clone(&pending);
            let open_ws = ws.clone();
            let onopen = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
                open_flag.set(true);
                let mut queue = open_pending.borrow_mut();
                while let Some(frame) = queue.pop_front() {
                    if open_ws.send_with_u8_array(&frame).is_err() {
                        break;
                    }
                }
            });

            let msg_inbox = Rc::clone(&self.inbox);
            let msg_closed = Rc::clone(&closed_reported);
            let msg_ws = ws.clone();
            let max_bytes = dial.max_message_bytes;
            let onmessage = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
                if msg_closed.get() {
                    return;
                }
                let micros = event_micros(event.unchecked_ref());
                let Ok(buffer) = event.data().dyn_into::<js_sys::ArrayBuffer>() else {
                    msg_closed.set(true);
                    drop(msg_ws.close());
                    {
                        let mut inbox = msg_inbox.borrow_mut();
                        inbox.purge_messages(link);
                        inbox.push_closed(link, micros, LinkEnd::NotThisService);
                    }
                    notify_host();
                    return;
                };
                let bytes = js_sys::Uint8Array::new(&buffer).to_vec();
                if bytes.len() > max_bytes {
                    msg_closed.set(true);
                    drop(msg_ws.close());
                    {
                        let mut inbox = msg_inbox.borrow_mut();
                        inbox.purge_messages(link);
                        inbox.push_closed(link, micros, LinkEnd::NotThisService);
                    }
                    notify_host();
                    return;
                }
                {
                    let mut inbox = msg_inbox.borrow_mut();
                    if !inbox.try_push_message(link, micros, bytes) {
                        msg_closed.set(true);
                        drop(msg_ws.close());
                        inbox.purge_messages(link);
                        inbox.push_closed(link, micros, LinkEnd::Closed);
                    }
                }
                notify_host();
            });

            let err_inbox = Rc::clone(&self.inbox);
            let err_closed = Rc::clone(&closed_reported);
            let err_open = Rc::clone(&is_open);
            let onerror = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
                if !err_closed.replace(true) {
                    let micros = event_micros(&event);
                    let why = if err_open.get() {
                        LinkEnd::Closed
                    } else {
                        LinkEnd::Unreachable
                    };
                    err_inbox.borrow_mut().push_closed(link, micros, why);
                    notify_host();
                }
            });

            let close_inbox = Rc::clone(&self.inbox);
            let close_reported = Rc::clone(&closed_reported);
            let close_open = Rc::clone(&is_open);
            let onclose = Closure::<dyn FnMut(CloseEvent)>::new(move |event: CloseEvent| {
                if !close_reported.replace(true) {
                    let micros = event_micros(event.unchecked_ref());
                    let why = if close_open.get() {
                        LinkEnd::Closed
                    } else {
                        LinkEnd::Unreachable
                    };
                    close_inbox.borrow_mut().push_closed(link, micros, why);
                    notify_host();
                }
            });

            ws.set_onopen(Some(onopen.as_ref().unchecked_ref()));
            ws.set_onmessage(Some(onmessage.as_ref().unchecked_ref()));
            ws.set_onerror(Some(onerror.as_ref().unchecked_ref()));
            ws.set_onclose(Some(onclose.as_ref().unchecked_ref()));

            self.links.insert(
                link,
                BrowserLink {
                    ws,
                    is_open,
                    pending,
                    _onopen: onopen,
                    _onmessage: onmessage,
                    _onerror: onerror,
                    _onclose: onclose,
                },
            );
        }

        pub(crate) fn hang_up(&mut self, link: LinkId) {
            self.links.remove(&link);
            self.inbox.borrow_mut().purge_messages(link);
        }

        pub(crate) fn pump(
            &mut self,
            presenter: &mut Presenter,
            fallback_at: Instant,
            mut stamp: impl FnMut(u64) -> Result<Instant, String>,
        ) {
            let mut delivered_messages = 0usize;
            while delivered_messages < MAX_FRAMES_PER_SYNC {
                let next = self.inbox.borrow_mut().pop_front();
                let Some(event) = next else { break };
                match event {
                    InboundEvent::Message {
                        link,
                        micros,
                        bytes,
                    } => {
                        delivered_messages += 1;
                        let at = micros.and_then(|m| stamp(m).ok()).unwrap_or(fallback_at);
                        if self.links.contains_key(&link)
                            && presenter.on_coordinator_message(at, link, &bytes).is_err()
                        {
                            presenter.on_service_unreachable();
                        }
                    }
                    InboundEvent::Closed { link, micros, why } => {
                        self.links.remove(&link);
                        let at = micros.and_then(|m| stamp(m).ok()).unwrap_or(fallback_at);
                        if presenter.on_coordinator_closed(at, link, why).is_err() {
                            presenter.on_service_unreachable();
                        }
                    }
                }
            }
            self.flush(presenter);
        }

        pub(crate) fn flush(&mut self, presenter: &mut Presenter) {
            for (&link, entry) in &self.links {
                while let Some(frame) = presenter.next_coordinator_outgoing(link) {
                    if entry.is_open.get() && entry.ws.ready_state() == WebSocket::OPEN {
                        if entry.ws.send_with_u8_array(&frame).is_err() {
                            break;
                        }
                    } else {
                        let mut queue = entry.pending.borrow_mut();
                        if queue.len() < MAX_PENDING_OUTGOING {
                            queue.push_back(frame);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod hostless {
    use super::is_allowed_coordinator_url;
    use gemdota_present::api::{Dial, Instant, LinkEnd, LinkId, Presenter};
    use std::collections::VecDeque;

    #[derive(Default)]
    pub(crate) struct CoordinatorSockets {
        closed: VecDeque<(LinkId, LinkEnd)>,
    }

    impl CoordinatorSockets {
        pub(crate) fn dial(&mut self, link: LinkId, dial: Dial) {
            let why = if is_allowed_coordinator_url(&dial.url) {
                LinkEnd::Unreachable
            } else {
                LinkEnd::NotTrusted
            };
            self.closed.push_back((link, why));
        }

        pub(crate) fn hang_up(&mut self, link: LinkId) {
            self.closed.retain(|&(id, _)| id != link);
        }

        pub(crate) fn pump(
            &mut self,
            presenter: &mut Presenter,
            fallback_at: Instant,
            _stamp: impl FnMut(u64) -> Result<Instant, String>,
        ) {
            while let Some((link, why)) = self.closed.pop_front() {
                if presenter
                    .on_coordinator_closed(fallback_at, link, why)
                    .is_err()
                {
                    presenter.on_service_unreachable();
                }
            }
        }

        pub(crate) fn flush(&mut self, _presenter: &mut Presenter) {}
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) use browser::CoordinatorSockets;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use hostless::CoordinatorSockets;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_coordinator_allows_wss_and_loopback_ws_only() {
        assert!(is_allowed_coordinator_url(
            "wss://arena.example.org/control"
        ));
        assert!(is_allowed_coordinator_url("ws://127.0.0.1:4460/control"));
        assert!(is_allowed_coordinator_url("ws://[::1]:4460/control"));
        for bad in [
            "ws://arena.example.org/control",
            "ws://localhost:4460/control",
            "ws://192.168.1.5:4460/control",
            "http://127.0.0.1:4460/control",
            "tcp://127.0.0.1:4460",
            "",
        ] {
            assert!(
                !is_allowed_coordinator_url(bad),
                "expected forbidden URL {bad:?}"
            );
        }
    }

    #[test]
    fn web_bounded_inbox_enforces_frame_and_byte_caps_and_purges_closed_links() {
        let mut inbox = BoundedInbox::default();
        let link = LinkId::from_raw(1);

        // Byte budget cap (8 MiB): two 4 MiB frames fit, a third overflows and is rejected.
        assert!(inbox.try_push_message(link, Some(1_000), vec![0u8; 4 * 1024 * 1024]));
        assert!(inbox.try_push_message(link, Some(2_000), vec![0u8; 4 * 1024 * 1024]));
        assert!(!inbox.try_push_message(link, Some(3_000), vec![0u8; 1]));
        inbox.purge_messages(link);
        assert_eq!((inbox.frames, inbox.bytes), (0, 0));

        // Frame count cap (64): 64 small frames fit, 65th is rejected.
        for i in 0..MAX_INBOX_FRAMES {
            assert!(inbox.try_push_message(link, Some(i as u64), vec![1u8; 16]));
        }
        assert!(!inbox.try_push_message(link, Some(999), vec![1u8; 16]));
        // Closed notifications are never blocked by frame/byte caps and survive message purges.
        inbox.push_closed(link, Some(5_000), LinkEnd::Closed);
        inbox.purge_messages(link);
        assert_eq!(
            inbox.pop_front(),
            Some(InboundEvent::Closed {
                link,
                micros: Some(5_000),
                why: LinkEnd::Closed,
            })
        );
        assert!(inbox.try_push_message(link, Some(6_000), vec![1u8; 16]));
        assert_eq!(
            inbox.pop_front(),
            Some(InboundEvent::Message {
                link,
                micros: Some(6_000),
                bytes: vec![1u8; 16],
            })
        );
    }
}
