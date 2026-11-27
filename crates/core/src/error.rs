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
}

impl Error {
    pub fn invalid(msg: impl Into<String>) -> Self {
        Error::Invalid(msg.into())
    }
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        // L'URL può contenere parametri: nel messaggio teniamo solo il motivo.
        Error::Network(e.without_url().to_string())
    }
}

impl Serialize for Error {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;
