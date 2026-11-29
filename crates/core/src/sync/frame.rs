//! Le cornici: 2 byte di lunghezza (big endian), poi al massimo 65535 byte cifrati. Nel
//! testo in chiaro di ogni cornice il primo byte dice se il messaggio continua nella
//! cornice dopo (1) o finisce qui (0); con i 16 byte di autenticazione di Noise restano
//! 65518 byte di messaggio per cornice. Un messaggio intero non supera `max_message`.

use snow::TransportState;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_FRAME: usize = 65535;
const TAG: usize = 16;
/// Il testo in chiaro di una cornice: il byte «continua» più il pezzo di messaggio.
pub const MAX_PLAIN: usize = MAX_FRAME - TAG;
const MAX_CHUNK: usize = MAX_PLAIN - 1;
const LAST: u8 = 0;
const MORE: u8 = 1;

pub async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, bytes: &[u8]) -> std::io::Result<()> {
    let len = u16::try_from(bytes.len()).map_err(|_| std::io::Error::other("cornice troppo lunga"))?;
    w.write_all(&len.to_be_bytes()).await?;
    w.write_all(bytes).await?;
    w.flush().await
}

pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Vec<u8>> {
    let len = usize::from(r.read_u16().await?);
    if len == 0 {
        return Err(std::io::Error::other("cornice vuota"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    Ok(buf)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// La connessione si è chiusa o non funziona.
    Io,
    /// Nessuna cornice entro il tempo massimo.
    Timeout,
    /// Una cornice che non si decifra: alterata, troncata o di un'altra sessione.
    Crypto,
    /// Il messaggio supera il massimo.
    TooLong,
    /// Il byte «continua» non vale né 0 né 1, o il testo non è UTF-8.
    Malformed,
}

/// I pezzi di un messaggio, ciascuno con il suo byte «continua».
fn chunks(bytes: &[u8]) -> Vec<Vec<u8>> {
    let pieces: Vec<&[u8]> = if bytes.is_empty() { vec![&[][..]] } else { bytes.chunks(MAX_CHUNK).collect() };
    let last = pieces.len() - 1;
    pieces
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            let mut plain = Vec::with_capacity(p.len() + 1);
            plain.push(if i == last { LAST } else { MORE });
            plain.extend_from_slice(p);
            plain
        })
        .collect()
}

/// Rimette insieme un messaggio, cornice per cornice, senza superare `max`.
struct Assembly {
    buf: Vec<u8>,
    max: usize,
}

impl Assembly {
    /// `Some` con il messaggio intero quando arriva l'ultima cornice.
    fn push(&mut self, plain: &[u8]) -> Result<Option<String>, FrameError> {
        let (&flag, rest) = plain.split_first().ok_or(FrameError::Malformed)?;
        if flag > MORE {
            return Err(FrameError::Malformed);
        }
        if self.buf.len() + rest.len() > self.max {
            return Err(FrameError::TooLong);
        }
        self.buf.extend_from_slice(rest);
        if flag == MORE {
            return Ok(None);
        }
        let bytes = std::mem::take(&mut self.buf);
        String::from_utf8(bytes).map(Some).map_err(|_| FrameError::Malformed)
    }
}

/// Una sessione cifrata aperta: manda e riceve messaggi interi.
pub struct Channel<S> {
    pub io: S,
    noise: TransportState,
    idle: Duration,
    max_message: usize,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Channel<S> {
    pub fn new(io: S, noise: TransportState, idle: Duration, max_message: usize) -> Self {
        Self { io, noise, idle, max_message }
    }

    pub async fn send(&mut self, text: &str) -> Result<(), FrameError> {
        if text.len() > self.max_message {
            return Err(FrameError::TooLong);
        }
        let mut out = vec![0u8; MAX_FRAME];
        for plain in chunks(text.as_bytes()) {
            let n = self.noise.write_message(&plain, &mut out).map_err(|_| FrameError::Crypto)?;
            write_frame(&mut self.io, &out[..n]).await.map_err(|_| FrameError::Io)?;
        }
        Ok(())
    }

    pub async fn recv(&mut self) -> Result<String, FrameError> {
        self.recv_within(self.idle).await
    }

    /// Come `recv`, ma senza il tempo massimo tra due cornici: chi chiama ne mette uno suo
    /// (l'attesa del sì dell'utente durante un abbinamento).
    pub async fn recv_waiting(&mut self) -> Result<String, FrameError> {
        self.recv_within(Duration::from_secs(24 * 3600)).await
    }

    async fn recv_within(&mut self, idle: Duration) -> Result<String, FrameError> {
        let mut assembly = Assembly { buf: Vec::new(), max: self.max_message };
        let mut plain = vec![0u8; MAX_FRAME];
        loop {
            let frame = match tokio::time::timeout(idle, read_frame(&mut self.io)).await {
                Err(_) => return Err(FrameError::Timeout),
                Ok(Err(_)) => return Err(FrameError::Io),
                Ok(Ok(f)) => f,
            };
            let n = self.noise.read_message(&frame, &mut plain).map_err(|_| FrameError::Crypto)?;
            if let Some(msg) = assembly.push(&plain[..n])? {
                return Ok(msg);
            }
        }
    }

    /// Una cornice qualunque, per le prove: chi la riceve deve rifiutarla.
    #[cfg(test)]
    pub async fn send_raw_plain(&mut self, plain: &[u8]) -> Result<(), FrameError> {
        let mut out = vec![0u8; MAX_FRAME];
        let n = self.noise.write_message(plain, &mut out).map_err(|_| FrameError::Crypto)?;
        write_frame(&mut self.io, &out[..n]).await.map_err(|_| FrameError::Io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coppia() -> (TransportState, TransportState) {
        let p: snow::params::NoiseParams = "Noise_NN_25519_ChaChaPoly_BLAKE2s".parse().unwrap();
        let mut a = snow::Builder::new(p.clone()).build_initiator().unwrap();
        let mut b = snow::Builder::new(p).build_responder().unwrap();
        let (mut m, mut x) = (vec![0u8; 1024], vec![0u8; 1024]);
        let n = a.write_message(&[], &mut m).unwrap();
        b.read_message(&m[..n], &mut x).unwrap();
        let n = b.write_message(&[], &mut m).unwrap();
        a.read_message(&m[..n], &mut x).unwrap();
        (a.into_transport_mode().unwrap(), b.into_transport_mode().unwrap())
    }

    fn canali(max: usize) -> (Channel<tokio::io::DuplexStream>, Channel<tokio::io::DuplexStream>) {
        let (ta, tb) = coppia();
        let (x, y) = tokio::io::duplex(1 << 20);
        (Channel::new(x, ta, Duration::from_secs(30), max), Channel::new(y, tb, Duration::from_secs(30), max))
    }

    #[test]
    fn i_pezzi_hanno_il_byte_continua_giusto() {
        let c = chunks(&vec![7u8; MAX_CHUNK * 2 + 3]);
        assert_eq!(c.len(), 3);
        assert_eq!((c[0][0], c[1][0], c[2][0]), (MORE, MORE, LAST));
        assert_eq!(c[0].len(), MAX_PLAIN);
        assert_eq!(chunks(b"").len(), 1);
    }

    #[tokio::test]
    async fn un_messaggio_lungo_passa_in_piu_cornici() {
        let (mut a, mut b) = canali(2 << 20);
        let testo = "x".repeat(200_000);
        let t = testo.clone();
        let invio = tokio::spawn(async move { a.send(&t).await.unwrap() });
        assert_eq!(b.recv().await.unwrap(), testo);
        invio.await.unwrap();
    }

    // A message over the maximum is rejected by the receiver.
    #[tokio::test]
    async fn oversized_message_rejected() {
        let (mut a, mut b) = canali(1000);
        // Chi manda lo rifiuta già; qui lo si manda a mano, a pezzi da 600.
        let invio = tokio::spawn(async move {
            let mut p = vec![MORE];
            p.extend_from_slice(&[b'x'; 600]);
            a.send_raw_plain(&p).await.unwrap();
            a.send_raw_plain(&p).await.unwrap();
            a
        });
        assert_eq!(b.recv().await, Err(FrameError::TooLong));
        drop(invio.await.unwrap());
    }

    #[tokio::test]
    async fn byte_continua_sbagliato() {
        let (mut a, mut b) = canali(1000);
        let invio = tokio::spawn(async move {
            a.send_raw_plain(&[7, b'x']).await.unwrap();
            a
        });
        assert_eq!(b.recv().await, Err(FrameError::Malformed));
        drop(invio.await.unwrap());
    }

    #[tokio::test]
    async fn una_cornice_alterata_non_si_decifra() {
        let (mut a, b) = canali(1000);
        let Channel { io: mut fuori, noise, .. } = b;
        a.send("ciao").await.unwrap();
        // Si cambia un byte del testo cifrato e lo si consegna a chi riceve.
        let mut f = read_frame(&mut fuori).await.unwrap();
        f[3] ^= 1;
        let (mut x, y) = tokio::io::duplex(4096);
        write_frame(&mut x, &f).await.unwrap();
        let mut b2 = Channel::new(y, noise, Duration::from_secs(30), 1000);
        assert_eq!(b2.recv().await, Err(FrameError::Crypto));
    }

    #[tokio::test]
    async fn una_cornice_troncata_non_arriva() {
        let (mut x, mut y) = tokio::io::duplex(4096);
        // La lunghezza promette 50 byte, ne arrivano 3, poi la connessione si chiude.
        x.write_all(&[0, 50, 1, 2, 3]).await.unwrap();
        drop(x);
        assert!(read_frame(&mut y).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn senza_cornici_per_troppo_tempo_si_chiude() {
        let (_a, mut b) = canali(1000);
        assert_eq!(b.recv().await, Err(FrameError::Timeout));
    }
}
