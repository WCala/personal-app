//! Freno alle aperture di link chieste dalle skill.
//!
//! Le skill non sono fidate: senza un limite, una skill potrebbe aprire decine di
//! schede nel browser dell'utente. Qui vale al massimo un'apertura al secondo per skill.

use personal_core::{Error, Result};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MIN_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct OpenLimiter {
    last: Mutex<HashMap<String, Instant>>,
}

impl OpenLimiter {
    /// Registra un'apertura per la skill, oppure la rifiuta se è troppo vicina alla precedente.
    pub fn check(&self, skill_id: &str, now: Instant) -> Result<()> {
        let mut last = self.last.lock().unwrap();
        if let Some(previous) = last.get(skill_id) {
            if now.saturating_duration_since(*previous) < MIN_INTERVAL {
                return Err(Error::invalid("Troppi link aperti di seguito: riprova tra un secondo"));
            }
        }
        last.insert(skill_id.to_string(), now);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // At most one opening per second per skill.
    #[test]
    fn one_open_per_second() {
        let limiter = OpenLimiter::default();
        let t0 = Instant::now();
        assert!(limiter.check("a", t0).is_ok());
        assert!(limiter.check("a", t0 + Duration::from_millis(400)).is_err());
        assert!(limiter.check("a", t0 + Duration::from_millis(1000)).is_ok());
    }

    // A rejected attempt does not lengthen the wait.
    #[test]
    fn rejected_attempt_no_extra_wait() {
        let limiter = OpenLimiter::default();
        let t0 = Instant::now();
        limiter.check("a", t0).unwrap();
        assert!(limiter.check("a", t0 + Duration::from_millis(900)).is_err());
        assert!(limiter.check("a", t0 + Duration::from_millis(1000)).is_ok());
    }

    #[test]
    fn ogni_skill_ha_il_suo_conteggio() {
        let limiter = OpenLimiter::default();
        let t0 = Instant::now();
        limiter.check("a", t0).unwrap();
        assert!(limiter.check("b", t0).is_ok());
    }
}
