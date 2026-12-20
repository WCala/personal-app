//! Le opzioni da riga di comando per le prove: esistono solo nella build di sviluppo, per
//! sempre (`cfg(debug_assertions)`). Servono a far girare due istanze sulla stessa macchina:
//!
//! - `--dati=<cartella>`: dati e webview in quella cartella;
//! - `--sync-ip=127.0.0.1`: ascolto su loopback invece che sulla rete (solo loopback);
//! - `--sync-porta=<n>`: la porta TCP preferita;
//! - `--sync-scarto-ms=<n>`: l'orologio della sincronizzazione spostato di n ms (anche negativo);
//! - `--sync-nome=<nome>`: il nome con cui il dispositivo si presenta.
//!
//! Also here, for the same builds only: the address the tests give to the app's update check
//! (`updates_url`), from an environment variable or, on Android, from a file.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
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

/// Where the app's update check asks in a development build: the address in
/// `PERSONAL_E2E_AGGIORNAMENTI`, or on Android (where an APK cannot be given a variable) in
/// the file `e2e-aggiornamenti` of the data folder. Only an address on this machine counts
/// (in the emulator the tests bring it to the PC with `adb reverse`); without one, a
/// development build asks nobody. The program that is distributed has neither name
/// (`app:rilascio` checks).
pub fn updates_url(data_dir: &Path) -> Option<String> {
    let given = if cfg!(target_os = "android") {
        std::fs::read_to_string(data_dir.join("e2e-aggiornamenti")).ok()
    } else {
        std::env::var("PERSONAL_E2E_AGGIORNAMENTI").ok()
    }?;
    local_address(given.trim())
}

/// `address` if it is http on this machine (127.0.0.1), without credentials.
fn local_address(address: &str) -> Option<String> {
    let url = tauri::Url::parse(address).ok()?;
    let here = url.scheme() == "http" && url.host_str() == Some("127.0.0.1");
    (here && url.username().is_empty() && url.password().is_none()).then(|| url.to_string())
}

/// The fake site of the tests (`PERSONAL_E2E_SITO`): `<proxy> <host,host…> <certificate>`. The
/// view of a site then goes only through that proxy on this machine, and trusts that certificate
/// for those hosts.
struct FakeSite {
    proxy: String,
    hosts: Vec<String>,
    certificate: String,
}

fn fake_site(text: &str) -> Option<FakeSite> {
    let [proxy, hosts, certificate] = text.split_whitespace().collect::<Vec<_>>()[..] else { return None };
    Some(FakeSite { proxy: local_address(proxy)?, hosts: hosts.split(',').map(String::from).collect(), certificate: certificate.into() })
}

/// `PERSONAL_E2E_RETE=nessuna`: nothing of the skills leaves the machine.
pub fn network_blocked() -> bool {
    std::env::var("PERSONAL_E2E_RETE").as_deref() == Ok("nessuna")
}

/// With the skills' network blocked a view reaches the fake site
/// or, without one, nothing: the proxy is then a port where nobody answers.
#[cfg(target_os = "linux")]
pub fn fake_site_linux(context: &webkit2gtk::WebContext, data: &webkit2gtk::WebsiteDataManager) {
    use webkit2gtk::{NetworkProxyMode, NetworkProxySettings, WebContextExt, WebsiteDataManagerExt};
    let fake = std::env::var("PERSONAL_E2E_SITO").ok().and_then(|t| fake_site(&t));
    if fake.is_none() && !network_blocked() {
        return;
    }
    let proxy = fake.as_ref().map_or("http://127.0.0.1:9/", |f| f.proxy.as_str());
    data.set_network_proxy_settings(NetworkProxyMode::Custom, Some(&mut NetworkProxySettings::new(Some(proxy), &[])));
    let Some(fake) = fake else { return };
    match gtk::gio::TlsCertificate::from_file(&fake.certificate) {
        Ok(certificate) => fake.hosts.iter().for_each(|h| context.allow_tls_certificate_for_host(&certificate, h)),
        Err(e) => eprintln!("[site] certificate of the fake site: {e}"),
    }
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

    // The tests' address for the app's update check: only http on this machine.
    #[test]
    fn updates_address_local_only() {
        assert_eq!(local_address("http://127.0.0.1:8765/releases?per_page=10").as_deref(), Some("http://127.0.0.1:8765/releases?per_page=10"));
        for no in [
            "http://10.0.2.2:8765/releases",
            "https://api.github.com/repos/a/b/releases",
            "http://192.168.1.20/releases",
            "http://localhost:8765/",
            "http://127.0.0.1.personal-prova.invalid/",
            "http://utente:parola@127.0.0.1:8765/",
            "file:///etc/passwd",
            "127.0.0.1:8765",
            "",
        ] {
            assert_eq!(local_address(no), None, "{no}");
        }
    }
}
