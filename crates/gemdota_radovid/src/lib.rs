//! Pure protocol-v27 coordinator adapter bridging [`gemdota_coordinator`] and
//! [`radovid_proto`].
//!
//! This crate performs strictly deterministic frame encoding, decoding, and
//! state translation with zero sockets, zero wall-clock reads, and zero unsafe
//! code. Native and browser hosts own WebSocket I/O and pump binary frames
//! through [`gemdota_coordinator::Desk`].

#![forbid(unsafe_code)]

#[cfg(all(gemdota_product, feature = "fixture"))]
compile_error!("DotaOSS product cannot contain test features");

mod error;
mod session;
mod translate;

#[cfg(feature = "fixture")]
pub mod fixture;

pub use translate::{decode_session_token, encode_session_token};

use gemdota_coordinator::{
    AccountRules, Connector, Descriptor, Dial, Fault, FaultKind, Features, Opened, TextRule,
    is_loopback_address,
};
use session::RadovidSession;
use std::net::{Ipv4Addr, Ipv6Addr};

/// Stable service descriptor identifier persisted in player account files.
pub const SERVICE_ID: &str = "radovid";

/// Default client identification label sent in `Hello`.
const DEFAULT_CLIENT_LABEL: &str = "gemdota";

/// Standard port omitted when canonicalizing plaintext loopback `ws://` URLs.
const DEFAULT_WS_PORT: u16 = 80;

/// Static coordinator descriptor registered by hosts for Radovid services.
pub static DESCRIPTOR: Descriptor = Descriptor {
    id: SERVICE_ID,
    offers: "DotaOSS_Services_OffersAccount",
    nickname: TextRule {
        longest: radovid_proto::MAX_NICKNAME_LEN,
        admits: radovid_proto::valid_nickname,
        fault: "DotaOSS_Accounts_BadNickname",
    },
    account: Some(AccountRules {
        login: TextRule {
            longest: radovid_proto::MAX_LOGIN_LEN,
            admits: radovid_proto::valid_login,
            fault: "DotaOSS_Accounts_BadLogin",
        },
        password: TextRule {
            longest: radovid_proto::MAX_PASSWORD_LEN,
            admits: radovid_proto::valid_password,
            fault: "DotaOSS_Accounts_BadPassword",
        },
        has_avatar: true,
    }),
    features: Features {
        queues: true,
        ladder: true,
        lobbies: true,
    },
};

/// Factory opening protocol-v27 sessions bound to one game wire fingerprint.
#[derive(Clone, Debug)]
pub struct RadovidConnector {
    game_fingerprint: u64,
    client_label: String,
}

impl RadovidConnector {
    /// Creates a connector advertising `game_fingerprint` with the default client label.
    #[must_use]
    pub fn new(game_fingerprint: u64) -> Self {
        Self {
            game_fingerprint,
            client_label: DEFAULT_CLIENT_LABEL.to_owned(),
        }
    }

    /// Creates a connector advertising `game_fingerprint` and a sanitized `client_label`.
    #[must_use]
    pub fn with_client_label(game_fingerprint: u64, client_label: impl Into<String>) -> Self {
        let mut label = translate::sanitize_client_label(&client_label.into());
        if label.is_empty() {
            label = DEFAULT_CLIENT_LABEL.to_owned();
        }
        Self {
            game_fingerprint,
            client_label: label,
        }
    }
}

impl Connector for RadovidConnector {
    fn descriptor(&self) -> &'static Descriptor {
        &DESCRIPTOR
    }

    fn open(&self, address: &str, _nickname: &str) -> Result<Opened, Fault> {
        let (url, is_local) = normalize_control_url(address)?;
        let session =
            RadovidSession::new(self.game_fingerprint, self.client_label.clone(), is_local);
        Ok(Opened {
            session: Box::new(session),
            dial: Some(Dial {
                url,
                max_message_bytes: radovid_proto::MAX_MESSAGE_BYTES,
            }),
        })
    }
}

/// Convenience constructor returning a boxed [`Connector`] for `game_fingerprint`.
#[must_use]
pub fn connector(game_fingerprint: u64) -> Box<dyn Connector> {
    Box::new(RadovidConnector::new(game_fingerprint))
}

/// Normalizes a user-supplied service address into a `/control` WebSocket URL
/// and returns `(control_url, is_local_loopback)`.
///
/// Remote services always require TLS (`wss://`, or `https://` / bare host
/// normalized to `wss://`). Plaintext `ws://` is permitted strictly for
/// syntactic loopback IP literals (`127.0.0.0/8` or `[::1]`) and rejected for
/// domains (including `localhost`) and remote hosts.
pub fn normalize_control_url(address: &str) -> Result<(String, bool), Fault> {
    let trimmed = address.trim();
    if trimmed.is_empty()
        || trimmed.len() > radovid_proto::MAX_SERVICE_ADDRESS_BYTES
        || trimmed
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(Fault::new(FaultKind::BadAddress));
    }

    if let Some((scheme, rest)) = trimmed.split_once("://")
        && scheme.eq_ignore_ascii_case("ws")
    {
        return normalize_loopback_ws(trimmed, rest);
    }

    let canonical =
        radovid_proto::service_address(trimmed).map_err(|_| Fault::new(FaultKind::BadAddress))?;
    let is_local = is_loopback_address(&canonical);
    Ok((radovid_proto::control_url(&canonical), is_local))
}

fn normalize_loopback_ws(full: &str, rest: &str) -> Result<(String, bool), Fault> {
    if !is_loopback_address(full) {
        return Err(Fault::new(FaultKind::BadAddress));
    }
    let at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(at);
    if tail.contains(['?', '#']) || authority.contains('@') {
        return Err(Fault::new(FaultKind::BadAddress));
    }
    let (host, port) = parse_loopback_authority(authority)?;
    let path = canonical_ws_path(tail)?;
    let port_suffix = match port {
        Some(DEFAULT_WS_PORT) | None => String::new(),
        Some(port) => format!(":{port}"),
    };
    let base = format!("ws://{host}{port_suffix}{path}");
    if base.len() > radovid_proto::MAX_SERVICE_ADDRESS_BYTES {
        return Err(Fault::new(FaultKind::BadAddress));
    }
    Ok((radovid_proto::control_url(&base), true))
}

fn parse_loopback_authority(authority: &str) -> Result<(String, Option<u16>), Fault> {
    let (host, port_text) = if let Some(rest) = authority.strip_prefix('[') {
        let (host, tail) = rest
            .split_once(']')
            .ok_or_else(|| Fault::new(FaultKind::BadAddress))?;
        let ip = host
            .parse::<Ipv6Addr>()
            .map_err(|_| Fault::new(FaultKind::BadAddress))?;
        if !ip.is_loopback() {
            return Err(Fault::new(FaultKind::BadAddress));
        }
        let port = match tail {
            "" => None,
            tail => Some(
                tail.strip_prefix(':')
                    .ok_or_else(|| Fault::new(FaultKind::BadAddress))?,
            ),
        };
        (format!("[{ip}]"), port)
    } else {
        let (host, port) = authority
            .split_once(':')
            .map_or((authority, None), |(host, port)| (host, Some(port)));
        let ip = host
            .parse::<Ipv4Addr>()
            .map_err(|_| Fault::new(FaultKind::BadAddress))?;
        if !ip.is_loopback() {
            return Err(Fault::new(FaultKind::BadAddress));
        }
        (ip.to_string(), port)
    };
    let port = port_text
        .map(|raw| {
            if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Fault::new(FaultKind::BadAddress));
            }
            match raw.parse::<u16>() {
                Ok(0) | Err(_) => Err(Fault::new(FaultKind::BadAddress)),
                Ok(port) => Ok(port),
            }
        })
        .transpose()?;
    Ok((host, port))
}

fn canonical_ws_path(tail: &str) -> Result<String, Fault> {
    if tail.contains("//") {
        return Err(Fault::new(FaultKind::BadAddress));
    }
    let path = tail.trim_end_matches('/');
    let path = path.strip_suffix("/control").unwrap_or(path);
    if path.is_empty() {
        return Ok(String::new());
    }
    let graphic = path.bytes().all(|b| b.is_ascii_graphic());
    if !graphic || path.contains(['\\', '@']) || path.ends_with("/control") {
        return Err(Fault::new(FaultKind::BadAddress));
    }
    Ok(path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_wss_and_loopback_ws_only() {
        assert_eq!(
            normalize_control_url("play.example.org"),
            Ok(("wss://play.example.org/control".into(), false))
        );
        assert_eq!(
            normalize_control_url("wss://play.example.org:443/control"),
            Ok(("wss://play.example.org/control".into(), false))
        );
        assert_eq!(
            normalize_control_url("https://play.example.org:8443/lobby?x=1#y"),
            Ok(("wss://play.example.org:8443/control".into(), false))
        );
        assert_eq!(
            normalize_control_url("127.0.0.1:4460"),
            Ok(("wss://127.0.0.1:4460/control".into(), true))
        );
        assert_eq!(
            normalize_control_url("ws://127.0.0.1:4460"),
            Ok(("ws://127.0.0.1:4460/control".into(), true))
        );
        assert_eq!(
            normalize_control_url("ws://127.0.0.1:443/control"),
            Ok(("ws://127.0.0.1:443/control".into(), true))
        );
        assert_eq!(
            normalize_control_url("ws://127.0.0.1:80/"),
            Ok(("ws://127.0.0.1/control".into(), true))
        );
        assert_eq!(
            normalize_control_url("ws://[::1]:4460/api"),
            Ok(("ws://[::1]:4460/api/control".into(), true))
        );

        for rejected in [
            "",
            "   ",
            "ws://example.org",
            "ws://example.org:4460",
            "ws://localhost:4460",
            "ws://192.168.1.10:4460",
            "ws://0.0.0.0:4460",
            "ws://127.0.0.1:0",
            "ws://127.0.0.1:4460?q=1",
            "ws://user@127.0.0.1:4460",
            "ws://127.0.0.1:4460/control/control",
            "http://127.0.0.1:4460",
            "ftp://play.example.org",
            "wss://play.example.org/control?x=1",
        ] {
            assert_eq!(
                normalize_control_url(rejected),
                Err(Fault::new(FaultKind::BadAddress)),
                "expected rejection for {rejected:?}"
            );
        }
    }
}
