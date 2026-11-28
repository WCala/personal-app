//! Le opzioni da riga di comando per le prove: esistono solo nella build di sviluppo, per
//! sempre (`cfg(debug_assertions)`). Servono a far girare due istanze sulla stessa macchina:
//!
//! - `--dati=<cartella>`: dati e webview in quella cartella;
//! - `--sync-ip=127.0.0.1`: ascolto su loopback invece che sulla rete (solo loopback);
//! - `--sync-porta=<n>`: la porta TCP preferita;
//! - `--sync-scarto-ms=<n>`: l'orologio della sincronizzazione spostato di n ms (anche negativo);
//! - `--sync-nome=<nome>`: il nome con cui il dispositivo si presenta.

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Debug, Default, Clone)]
pub struct DevOptions {
    pub data_dir: Option<PathBuf>,
    pub sync_ip: Option<Ipv4Addr>,
    pub sync_port: Option<u16>,
    pub skew_ms: i64,
    pub name: Option<String>,
}

pub fn options() -> &'static DevOptions {
    static OPTS: OnceLock<DevOptions> = OnceLock::new();
    OPTS.get_or_init(|| parse(std::env::args().skip(1)))
}

fn parse(args: impl Iterator<Item = String>) -> DevOptions {
    let mut o = DevOptions::default();
    for a in args {
        let Some((k, v)) = a.split_once('=') else { continue };
        match k {
            "--dati" if PathBuf::from(v).is_absolute() => o.data_dir = Some(v.into()),
            "--sync-ip" => o.sync_ip = v.parse::<Ipv4Addr>().ok().filter(Ipv4Addr::is_loopback),
            "--sync-porta" => o.sync_port = v.parse().ok().filter(|p| *p != 0),
            "--sync-scarto-ms" => o.skew_ms = v.parse().unwrap_or(0),
            "--sync-nome" if personal_core::sync::is_device_name(v) => o.name = Some(v.into()),
            _ => {}
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solo_le_opzioni_valide() {
        let o = parse(["--dati=/tmp/a", "--sync-ip=192.168.1.2", "--sync-porta=0", "--sync-scarto-ms=-600000", "--sync-nome=PC due", "x"].map(String::from).into_iter());
        assert_eq!(o.data_dir, Some("/tmp/a".into()));
        assert_eq!(o.sync_ip, None, "solo loopback");
        assert_eq!(o.sync_port, None);
        assert_eq!(o.skew_ms, -600_000);
        assert_eq!(o.name.as_deref(), Some("PC due"));
        assert_eq!(parse(["--dati=relativa".to_string()].into_iter()).data_dir, None);
    }
}
