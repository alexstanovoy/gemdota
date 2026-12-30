//! Multi-endpoint game server address representation and security validation.
//!
//! Direct match servers carry the raw address entered by the player.
//! Coordinator match assignments carry one to [`MAX_ENDPOINTS`] validated
//! [`GameEndpoint`] entries so native and browser hosts can select their most
//! efficient transport while sharing the same seat ticket.
//!
//! Unencrypted transports ([`GameTransport::Tcp`] and [`GameTransport::Ws`])
//! are rejected for coordinator-assigned seats unless both the coordinator and
//! the game server endpoint are strictly local loopback IP literals.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Maximum number of endpoints accepted for one assigned game server.
pub const MAX_ENDPOINTS: usize = 8;

/// Maximum UTF-8 byte length of a single advertised game endpoint URL.
pub const MAX_ENDPOINT_URL_LEN: usize = 512;

/// Preferred game-server transport order for native desktop hosts with TLS TCP and WebSocket
/// transport support.
pub const NATIVE_TRANSPORTS: &[GameTransport] = &[
    GameTransport::TlsTcp,
    GameTransport::Wss,
    GameTransport::Tcp,
    GameTransport::Ws,
];

/// Preferred game-server transport order for web browser hosts.
pub const WEB_TRANSPORTS: &[GameTransport] = &[GameTransport::Wss, GameTransport::Ws];

/// Transport protocol spoken by a [`GameEndpoint`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GameTransport {
    /// Direct TCP secured with TLS (`tls://host:port`).
    TlsTcp,
    /// WebSocket over TLS (`wss://host[:port][/path]`).
    Wss,
    /// Plain TCP (`tcp://host:port` or `host:port`); loopback only for coordinator handoffs.
    Tcp,
    /// Plain WebSocket (`ws://host[:port][/path]`); loopback only for coordinator handoffs.
    Ws,
    /// QUIC (`quic://host:port`).
    Quic,
    /// WebTransport over HTTP/3 (`https://host[:port][/path]`).
    WebTransport,
}

impl GameTransport {
    /// Returns `true` if this transport encrypts traffic (including the seat key) with TLS.
    #[must_use]
    pub const fn is_encrypted(self) -> bool {
        matches!(
            self,
            Self::TlsTcp | Self::Wss | Self::Quic | Self::WebTransport
        )
    }
}

/// One validated network endpoint of a launched game server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameEndpoint {
    transport: GameTransport,
    url: String,
}

impl GameEndpoint {
    /// Validates one endpoint advertised by a coordinator for a match seat.
    ///
    /// Enforces scheme consistency, printable ASCII bounds (`1..=MAX_ENDPOINT_URL_LEN`),
    /// strict RFC authority syntax, and the TLS-or-local-loopback rule: plaintext
    /// [`GameTransport::Tcp`] and [`GameTransport::Ws`] endpoints are only accepted
    /// when `coordinator_is_local` is `true` and the endpoint host is a loopback IP.
    #[must_use]
    pub fn told_by(
        transport: GameTransport,
        url: &str,
        coordinator_is_local: bool,
    ) -> Option<Self> {
        let host = validate_endpoint_url(transport, url)?;
        if !transport.is_encrypted() && !(coordinator_is_local && host.is_loopback()) {
            return None;
        }
        // Canonicalize the URL scheme to lowercase so downstream endpoint parsers
        // (`dotaoss_client_sdk::Endpoint::parse`) always recognize `wss://`, `ws://`, etc.
        let first_delim = url.find(['/', '?', '#']).unwrap_or(url.len());
        let canonical = match url.find("://") {
            Some(pos) if pos < first_delim => {
                format!("{}{}", url[..pos].to_ascii_lowercase(), &url[pos..])
            }
            _ => url.to_owned(),
        };
        Some(Self {
            transport,
            url: canonical,
        })
    }

    /// Infers [`GameTransport`] from an explicit URL scheme (`tls://`, `wss://`,
    /// `ws://`, `tcp://`, `quic://`, `https://`) and validates with [`Self::told_by`].
    #[must_use]
    pub fn parse_told_by(url: &str, coordinator_is_local: bool) -> Option<Self> {
        let (scheme, _) = url.split_once("://")?;
        let transport = match scheme.to_ascii_lowercase().as_str() {
            "tls" => GameTransport::TlsTcp,
            "wss" => GameTransport::Wss,
            "ws" => GameTransport::Ws,
            "tcp" => GameTransport::Tcp,
            "quic" => GameTransport::Quic,
            "https" => GameTransport::WebTransport,
            _ => return None,
        };
        Self::told_by(transport, url, coordinator_is_local)
    }

    #[must_use]
    pub const fn transport(&self) -> GameTransport {
        self.transport
    }

    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum AddressKind {
    /// Address typed or saved by the player for direct connection (no coordinator ticket).
    Direct(String),
    /// One to [`MAX_ENDPOINTS`] validated endpoints advertised by a coordinator.
    Endpoints(Vec<GameEndpoint>),
}

/// Reachable game server address(es) carried by an [`Assignment`](crate::Assignment).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameAddress(AddressKind);

impl GameAddress {
    /// The address typed or kept directly by the player for a plain match server.
    #[must_use]
    pub fn chosen_by_player(text: &str) -> Self {
        Self(AddressKind::Direct(text.to_owned()))
    }

    /// Single-endpoint coordinator assignment validated from an explicit URL scheme.
    #[must_use]
    pub fn told_by(text: &str, coordinator_is_local: bool) -> Option<Self> {
        let endpoint = GameEndpoint::parse_told_by(text, coordinator_is_local)?;
        Some(Self(AddressKind::Endpoints(vec![endpoint])))
    }

    /// Builds a multi-endpoint assignment from already-validated [`GameEndpoint`]s.
    ///
    /// Returns `None` if `endpoints` is empty or exceeds [`MAX_ENDPOINTS`].
    #[must_use]
    pub fn from_endpoints(endpoints: Vec<GameEndpoint>) -> Option<Self> {
        if endpoints.is_empty() || endpoints.len() > MAX_ENDPOINTS {
            return None;
        }
        Some(Self(AddressKind::Endpoints(endpoints)))
    }

    /// Validates a sequence of `(transport, url)` pairs from a coordinator handoff.
    ///
    /// Fails closed (returns `None`) if empty, longer than [`MAX_ENDPOINTS`], or
    /// if any advertised endpoint fails [`GameEndpoint::told_by`].
    #[must_use]
    pub fn told_endpoints<'a>(
        endpoints: impl IntoIterator<Item = (GameTransport, &'a str)>,
        coordinator_is_local: bool,
    ) -> Option<Self> {
        let mut validated = Vec::new();
        for (transport, url) in endpoints {
            if validated.len() >= MAX_ENDPOINTS {
                return None;
            }
            validated.push(GameEndpoint::told_by(transport, url, coordinator_is_local)?);
        }
        Self::from_endpoints(validated)
    }

    /// Returns `true` if this address came directly from player input rather than
    /// coordinator-advertised endpoints.
    #[must_use]
    pub const fn is_direct(&self) -> bool {
        matches!(self.0, AddressKind::Direct(_))
    }

    /// All advertised coordinator endpoints (empty for player-chosen direct addresses).
    #[must_use]
    pub fn endpoints(&self) -> &[GameEndpoint] {
        match &self.0 {
            AddressKind::Direct(_) => &[],
            AddressKind::Endpoints(endpoints) => endpoints,
        }
    }

    /// Returns the first coordinator endpoint matching `transport`, if any.
    #[must_use]
    pub fn endpoint(&self, transport: GameTransport) -> Option<&GameEndpoint> {
        self.endpoints()
            .iter()
            .find(|endpoint| endpoint.transport == transport)
    }

    /// Returns the first coordinator endpoint matching any transport in `preference`,
    /// checked in caller priority order.
    #[must_use]
    pub fn preferred_endpoint(&self, preference: &[GameTransport]) -> Option<&GameEndpoint> {
        preference
            .iter()
            .find_map(|&transport| self.endpoint(transport))
    }

    /// Returns the best dialable address string for a host supporting `preference`.
    ///
    /// Player-chosen direct addresses always return their stored text. Multi-endpoint
    /// coordinator addresses select the highest-priority supported transport or return
    /// `None` if no advertised transport is supported by the host.
    #[must_use]
    pub fn preferred(&self, preference: &[GameTransport]) -> Option<&str> {
        match &self.0 {
            AddressKind::Direct(text) => Some(text.as_str()),
            AddressKind::Endpoints(_) => self.preferred_endpoint(preference).map(GameEndpoint::url),
        }
    }

    /// Primary address string: the direct text or the first advertised endpoint URL.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match &self.0 {
            AddressKind::Direct(text) => text.as_str(),
            AddressKind::Endpoints(endpoints) => endpoints[0].url(),
        }
    }
}

/// Returns `true` when `address` (with or without a known URL scheme, port, or path)
/// syntactically parses as a loopback IP literal (`127.0.0.0/8` or `::1`).
///
/// Rejects unknown URL schemes and never performs DNS resolution.
#[must_use]
pub fn is_loopback_address(address: &str) -> bool {
    let trimmed = address.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_ENDPOINT_URL_LEN
        || !trimmed.bytes().all(|b| b.is_ascii_graphic())
        || trimmed.contains(['\\', '@'])
    {
        return false;
    }
    let first_delim = trimmed.find(['/', '?', '#']).unwrap_or(trimmed.len());
    let rest = match trimmed.find("://") {
        Some(pos) if pos < first_delim => {
            if !is_known_scheme(&trimmed[..pos]) {
                return false;
            }
            &trimmed[pos + 3..]
        }
        Some(_) => return false,
        None => trimmed,
    };
    let split = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..split];
    parse_authority(authority).is_some_and(|(host, _)| host.is_loopback())
}

fn is_known_scheme(scheme: &str) -> bool {
    matches!(
        scheme.to_ascii_lowercase().as_str(),
        "wss" | "ws" | "https" | "http" | "tls" | "tcp" | "quic"
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParsedHost {
    Ip(IpAddr),
    Domain,
}

impl ParsedHost {
    const fn is_loopback(self) -> bool {
        match self {
            Self::Ip(ip) => ip.is_loopback(),
            Self::Domain => false,
        }
    }
}

/// Maximum DNS label byte length (RFC 1035).
const MAX_DNS_LABEL_LEN: usize = 63;

/// Maximum DNS hostname byte length (RFC 1035).
const MAX_DNS_HOST_LEN: usize = 253;

fn is_strict_dns_label(label: &str) -> bool {
    (1..=MAX_DNS_LABEL_LEN).contains(&label.len())
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

fn parse_authority(authority: &str) -> Option<(ParsedHost, Option<u16>)> {
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        let address = host.parse::<Ipv6Addr>().ok()?;
        let port = match tail {
            "" => None,
            tail => Some(tail.strip_prefix(':')?),
        };
        (ParsedHost::Ip(IpAddr::V6(address)), port)
    } else {
        let (host, port) = authority
            .split_once(':')
            .map_or((authority, None), |(host, port)| (host, Some(port)));
        let valid_labels =
            host.len() <= MAX_DNS_HOST_LEN && host.split('.').all(is_strict_dns_label);
        if host.is_empty() || !valid_labels {
            return None;
        }
        let parsed = if host
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
        {
            ParsedHost::Ip(IpAddr::V4(host.parse::<Ipv4Addr>().ok()?))
        } else {
            ParsedHost::Domain
        };
        (parsed, port)
    };
    let port = match port {
        None => None,
        Some(port) => {
            if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let value = port.parse::<u16>().ok()?;
            if value == 0 {
                return None;
            }
            Some(value)
        }
    };
    Some((host, port))
}

fn validate_endpoint_url(transport: GameTransport, url: &str) -> Option<ParsedHost> {
    if url.is_empty()
        || url.len() > MAX_ENDPOINT_URL_LEN
        || !url.bytes().all(|b| b.is_ascii_graphic())
        || url.contains(['\\', '@'])
    {
        return None;
    }
    let first_delim = url.find(['/', '?', '#']).unwrap_or(url.len());
    let rest = match url.find("://") {
        Some(pos) if pos < first_delim => {
            let scheme = &url[..pos];
            let ok = match transport {
                GameTransport::TlsTcp => scheme.eq_ignore_ascii_case("tls"),
                GameTransport::Wss => scheme.eq_ignore_ascii_case("wss"),
                GameTransport::Tcp => scheme.eq_ignore_ascii_case("tcp"),
                GameTransport::Ws => scheme.eq_ignore_ascii_case("ws"),
                GameTransport::Quic => scheme.eq_ignore_ascii_case("quic"),
                GameTransport::WebTransport => scheme.eq_ignore_ascii_case("https"),
            };
            if !ok {
                return None;
            }
            &url[pos + 3..]
        }
        Some(_) => return None,
        None => {
            if transport != GameTransport::Tcp {
                return None;
            }
            url
        }
    };
    let split = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(split);
    let (host, port) = parse_authority(authority)?;
    let requires_port = matches!(
        transport,
        GameTransport::TlsTcp | GameTransport::Tcp | GameTransport::Quic
    );
    if requires_port {
        return (port.is_some() && tail.is_empty()).then_some(host);
    }
    if tail.contains("://") || tail.contains('#') {
        return None;
    }
    let path = tail.split_once('?').map_or(tail, |(path, _)| path);
    (!path.contains("//")).then_some(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypted_and_loopback_policy_is_enforced_across_all_transports() {
        for (transport, url, local, expected) in [
            (
                GameTransport::TlsTcp,
                "tls://game.example.org:20003",
                false,
                true,
            ),
            (GameTransport::TlsTcp, "tls://[::1]:20003", false, true),
            (
                GameTransport::Wss,
                "wss://game.example.org:20004/m42",
                false,
                true,
            ),
            (GameTransport::Wss, "wss://10.0.0.5:443", false, true),
            (
                GameTransport::Quic,
                "quic://game.example.org:20005",
                false,
                true,
            ),
            (
                GameTransport::WebTransport,
                "https://game.example.org/wt",
                false,
                true,
            ),
            (GameTransport::Ws, "ws://127.0.0.1:7000", true, true),
            (GameTransport::Ws, "ws://[::1]:7000/m1", true, true),
            (GameTransport::Ws, "ws://127.0.0.1:7000", false, false),
            (GameTransport::Ws, "ws://game.example.org:7000", true, false),
            (GameTransport::Ws, "ws://localhost:7000", true, false),
            (GameTransport::Tcp, "tcp://127.0.0.1:7000", true, true),
            (GameTransport::Tcp, "127.0.0.1:7000", true, true),
            (GameTransport::Tcp, "[::1]:7000", true, true),
            (GameTransport::Tcp, "tcp://127.0.0.1:7000", false, false),
            (GameTransport::Tcp, "tcp://10.0.0.5:7000", true, false),
            (
                GameTransport::TlsTcp,
                "tls://game.example.org",
                false,
                false,
            ),
            (
                GameTransport::TlsTcp,
                "tls://game.example.org:20003/path",
                false,
                false,
            ),
            (
                GameTransport::Wss,
                "wss://user@game.example.org",
                false,
                false,
            ),
            (
                GameTransport::Wss,
                "wss://game.example.org//bad",
                false,
                false,
            ),
            (
                GameTransport::Wss,
                "wss://game.example.org#frag",
                false,
                false,
            ),
            (GameTransport::Wss, "wss://a b", false, false),
            (GameTransport::Wss, "ws://game.example.org", false, false),
        ] {
            assert_eq!(
                GameEndpoint::told_by(transport, url, local).is_some(),
                expected,
                "{transport:?} {url:?} local={local}"
            );
        }
    }

    #[test]
    fn multi_endpoint_selection_respects_native_and_web_preferences() {
        let addr = GameAddress::told_endpoints(
            [
                (GameTransport::TlsTcp, "tls://game.example.org:20003"),
                (GameTransport::Wss, "wss://game.example.org:20004/m42"),
            ],
            false,
        )
        .expect("valid dual-endpoint address");
        assert!(!addr.is_direct());
        assert_eq!(addr.endpoints().len(), 2);
        assert_eq!(
            addr.preferred(NATIVE_TRANSPORTS),
            Some("tls://game.example.org:20003")
        );
        assert_eq!(
            addr.preferred(WEB_TRANSPORTS),
            Some("wss://game.example.org:20004/m42")
        );

        let native_only = GameAddress::told_endpoints(
            [(GameTransport::TlsTcp, "tls://game.example.org:20003")],
            false,
        )
        .expect("valid native-only address");
        assert_eq!(native_only.preferred(WEB_TRANSPORTS), None);
        assert_eq!(
            native_only.preferred(NATIVE_TRANSPORTS),
            Some("tls://game.example.org:20003")
        );

        let direct = GameAddress::chosen_by_player("127.0.0.1:7420");
        assert!(direct.is_direct());
        assert_eq!(direct.preferred(NATIVE_TRANSPORTS), Some("127.0.0.1:7420"));
        assert_eq!(direct.preferred(WEB_TRANSPORTS), Some("127.0.0.1:7420"));
    }

    #[test]
    fn endpoint_count_and_url_length_limits_are_enforced() {
        assert_eq!(GameAddress::from_endpoints(Vec::new()), None);
        let nine = (0..=MAX_ENDPOINTS)
            .map(|i| {
                GameEndpoint::told_by(
                    GameTransport::Wss,
                    &format!("wss://g{i}.example.org"),
                    false,
                )
                .expect("valid")
            })
            .collect();
        assert_eq!(GameAddress::from_endpoints(nine), None);

        let too_long = format!("wss://example.org/{}", "a".repeat(MAX_ENDPOINT_URL_LEN));
        assert_eq!(
            GameEndpoint::told_by(GameTransport::Wss, &too_long, false),
            None
        );
    }

    #[test]
    fn loopback_address_detection_matches_ip_literals_only() {
        for (addr, expected) in [
            ("wss://127.0.0.1:4460/control", true),
            ("127.0.0.1:7420", true),
            ("wss://[::1]:4460", true),
            ("127.1.2.3", true),
            ("wss://play.example.org", false),
            ("wss://localhost:4460", false),
            ("10.0.0.1:7420", false),
            ("", false),
        ] {
            assert_eq!(is_loopback_address(addr), expected, "{addr:?}");
        }
    }

    #[test]
    fn hosts_never_prefer_a_transport_they_cannot_dial() {
        let game = GameAddress::told_endpoints(
            [
                (GameTransport::Quic, "quic://g.example.org:20005"),
                (GameTransport::WebTransport, "https://g.example.org/wt"),
                (GameTransport::Wss, "wss://g.example.org/m"),
            ],
            false,
        )
        .expect("valid endpoints");
        assert_eq!(
            game.preferred(NATIVE_TRANSPORTS),
            Some("wss://g.example.org/m")
        );
        assert!(!NATIVE_TRANSPORTS.contains(&GameTransport::Quic));
        assert!(!WEB_TRANSPORTS.contains(&GameTransport::WebTransport));
    }

    #[test]
    fn hostile_loopback_spellings_never_admit_plaintext() {
        for host in [
            "localhost",
            "localhost.evil.com",
            "127.0.0.1.evil.com",
            "127.0.0.1.",
            "127.1",
            "0177.0.0.1",
            "0x7f.0.0.1",
            "0x7f000001",
            "2130706433",
            "127.0.0.01",
            "0.0.0.0",
            "[::]",
            "[::ffff:127.0.0.1]",
            "[::ffff:7f00:1]",
            "[::127.0.0.1]",
            "[fe80::1%25lo]",
            "evil@127.0.0.1",
            "127.0.0.1%2eevil.com",
            "127.0.0.1\\.evil.com",
            "[::1].evil.com",
            "[::1]evil.com",
            "１２７.0.0.1",
            "127。0.0.1",
            "10.0.0.1",
            "",
            "xn--127-0-0-1",
        ] {
            for (transport, url) in [
                (GameTransport::Ws, format!("ws://{host}:7000/m")),
                (GameTransport::Tcp, format!("tcp://{host}:7000")),
                (GameTransport::Tcp, format!("{host}:7000")),
            ] {
                assert_eq!(
                    GameEndpoint::told_by(transport, &url, true),
                    None,
                    "{url:?}"
                );
            }
            assert!(
                !is_loopback_address(&format!("wss://{host}:4460/control")),
                "{host:?}"
            );
        }
        for host in [
            "127.0.0.1",
            "127.0.0.2",
            "127.255.255.254",
            "[::1]",
            "[0:0:0:0:0:0:0:1]",
        ] {
            assert!(
                GameEndpoint::told_by(GameTransport::Ws, &format!("ws://{host}:7000/m"), true)
                    .is_some()
            );
            assert!(
                GameEndpoint::told_by(GameTransport::Ws, &format!("ws://{host}:7000/m"), false)
                    .is_none()
            );
            assert!(is_loopback_address(&format!("wss://{host}:4460")));
        }
    }

    #[test]
    fn loopback_detection_ignores_text_that_is_no_service_address() {
        for odd in [
            "evil.com://127.0.0.1",
            "evil.com:80://127.0.0.1",
            "x?y://127.0.0.1",
            "://127.0.0.1",
        ] {
            assert!(!is_loopback_address(odd), "{odd:?} is taken for loopback");
        }
    }

    #[test]
    fn validated_endpoints_canonicalize_uppercase_schemes_to_lowercase() {
        for (transport, raw, local, expected) in [
            (
                GameTransport::Wss,
                "WSS://game.example.org:7421/MatchA",
                false,
                "wss://game.example.org:7421/MatchA",
            ),
            (
                GameTransport::Ws,
                "Ws://127.0.0.1:7421/m",
                true,
                "ws://127.0.0.1:7421/m",
            ),
            (
                GameTransport::Tcp,
                "TCP://127.0.0.1:7420",
                true,
                "tcp://127.0.0.1:7420",
            ),
            (
                GameTransport::TlsTcp,
                "TLS://game.example.org:7420",
                false,
                "tls://game.example.org:7420",
            ),
        ] {
            let ep = GameEndpoint::told_by(transport, raw, local).expect("valid endpoint");
            assert_eq!(ep.url(), expected);
        }
    }
}
