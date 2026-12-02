//! La ricerca in rete (UDP): serve solo a trovarsi, non porta dati. La prova vera resta
//! l'handshake di Noise con la chiave salvata all'abbinamento.
//!
//! Domanda, in broadcast sulla sottorete o all'ultimo indirizzo noto:
//! `PSYNC1 <nonce> <etichetta>,<etichetta>… <porta>`. Il nonce sono 16 byte casuali; per ogni
//! abbinato un'etichetta = MAC(chiave di ricerca, nonce, indirizzo di chi chiede, porta),
//! troncata a 16 byte; la porta è quella TCP di chi chiede. L'indirizzo lo controlla chi
//! risponde (è quello da cui arriva il pacchetto): una domanda ripetuta da un'altra macchina
//! non vale. Senza orologio: chi ascolta non impara chi è abbinato a chi, e
//! due domande non si collegano tra loro.
//!
//! Risposta, solo a chi ha un'etichetta riconosciuta: `PSYNC1R <porta> <mac>`, con
//! mac = MAC(chiave, nonce, indirizzo di chi risponde, porta), troncato a 16 byte. È più
//! corta di qualunque domanda: niente amplificazione.
//!
//! Il MAC è quello con chiave di BLAKE2s (`blake2::Blake2sMac256`), con un'etichetta di
//! dominio diversa per domanda e risposta.

use blake2::digest::{KeyInit, Mac};
use blake2::Blake2sMac256;
use super::message::{hex, unhex};
use std::net::Ipv4Addr;
use subtle::ConstantTimeEq;

pub const MAX_PACKET: usize = 512;
pub const MAX_LABELS: usize = 8;
const TAG: usize = 16;
const QUERY: &str = "PSYNC1";
const REPLY: &str = "PSYNC1R";

/// Il MAC con chiave sulle parti, ancora da chiudere.
fn keyed(key: &[u8; 32], parts: &[&[u8]]) -> Blake2sMac256 {
    let mut m = <Blake2sMac256 as KeyInit>::new_from_slice(key).expect("chiave di 32 byte");
    for p in parts {
        Mac::update(&mut m, p);
    }
    m
}

/// I primi 16 byte del MAC.
fn truncated(m: Blake2sMac256) -> [u8; TAG] {
    let full = Mac::finalize(m).into_bytes();
    let mut out = [0u8; TAG];
    out.copy_from_slice(&full[..TAG]);
    out
}

/// L'etichetta di un abbinato per questo nonce, da questo indirizzo e porta.
pub fn label(key: &[u8; 32], nonce: &[u8; 16], from: Ipv4Addr, port: u16) -> [u8; TAG] {
    truncated(keyed(key, &[b"personal-sync/1 label", nonce, &from.octets(), &port.to_be_bytes()]))
}

fn reply_state(key: &[u8; 32], nonce: &[u8; 16], addr: Ipv4Addr, port: u16) -> Blake2sMac256 {
    keyed(key, &[b"personal-sync/1 reply", nonce, &addr.octets(), &port.to_be_bytes()])
}

/// Il MAC della risposta: lega nonce, indirizzo e porta di chi risponde.
pub fn reply_mac(key: &[u8; 32], nonce: &[u8; 16], addr: Ipv4Addr, port: u16) -> [u8; TAG] {
    truncated(reply_state(key, nonce, addr, port))
}

/// Solo cifre, senza zeri davanti, tra 1 e 65535.
fn port(s: &str) -> Option<u16> {
    if s.is_empty() || s.len() > 5 || s.starts_with('0') || !s.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse().ok().filter(|p| *p != 0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub nonce: [u8; 16],
    pub labels: Vec<[u8; TAG]>,
    /// La porta TCP di chi chiede.
    pub port: u16,
}

impl Query {
    /// Una domanda per queste chiavi (al massimo 8: le altre alla prossima), da `from`.
    pub fn new(keys: &[[u8; 32]], nonce: [u8; 16], from: Ipv4Addr, port: u16) -> Self {
        Self { nonce, labels: keys.iter().take(MAX_LABELS).map(|k| label(k, &nonce, from, port)).collect(), port }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let labels: Vec<String> = self.labels.iter().map(|l| hex(l)).collect();
        format!("{QUERY} {} {} {}", hex(&self.nonce), labels.join(","), self.port).into_bytes()
    }

    /// Legge una domanda. Tutto ciò che non ha esattamente la forma attesa si scarta.
    pub fn parse(packet: &[u8]) -> Option<Self> {
        if packet.len() > MAX_PACKET {
            return None;
        }
        let text = std::str::from_utf8(packet).ok()?;
        let mut parts = text.split(' ');
        let (Some(QUERY), Some(n), Some(l), Some(p), None) = (parts.next(), parts.next(), parts.next(), parts.next(), parts.next()) else {
            return None;
        };
        let labels: Vec<[u8; TAG]> = l.split(',').map(unhex::<TAG>).collect::<Option<_>>()?;
        if labels.is_empty() || labels.len() > MAX_LABELS {
            return None;
        }
        Some(Self { nonce: unhex(n)?, labels, port: port(p)? })
    }

    /// La chiave, tra le nostre, che ha prodotto una delle etichette (in tempo costante per
    /// ogni confronto: l'etichetta si calcola una volta per chiave e si confronta con
    /// `subtle`, il MAC della risposta lo verifica `verify`).
    /// `from`: l'indirizzo da cui è arrivata la domanda.
    pub fn matching<'k, T>(&self, keys: &'k [(T, [u8; 32])], from: Ipv4Addr) -> Option<&'k (T, [u8; 32])> {
        keys.iter().find(|(_, k)| {
            let mine = label(k, &self.nonce, from, self.port);
            self.labels.iter().any(|l| bool::from(l.ct_eq(&mine)))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// La porta TCP di chi risponde.
    pub port: u16,
    pub mac: [u8; TAG],
}

impl Reply {
    pub fn new(key: &[u8; 32], nonce: &[u8; 16], addr: Ipv4Addr, port: u16) -> Self {
        Self { port, mac: reply_mac(key, nonce, addr, port) }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        format!("{REPLY} {} {}", self.port, hex(&self.mac)).into_bytes()
    }

    pub fn parse(packet: &[u8]) -> Option<Self> {
        if packet.len() > MAX_PACKET {
            return None;
        }
        let text = std::str::from_utf8(packet).ok()?;
        let mut parts = text.split(' ');
        let (Some(REPLY), Some(p), Some(m), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
            return None;
        };
        Some(Self { port: port(p)?, mac: unhex(m)? })
    }

    /// Se la risposta, arrivata da `from`, l'ha scritta chi ha questa chiave per questo nonce.
    pub fn verify(&self, key: &[u8; 32], nonce: &[u8; 16], from: Ipv4Addr) -> bool {
        reply_state(key, nonce, from, self.port).verify_truncated_left(&self.mac).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const K1: [u8; 32] = [1; 32];
    const K2: [u8; 32] = [2; 32];
    const N: [u8; 16] = [7; 16];

    // A query makes the round trip and is recognized only with the right key.
    #[test]
    fn query_roundtrip_right_key() {
        let io = Ipv4Addr::new(192, 168, 1, 30);
        let q = Query::new(&[K1], N, io, 47821);
        let bytes = q.to_bytes();
        assert!(bytes.len() < MAX_PACKET);
        let back = Query::parse(&bytes).unwrap();
        assert_eq!(back, q);
        assert_eq!(back.matching(&[("b", K2), ("a", K1)], io).map(|(n, _)| *n), Some("a"));
        assert!(back.matching(&[("b", K2)], io).is_none());
        // Ripetuta da un'altra macchina, o con un'altra porta: non vale.
        assert!(back.matching(&[("a", K1)], Ipv4Addr::new(192, 168, 1, 66)).is_none());
        assert!(Query { port: 47822, ..back.clone() }.matching(&[("a", K1)], io).is_none());
        // Un nonce nuovo, un'etichetta nuova: due domande non si collegano.
        assert_ne!(Query::new(&[K1], [8; 16], io, 47821).labels, q.labels);
    }

    // The reply is shorter than the query and binds address and port.
    #[test]
    fn reply_shorter_binds_address() {
        let q = Query::new(&[K1], N, Ipv4Addr::new(192, 168, 1, 30), 47821);
        let ip = Ipv4Addr::new(192, 168, 1, 20);
        let r = Reply::new(&K1, &N, ip, 47822);
        assert!(r.to_bytes().len() < q.to_bytes().len());
        let back = Reply::parse(&r.to_bytes()).unwrap();
        assert!(back.verify(&K1, &N, ip));
        // Da un altro indirizzo, con un'altra porta, con un altro nonce o un'altra chiave: no.
        assert!(!back.verify(&K1, &N, Ipv4Addr::new(192, 168, 1, 21)));
        assert!(!Reply { port: 47823, ..back.clone() }.verify(&K1, &N, ip));
        assert!(!back.verify(&K1, &[8; 16], ip));
        assert!(!back.verify(&K2, &N, ip));
    }

    // A label or a reply MAC one bit off is refused; a truncated one does not even parse.
    #[test]
    fn bit_flipped_truncated() {
        let io = Ipv4Addr::new(192, 168, 1, 30);
        let q = Query::new(&[K1], N, io, 47821);
        assert!(q.matching(&[("a", K1)], io).is_some());
        let mut storta = q.clone();
        storta.labels[0][TAG - 1] ^= 1;
        assert!(storta.matching(&[("a", K1)], io).is_none());
        // Più etichette: basta quella giusta, in qualunque posizione.
        let altre = Query { labels: vec![storta.labels[0], q.labels[0]], ..q.clone() };
        assert!(altre.matching(&[("a", K1)], io).is_some());

        let ip = Ipv4Addr::new(192, 168, 1, 20);
        let r = Reply::new(&K1, &N, ip, 47822);
        assert!(r.verify(&K1, &N, ip));
        let mut mac = r.mac;
        mac[0] ^= 0x80;
        assert!(!Reply { mac, ..r.clone() }.verify(&K1, &N, ip));

        let byte = r.to_bytes();
        assert_eq!(Reply::parse(&byte[..byte.len() - 1]), None, "una cifra in meno");
        assert_eq!(Reply::parse(&byte[..byte.len() - 2]), None, "un byte in meno");
        let domanda = String::from_utf8(q.to_bytes()).unwrap();
        let l = domanda.split(' ').nth(2).unwrap();
        assert_eq!(Query::parse(domanda.replace(l, &l[..l.len() - 2]).as_bytes()), None, "etichetta troncata");
    }

    #[test]
    fn i_pacchetti_storti_si_scartano() {
        let buono = String::from_utf8(Query::new(&[K1], N, Ipv4Addr::new(192, 168, 1, 30), 47821).to_bytes()).unwrap();
        let l = buono.split(' ').nth(2).unwrap().to_string();
        for cattivo in [
            buono.replace("PSYNC1", "PSYNC2"),
            buono.replace(" 47821", " 0"),
            buono.replace(" 47821", " 047821"),
            buono.replace(" 47821", " 70000"),
            format!("{buono} x"),
            buono.replace(&l, &l.to_uppercase()),
            buono.replace(&l, &vec![l.clone(); 9].join(",")),
            buono.replace(&l, ""),
            format!("{buono}{}", " ".repeat(600)),
        ] {
            assert_eq!(Query::parse(cattivo.as_bytes()), None, "{cattivo}");
        }
        assert_eq!(Query::parse(&[0xff, 0xfe]), None);
        assert_eq!(Reply::parse(b"PSYNC1R 47821"), None);
        assert_eq!(Reply::parse(b"PSYNC1R 47821 zz"), None);
    }
}
