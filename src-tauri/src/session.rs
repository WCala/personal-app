//! Chiave di sessione dell'interfaccia.
//!
//! Le skill girano in un riquadro isolato dentro la stessa finestra. Su Linux e
//! Android il motore web non permette a Tauri di distinguere una richiesta che
//! arriva da un riquadro da una che arriva dalla pagina principale, quindi non ci
//! fidiamo dell'origine: ogni comando chiede una chiave che viene consegnata una
//! sola volta, alla pagina principale, prima che esista qualsiasi riquadro.
//! Una skill che riuscisse a raggiungere i comandi non avrebbe la chiave.

use personal_core::{Error, Result};
use std::sync::Mutex;
use subtle::ConstantTimeEq;

#[derive(Default)]
pub struct Session {
    token: Mutex<Option<String>>,
}

impl Session {
    /// Consegna la chiave. Funziona una sola volta per ogni caricamento della pagina.
    pub fn claim(&self) -> Result<String> {
        let mut t = self.token.lock().unwrap();
        if t.is_some() {
            return Err(Error::Permission("sessione già aperta".into()));
        }
        let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        *t = Some(token.clone());
        Ok(token)
    }

    pub fn check(&self, token: &str) -> Result<()> {
        let t = self.token.lock().unwrap();
        // The length of the key is not a secret: `ct_eq` returns false at once if it differs.
        let ok = t.as_deref().is_some_and(|expected| expected.as_bytes().ct_eq(token.as_bytes()).into());
        if ok { Ok(()) } else { Err(Error::Permission("sessione non valida".into())) }
    }

    /// La pagina principale sta ricaricando: la prossima potrà chiedere una chiave nuova.
    pub fn reset(&self) {
        *self.token.lock().unwrap() = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_claim_then_reset() {
        let s = Session::default();
        assert!(s.check("").is_err());
        let t = s.claim().unwrap();
        assert!(s.claim().is_err(), "la seconda richiesta deve fallire");
        s.check(&t).unwrap();
        assert!(s.check("sbagliata").is_err());
        s.reset();
        assert!(s.check(&t).is_err(), "la vecchia chiave non vale più");
        assert_ne!(s.claim().unwrap(), t);
    }

    // Only the exact key passes: one changed character, a different length or no key
    // claimed yet are all refused.
    #[test]
    fn check_cases() {
        let s = Session::default();
        assert!(s.check("x").is_err(), "nessuna chiave consegnata");
        let t = s.claim().unwrap();
        s.check(&t).unwrap();
        let mut wrong = t.clone().into_bytes();
        wrong[t.len() - 1] ^= 1;
        assert!(s.check(std::str::from_utf8(&wrong).unwrap()).is_err(), "stessa lunghezza, un bit diverso");
        assert!(s.check(&t[..t.len() - 1]).is_err(), "più corta");
        assert!(s.check(&format!("{t}0")).is_err(), "più lunga");
        assert!(s.check("").is_err());
    }
}
