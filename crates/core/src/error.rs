use serde::{Serialize, Serializer};

/// Errore unico dell'app. I messaggi sono in italiano perché arrivano all'interfaccia.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error("Permesso mancante: {0}")]
    Permission(String),
    #[error("Non trovato: {0}")]
    NotFound(String),
    #[error("Errore di rete: {0}")]
    Network(String),
    #[error("Errore dell'archivio: {0}")]
    Storage(#[from] rusqlite::Error),
    #[error("Errore sui file: {0}")]
    Io(#[from] std::io::Error),
    #[error("Dati non validi: {0}")]
    Json(#[from] serde_json::Error),
    /// A refusal of `net.*` with a fixed code for the skill (`error.code`). The message is
    /// the one of `inner`, unchanged: the code is only added.
    #[error("{inner}")]
    Coded { code: NetCode, retry_after_ms: Option<u64>, inner: Box<Error> },
    /// A catalog whose signature is missing or wrong (`signing.rs`): nothing is installed or
    /// updated from it. The interface reads `refusal` from the catalog's status.
    #[error("{message}")]
    CatalogBlocked { refusal: crate::signing::Refusal, message: String },
    /// The catalog entry is no longer the one the card showed (`skill_install`): the interface
    /// reloads the card. Sent as `{ message, code: "catalog_changed" }`.
    #[error("{0}")]
    CatalogChanged(String),
}

/// The codes of the refusals of `net.*` and `site.*`, as a skill reads them (`error.code`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetCode {
    /// No permission, or a host the skill did not declare.
    Permission,
    /// Not https, a port, credentials, a non-public address, an invalid address.
    Address,
    /// Connection, timeout, too many or broken redirects.
    Network,
    /// The response is over the limit.
    TooLarge,
    /// The next turn of the pace (`net.pace`) is further than the backend waits.
    Rate,
    /// `net.image`: the bytes are not of an accepted image format.
    NotImage,
    /// `site.pick`: a view is already open.
    Busy,
    /// `site.pick`: this device cannot open the view.
    Unavailable,
}

impl NetCode {
    pub fn as_str(self) -> &'static str {
        match self {
            NetCode::Permission => "permission",
            NetCode::Address => "address",
            NetCode::Network => "network",
            NetCode::TooLarge => "too_large",
            NetCode::Rate => "rate",
            NetCode::NotImage => "not_image",
            NetCode::Busy => "busy",
            NetCode::Unavailable => "unavailable",
        }
    }
}

impl Error {
    pub fn invalid(msg: impl Into<String>) -> Self {
        Error::Invalid(msg.into())
    }

    /// The same error, with a code for the skill. An error that already has one keeps it.
    pub fn coded(self, code: NetCode) -> Self {
        match self {
            Error::Coded { .. } => self,
            inner => Error::Coded { code, retry_after_ms: None, inner: Box::new(inner) },
        }
    }

    /// The same error without its code (for callers outside `net.*`).
    pub fn without_code(self) -> Self {
        match self {
            Error::Coded { inner, .. } => *inner,
            other => other,
        }
    }

    /// The code, if the error has one.
    pub fn code(&self) -> Option<NetCode> {
        match self {
            Error::Coded { code, .. } => Some(*code),
            _ => None,
        }
    }
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        // L'URL può contenere parametri: nel messaggio teniamo solo il motivo.
        Error::Network(e.without_url().to_string())
    }
}

/// The interface receives the message as text, as always; an error with a code arrives as
/// `{ message, code, retryAfterMs? }` instead (`src/lib/tauri.ts` reads both).
impl Serialize for Error {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        match self {
            Error::CatalogChanged(_) => {
                let mut map = s.serialize_map(None)?;
                map.serialize_entry("message", &self.to_string())?;
                map.serialize_entry("code", "catalog_changed")?;
                map.end()
            }
            Error::Coded { code, retry_after_ms, .. } => {
                let mut map = s.serialize_map(None)?;
                map.serialize_entry("message", &self.to_string())?;
                map.serialize_entry("code", code.as_str())?;
                if let Some(ms) = retry_after_ms {
                    map.serialize_entry("retryAfterMs", ms)?;
                }
                map.end()
            }
            _ => s.serialize_str(&self.to_string()),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Without a code, the interface still gets the message as text.
    #[test]
    fn uncoded_is_text() {
        let e = Error::Network("connessione chiusa".into());
        assert_eq!(serde_json::to_value(&e).unwrap(), json!("Errore di rete: connessione chiusa"));
    }

    // The code is added: the message is the very same text as without it.
    #[test]
    fn coded_keeps_message() {
        let plain = Error::Permission("l'host «x» non è tra quelli dichiarati dalla skill".into()).to_string();
        let e = Error::Permission("l'host «x» non è tra quelli dichiarati dalla skill".into()).coded(NetCode::Permission);
        assert_eq!(e.to_string(), plain);
        assert_eq!(serde_json::to_value(&e).unwrap(), json!({ "message": plain, "code": "permission" }));
    }

    #[test]
    fn rate_has_retry_after() {
        let e = Error::Coded { code: NetCode::Rate, retry_after_ms: Some(12_500), inner: Box::new(Error::Network("turno lontano".into())) };
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            json!({ "message": "Errore di rete: turno lontano", "code": "rate", "retryAfterMs": 12_500 })
        );
    }

    // The first code stays: a refusal coded at its source is not re-coded on the way up.
    #[test]
    fn first_code_stays() {
        let e = Error::Network("x".into()).coded(NetCode::TooLarge).coded(NetCode::Network);
        assert_eq!(e.code(), Some(NetCode::TooLarge));
    }

    #[test]
    fn code_names() {
        let all = [NetCode::Permission, NetCode::Address, NetCode::Network, NetCode::TooLarge, NetCode::Rate, NetCode::NotImage, NetCode::Busy, NetCode::Unavailable];
        assert_eq!(all.map(NetCode::as_str), ["permission", "address", "network", "too_large", "rate", "not_image", "busy", "unavailable"]);
    }
}
