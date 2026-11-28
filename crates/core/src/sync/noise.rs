//! L'handshake di Noise: `Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s` per abbinarsi (il segreto
//! del codice è il psk), `Noise_IK_25519_ChaChaPoly_BLAKE2s` per sincronizzare. Il prologo
//! è `personal-sync/1 ` più il modo; prima dell'handshake un byte in chiaro dice il modo a
//! chi risponde, e il prologo lo lega (cambiarlo fa fallire l'handshake).
//!
//! I messaggi dell'handshake non portano dati: il primo di IK si può ripetere, e chi
//! risponde non fa nulla finché non arriva un messaggio cifrato con le chiavi della sessione.

use super::frame::{read_frame, write_frame, MAX_FRAME};
use snow::params::NoiseParams;
use snow::{HandshakeState, TransportState};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Pair,
    Sync,
}

impl Mode {
    pub fn byte(self) -> u8 {
        match self {
            Mode::Pair => b'P',
            Mode::Sync => b'S',
        }
    }

    fn prologue(self) -> &'static [u8] {
        match self {
            Mode::Pair => b"personal-sync/1 pair",
            Mode::Sync => b"personal-sync/1 sync",
        }
    }
}

pub fn params(mode: Mode) -> NoiseParams {
    let name = match mode {
        Mode::Pair => "Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s",
        Mode::Sync => "Noise_IK_25519_ChaChaPoly_BLAKE2s",
    };
    name.parse().expect("nome del protocollo Noise valido")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HsError {
    Io,
    /// Un messaggio dell'handshake non torna: chiave o segreto sbagliati, o alterato.
    Crypto,
    /// Il primo byte non è un modo conosciuto.
    Mode,
}

impl From<std::io::Error> for HsError {
    fn from(_: std::io::Error) -> Self {
        HsError::Io
    }
}

impl From<snow::Error> for HsError {
    fn from(_: snow::Error) -> Self {
        HsError::Crypto
    }
}

pub struct Done {
    pub transport: TransportState,
    pub hash: Vec<u8>,
    pub remote: Vec<u8>,
}

fn finish(hs: HandshakeState) -> Result<Done, HsError> {
    let hash = hs.get_handshake_hash().to_vec();
    let remote = hs.get_remote_static().map(<[u8]>::to_vec).ok_or(HsError::Crypto)?;
    Ok(Done { transport: hs.into_transport_mode()?, hash, remote })
}

/// Chi chiama: conosce la chiave pubblica dell'altro (dall'abbinamento, o dal codice).
pub async fn initiate<S: AsyncRead + AsyncWrite + Unpin>(
    io: &mut S,
    mode: Mode,
    private: &[u8],
    remote: &[u8],
    psk: Option<&[u8; 32]>,
) -> Result<Done, HsError> {
    let mut b = snow::Builder::new(params(mode)).prologue(mode.prologue())?.local_private_key(private)?.remote_public_key(remote)?;
    if let Some(psk) = psk {
        b = b.psk(2, psk)?;
    }
    let mut hs = b.build_initiator()?;
    io.write_all(&[mode.byte()]).await?;
    let mut buf = vec![0u8; MAX_FRAME];
    let n = hs.write_message(&[], &mut buf)?;
    write_frame(io, &buf[..n]).await?;
    let msg = read_frame(io).await?;
    let mut payload = vec![0u8; MAX_FRAME];
    if hs.read_message(&msg, &mut payload)? != 0 {
        return Err(HsError::Crypto);
    }
    finish(hs)
}

/// Chi risponde, primo passo: il modo scelto da chi chiama.
pub async fn read_mode<S: AsyncRead + Unpin>(io: &mut S) -> Result<Mode, HsError> {
    match io.read_u8().await? {
        b'P' => Ok(Mode::Pair),
        b'S' => Ok(Mode::Sync),
        _ => Err(HsError::Mode),
    }
}

/// Chi risponde, secondo passo: legge il primo messaggio. Da qui si conosce la chiave di chi
/// chiama (`get_remote_static`), e si decide se rispondere: nulla è ancora cambiato.
pub async fn read_first<S: AsyncRead + Unpin>(io: &mut S, mode: Mode, private: &[u8], psk: Option<&[u8; 32]>) -> Result<(HandshakeState, Vec<u8>), HsError> {
    let mut b = snow::Builder::new(params(mode)).prologue(mode.prologue())?.local_private_key(private)?;
    if let Some(psk) = psk {
        b = b.psk(2, psk)?;
    }
    let mut hs = b.build_responder()?;
    let msg = read_frame(io).await?;
    let mut payload = vec![0u8; MAX_FRAME];
    if hs.read_message(&msg, &mut payload)? != 0 {
        return Err(HsError::Crypto);
    }
    let remote = hs.get_remote_static().map(<[u8]>::to_vec).ok_or(HsError::Crypto)?;
    Ok((hs, remote))
}

/// Chi risponde, terzo passo: il secondo messaggio, e la sessione è aperta.
pub async fn answer<S: AsyncWrite + Unpin>(io: &mut S, mut hs: HandshakeState) -> Result<Done, HsError> {
    let mut buf = vec![0u8; MAX_FRAME];
    let n = hs.write_message(&[], &mut buf)?;
    write_frame(io, &buf[..n]).await?;
    finish(hs)
}
