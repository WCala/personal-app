//! Il codice di abbinamento: `personal://pair?v=1&a=<IPv4>,…&p=<porta>&k=<chiave>&s=<segreto>&e=<scadenza>`.
//!
//! Lo mostra chi aspetta (nella fase 3 come QR), lo legge l'altro. Contiene il segreto:
//! non va mai in un evento né in un registro. La scadenza `e` la fa valere solo chi l'ha
//! creato, con il suo orologio; chi lo legge non la usa per nient'altro.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use std::net::Ipv4Addr;

pub const PREFIX: &str = "personal://pair?";
pub const MAX_ADDRS: usize = 4;

#[derive(Clone, PartialEq, Eq)]
pub struct PairCode {
    pub addrs: Vec<Ipv4Addr>,
    pub port: u16,
    /// La chiave pubblica X25519 di chi aspetta.
    pub key: [u8; 32],
    /// Il segreto condiviso (psk di Noise).
    pub secret: [u8; 32],
    /// La scadenza secondo chi l'ha creato, in secondi dall'epoca Unix: solo informativa.
    pub expires: u64,
}

// Il segreto non deve finire in un registro per sbaglio.
impl std::fmt::Debug for PairCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairCode").field("addrs", &self.addrs).field("port", &self.port).finish_non_exhaustive()
    }
}

/// Un indirizzo IPv4 di una rete privata (10/8, 172.16/12, 192.168/16). Solo nella build di
/// sviluppo anche 127.0.0.1, per le prove tra due istanze sulla stessa macchina.
pub fn is_private(a: &Ipv4Addr) -> bool {
    a.is_private() || (cfg!(debug_assertions) && a.is_loopback())
}

fn key32(s: &str) -> Option<[u8; 32]> {
    let bytes = URL_SAFE_NO_PAD.decode(s).ok()?;
    bytes.try_into().ok()
}

impl PairCode {
    pub fn to_text(&self) -> String {
        let addrs: Vec<String> = self.addrs.iter().map(Ipv4Addr::to_string).collect();
        format!(
            "{PREFIX}v=1&a={}&p={}&k={}&s={}&e={}",
            addrs.join(","),
            self.port,
            URL_SAFE_NO_PAD.encode(self.key),
            URL_SAFE_NO_PAD.encode(self.secret),
            self.expires
        )
    }

    /// Legge un codice. Rifiuta tutto ciò che non ha esattamente la forma attesa.
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > 400 {
            return None;
        }
        let query = text.strip_prefix(PREFIX)?;
        let mut fields: [Option<&str>; 6] = [None; 6];
        for part in query.split('&') {
            let (name, value) = part.split_once('=')?;
            let slot = ["v", "a", "p", "k", "s", "e"].iter().position(|n| *n == name)?;
            if fields[slot].replace(value).is_some() {
                return None;
            }
        }
        let [Some(v), Some(a), Some(p), Some(k), Some(s), Some(e)] = fields else { return None };
        if v != "1" {
            return None;
        }
        let addrs: Vec<Ipv4Addr> = a.split(',').map(|x| x.parse().ok()).collect::<Option<_>>()?;
        if addrs.is_empty() || addrs.len() > MAX_ADDRS || !addrs.iter().all(is_private) {
            return None;
        }
        // Solo cifre, senza zeri davanti: un solo modo di scrivere la stessa porta.
        if p.starts_with('0') || !p.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let port: u16 = p.parse().ok()?;
        Some(Self { addrs, port, key: key32(k)?, secret: key32(s)?, expires: e.parse().ok()? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codice() -> PairCode {
        PairCode { addrs: vec![Ipv4Addr::new(192, 168, 1, 20), Ipv4Addr::new(10, 0, 0, 5)], port: 47821, key: [7; 32], secret: [9; 32], expires: 1_800_000_000 }
    }

    #[test]
    fn un_codice_va_e_torna() {
        let c = codice();
        let testo = c.to_text();
        assert!(testo.starts_with("personal://pair?v=1&a=192.168.1.20,10.0.0.5&p=47821&k="));
        assert_eq!(PairCode::parse(&testo), Some(c));
    }

    #[test]
    fn il_segreto_non_compare_nel_debug() {
        let testo = format!("{:?}", codice());
        assert!(!testo.contains("secret") && !testo.contains("key"));
    }

    #[test]
    fn i_codici_storti_sono_rifiutati() {
        let buono = codice().to_text();
        let k = URL_SAFE_NO_PAD.encode([7u8; 32]);
        let s = URL_SAFE_NO_PAD.encode([9u8; 32]);
        for cattivo in [
            buono.replace("v=1", "v=2"),
            buono.replace("192.168.1.20", "8.8.8.8"),
            buono.replace("192.168.1.20,10.0.0.5", "10.0.0.1,10.0.0.2,10.0.0.3,10.0.0.4,10.0.0.5"),
            buono.replace("p=47821", "p=0"),
            buono.replace("p=47821", "p=70000"),
            buono.replace("p=47821", "p=047821"),
            buono.replace(&k, &k[..20]),
            buono.replace(&s, "AAAA"),
            buono.replace("e=1800000000", "e=domani"),
            format!("{buono}&v=1"),
            format!("{buono}&x=1"),
            buono.replace("personal://", "https://"),
            buono.replace("&e=1800000000", ""),
            format!("{buono}{}", "&".repeat(400)),
        ] {
            assert_eq!(PairCode::parse(&cattivo), None, "{cattivo}");
        }
    }
}
