//! Persisted coordinator bearer session tokens keyed by service kind, address, and login.
//!
//! Tokens are stored strictly separately from public account/profile settings so hosts can
//! keep them in private storage (`0600` file on native, `sessionStorage` in browsers) and
//! never leak them in logs or debug output.

use gemdota_coordinator::Secret;
use gemdota_ui::menu::MAX_PROFILES;
use std::{collections::BTreeMap, fmt};

/// Maximum UTF-8 byte length accepted for a serialized sessions document (64 KiB).
pub const MAX_SESSIONS_BYTES: usize = 64 * 1024;

/// Maximum UTF-8 byte length of a single serialized session token.
const MAX_TOKEN_BYTES: usize = 512;

/// First line of a serialized sessions document.
const HEADER: &str = "gemdota sessions 1";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SessionKey {
    kind: String,
    address: String,
    login: String,
}

/// In-memory map of renewable coordinator session tokens with redacted [`fmt::Debug`].
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Sessions {
    entries: BTreeMap<SessionKey, Secret>,
}

impl fmt::Debug for Sessions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sessions")
            .field("count", &self.entries.len())
            .finish()
    }
}

impl Sessions {
    /// Looks up a persisted session token for `(kind, address, login)`.
    #[must_use]
    pub fn get(&self, kind: &str, address: &str, login: &str) -> Option<Secret> {
        let key = SessionKey {
            kind: kind.to_owned(),
            address: address.to_owned(),
            login: login.to_owned(),
        };
        self.entries.get(&key).cloned()
    }

    /// Stores or updates a session token. Returns `true` if the map changed.
    pub fn set(&mut self, kind: &str, address: &str, login: &str, token: Secret) -> bool {
        if !valid_field(kind)
            || !valid_field(address)
            || !valid_field(login)
            || !valid_token(token.expose())
        {
            return false;
        }
        let key = SessionKey {
            kind: kind.to_owned(),
            address: address.to_owned(),
            login: login.to_owned(),
        };
        if self.entries.get(&key) == Some(&token) {
            return false;
        }
        if !self.entries.contains_key(&key) && self.entries.len() >= MAX_PROFILES {
            return false;
        }
        self.entries.insert(key, token);
        true
    }

    /// Removes the session token for `(kind, address, login)`. Returns `true` if present.
    pub fn remove(&mut self, kind: &str, address: &str, login: &str) -> bool {
        let key = SessionKey {
            kind: kind.to_owned(),
            address: address.to_owned(),
            login: login.to_owned(),
        };
        self.entries.remove(&key).is_some()
    }

    /// Retains only session tokens whose `(kind, address, login)` satisfies `keep`.
    /// Returns `true` if at least one stale session was pruned.
    pub fn retain(&mut self, mut keep: impl FnMut(&str, &str, &str) -> bool) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|key, _| keep(&key.kind, &key.address, &key.login));
        self.entries.len() != before
    }

    /// Returns `true` if no session tokens are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Serializes stored tokens into a redacted [`Secret`], or returns `None` when empty so hosts
    /// can remove storage.
    #[must_use]
    pub fn to_text(&self) -> Option<Secret> {
        if self.entries.is_empty() {
            return None;
        }
        let mut out = String::from(HEADER);
        out.push('\n');
        for (key, token) in &self.entries {
            out.push_str(&key.kind);
            out.push('\t');
            out.push_str(&key.address);
            out.push('\t');
            out.push_str(&key.login);
            out.push('\t');
            out.push_str(token.expose());
            out.push('\n');
        }
        (out.len() <= MAX_SESSIONS_BYTES).then(|| Secret::new(out))
    }

    /// Parses a serialized sessions document. Returns `None` if malformed or oversized.
    #[must_use]
    pub fn from_text(text: &str) -> Option<Self> {
        if text.is_empty() || text.len() > MAX_SESSIONS_BYTES {
            return None;
        }
        let mut lines = text.lines();
        if lines.next()? != HEADER {
            return None;
        }
        let mut sessions = Self::default();
        for line in lines {
            if line.is_empty() {
                continue;
            }
            let mut fields = line.split('\t');
            let kind = fields.next()?;
            let address = fields.next()?;
            let login = fields.next()?;
            let token = fields.next()?;
            if fields.next().is_some()
                || !valid_field(kind)
                || !valid_field(address)
                || !valid_field(login)
                || !valid_token(token)
            {
                return None;
            }
            if sessions.entries.len() >= MAX_PROFILES {
                return None;
            }
            sessions.entries.insert(
                SessionKey {
                    kind: kind.to_owned(),
                    address: address.to_owned(),
                    login: login.to_owned(),
                },
                Secret::new(token.to_owned()),
            );
        }
        Some(sessions)
    }
}

fn valid_field(text: &str) -> bool {
    !text.is_empty()
        && !text
            .chars()
            .any(|ch| ch.is_control() || ch == '\t' || ch == '\n' || ch == '\r')
}

fn valid_token(token: &str) -> bool {
    (1..=MAX_TOKEN_BYTES).contains(&token.len())
        && token.bytes().all(|byte| byte.is_ascii_graphic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_roundtrip_remove_and_redact_debug() {
        let mut sessions = Sessions::default();
        assert_eq!(sessions.to_text(), None);

        let secret = Secret::new("deadbeef".repeat(8));
        assert!(sessions.set("league", "wss://arena.example.org", "alice", secret.clone()));
        assert!(!sessions.set("league", "wss://arena.example.org", "alice", secret.clone()));
        assert!(!format!("{sessions:?}").contains("deadbeef"));

        let text = sessions.to_text().expect("serialized");
        assert!(!format!("{text:?}").contains("deadbeef"));
        let restored = Sessions::from_text(text.expose()).expect("parsed");
        assert_eq!(restored, sessions);
        assert_eq!(
            restored.get("league", "wss://arena.example.org", "alice"),
            Some(secret)
        );

        assert!(sessions.remove("league", "wss://arena.example.org", "alice"));
        assert!(sessions.is_empty());
        assert_eq!(sessions.to_text(), None);
    }

    #[test]
    fn sessions_retain_prunes_stale_entries_and_avoids_exhaustion() {
        let mut sessions = Sessions::default();
        for i in 0..12_usize {
            let login = format!("user_{i}");
            let token = Secret::new(format!("{i:064x}"));
            assert!(
                sessions.set("league", "wss://arena.example.org", &login, token),
                "cycle {i} must persist after pruning"
            );
            assert!(sessions.retain(|_, _, kept| kept != login));
        }
        assert!(sessions.is_empty());
    }

    #[test]
    fn sessions_rejects_malformed_and_oversized_inputs() {
        assert_eq!(Sessions::from_text(""), None);
        assert_eq!(Sessions::from_text("gemdota sessions 2\n"), None);
        assert_eq!(Sessions::from_text("gemdota sessions 1\nbad\trow\n"), None);
        assert_eq!(
            Sessions::from_text("gemdota sessions 1\na\tb\tc\tbad token\n"),
            None
        );
        let huge = format!("gemdota sessions 1\n{}", "a".repeat(MAX_SESSIONS_BYTES));
        assert_eq!(Sessions::from_text(&huge), None);
    }
}
