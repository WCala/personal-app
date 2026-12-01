//! Requests made for a skill reach only public addresses (SSRF): after DNS resolution, every
//! address of the host must be public, or the connection is refused. The check sits in the
//! resolver of the skills' HTTP client, so it applies to the first request and to every
//! redirect, and the connection goes to the addresses that were checked (no second lookup).

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;

/// The host resolved to an address a skill may not reach.
#[derive(Debug)]
pub struct NotPublic {
    pub host: String,
}

impl std::fmt::Display for NotPublic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "l'host «{}» porta a un indirizzo che non è pubblico", self.host)
    }
}

impl std::error::Error for NotPublic {}

/// Whether a skill may reach `ip`: a public unicast address.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0                                    // "this network"
        || a == 10                              // private
        || a == 127                             // loopback
        || (a == 100 && (64..128).contains(&b)) // shared address space (CGNAT)
        || (a == 169 && b == 254)               // link-local
        || (a == 172 && (16..32).contains(&b))  // private
        || (a == 192 && b == 0 && c == 0)       // IETF protocol assignments
        || (a == 192 && b == 0 && c == 2)       // documentation
        || (a == 192 && b == 88 && c == 99)     // 6to4 relay anycast (deprecated)
        || (a == 192 && b == 168)               // private
        || (a == 198 && (18..20).contains(&b))  // benchmarking
        || (a == 198 && b == 51 && c == 100)    // documentation
        || (a == 203 && b == 0 && c == 113)     // documentation
        || a >= 224)                            // multicast, reserved, broadcast
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    // An IPv4 address carried inside IPv6 is judged as IPv4.
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    if s[..4] == [0, 0, 0, 0] && s[4] == 0xffff && s[5] == 0 {
        // IPv4-translated ::ffff:0:a.b.c.d (RFC 2765).
        return is_public_v4(Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8));
    }
    if s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 1 {
        // Local-use NAT64 64:ff9b:1::/48 (RFC 8215): it leads to the local network's IPv4.
        return false;
    }
    if s[0] == 0x0064 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0] {
        // NAT64 well-known prefix 64:ff9b::/96.
        return is_public_v4(Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8));
    }
    if s[0] == 0x2002 {
        // 6to4: the IPv4 address follows the prefix.
        return is_public_v4(Ipv4Addr::new((s[1] >> 8) as u8, s[1] as u8, (s[2] >> 8) as u8, s[2] as u8));
    }
    !(s[..6] == [0, 0, 0, 0, 0, 0]               // ::, ::1 and the deprecated IPv4-compatible ::/96
        || (s[0] & 0xfe00) == 0xfc00             // unique local fc00::/7
        || (s[0] & 0xffc0) == 0xfe80             // link-local fe80::/10
        || (s[0] & 0xffc0) == 0xfec0             // site-local fec0::/10 (deprecated)
        || (s[0] & 0xff00) == 0xff00             // multicast
        || (s[0] == 0x2001 && s[1] == 0x0db8)    // documentation
        || (s[0] == 0x2001 && s[1] == 0)         // Teredo
        || (s[0] == 0x0100 && s[1..4] == [0, 0, 0])) // discard-only 100::/64
}

type Lookup = dyn Fn(String) -> Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>> + Send + Sync;

/// A resolver that answers only when every address of the host is public.
pub struct PublicOnly {
    lookup: Arc<Lookup>,
}

impl PublicOnly {
    /// The system resolver.
    pub fn system() -> Self {
        Self::with_lookup(|host| {
            Box::pin(async move {
                Ok(tokio::net::lookup_host((host.as_str(), 0)).await?.map(|a| a.ip()).collect())
            })
        })
    }

    /// A resolver over another lookup (tests: names of `*.personal-prova.invalid` mapped to
    /// chosen addresses, without the network).
    pub fn with_lookup<F, Fut>(lookup: F) -> Self
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = io::Result<Vec<IpAddr>>> + Send + 'static,
    {
        Self { lookup: Arc::new(move |host| Box::pin(lookup(host))) }
    }
}

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        let lookup = Arc::clone(&self.lookup);
        Box::pin(async move {
            let ips = lookup(host.clone()).await?;
            if ips.is_empty() || !ips.iter().all(|ip| is_public(*ip)) {
                return Err(Box::new(NotPublic { host }) as Box<dyn std::error::Error + Send + Sync>);
            }
            let addrs: Addrs = Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0)));
            Ok(addrs)
        })
    }
}

/// Whether `err` (or one of its causes) is a refused, non-public address.
pub fn find_not_public<'a>(err: &'a (dyn std::error::Error + 'static)) -> Option<&'a NotPublic> {
    let mut cur: Option<&'a (dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = cur {
        if let Some(found) = e.downcast_ref::<NotPublic>() {
            return Some(found);
        }
        cur = e.source();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    // Addresses of the machine, of the home network and of the cloud metadata service are
    // never reachable; neither are documentation, multicast and reserved ranges.
    #[test]
    fn not_public() {
        for s in [
            "127.0.0.1", "127.8.9.10", "0.0.0.0", "10.0.0.1", "10.255.255.255", "172.16.0.1",
            "172.31.255.1", "192.168.1.1", "169.254.169.254", "100.64.0.1", "100.127.255.255",
            "192.0.0.8", "192.0.2.1", "198.18.0.1", "198.51.100.7", "203.0.113.9", "224.0.0.1",
            "239.255.255.250", "240.0.0.1", "255.255.255.255", "::", "::1", "fc00::1", "fd12:3456::1",
            "fe80::1", "fec0::1", "ff02::1", "2001:db8::1", "2001::1", "::ffff:127.0.0.1",
            "::ffff:192.168.0.1", "::ffff:10.0.0.1", "::127.0.0.1", "64:ff9b::7f00:1",
            "64:ff9b::a00:1", "2002:7f00:1::1", "2002:c0a8:101::1", "100::1",
            // Local-use NAT64 (RFC 8215) and IPv4-translated addresses (RFC 2765).
            "64:ff9b:1::a00:1", "64:ff9b:1:abcd::1", "::ffff:0:a00:1", "::ffff:0:7f00:1",
        ] {
            assert!(!is_public(ip(s)), "{s} non è pubblico");
        }
    }

    // Ordinary public addresses, also right next to the refused ranges.
    #[test]
    fn public() {
        for s in [
            "1.1.1.1", "8.8.8.8", "93.184.216.34", "11.0.0.1", "126.255.255.255", "128.0.0.1",
            "172.15.255.255", "172.32.0.1", "192.167.255.255", "192.169.0.1", "100.63.255.255",
            "100.128.0.1", "169.253.0.1", "198.17.255.255", "198.20.0.1", "223.255.255.254",
            "2606:4700:4700::1111", "2a00:1450:4001::200e", "::ffff:8.8.8.8", "64:ff9b::808:808",
            "2002:808:808::1", "::ffff:0:808:808",
        ] {
            assert!(is_public(ip(s)), "{s} è pubblico");
        }
    }

    fn resolver(map: &'static [(&'static str, &'static [&'static str])]) -> PublicOnly {
        PublicOnly::with_lookup(move |host: String| async move {
            let found = map.iter().find(|(h, _)| *h == host).map(|(_, ips)| ips.iter().map(|s| s.parse().unwrap()).collect());
            found.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "nome sconosciuto"))
        })
    }

    async fn resolve(r: &PublicOnly, host: &str) -> Result<Vec<SocketAddr>, Box<dyn std::error::Error + Send + Sync>> {
        Ok(r.resolve(host.parse().unwrap()).await?.collect())
    }

    // A host with even one non-public address is refused: a site that also points to the
    // machine itself (DNS rebinding with several records) does not get through.
    #[tokio::test]
    async fn mixed_records() {
        let r = resolver(&[("misto.personal-prova.invalid", &["8.8.8.8", "127.0.0.1"])]);
        let err = resolve(&r, "misto.personal-prova.invalid").await.unwrap_err();
        assert_eq!(find_not_public(err.as_ref()).unwrap().host, "misto.personal-prova.invalid");
    }

    #[tokio::test]
    async fn only_public_records() {
        let r = resolver(&[("pubblico.personal-prova.invalid", &["8.8.8.8", "2606:4700:4700::1111"])]);
        let addrs = resolve(&r, "pubblico.personal-prova.invalid").await.unwrap();
        assert_eq!(addrs, vec!["8.8.8.8:0".parse().unwrap(), "[2606:4700:4700::1111]:0".parse().unwrap()]);
    }

    #[tokio::test]
    async fn no_records() {
        let r = resolver(&[("vuoto.personal-prova.invalid", &[])]);
        assert!(find_not_public(resolve(&r, "vuoto.personal-prova.invalid").await.unwrap_err().as_ref()).is_some());
    }

    // A failed lookup stays a network error, not "not public".
    #[tokio::test]
    async fn lookup_failure() {
        let r = resolver(&[]);
        assert!(find_not_public(resolve(&r, "sconosciuto.personal-prova.invalid").await.unwrap_err().as_ref()).is_none());
    }
}
