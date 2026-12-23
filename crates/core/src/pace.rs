//! The pace a skill declares for a site (`net.pace` in its manifest): at least so many seconds
//! between two requests to the domain or any of its subdomains. Before each request (and each
//! redirect) to such a host the backend reserves the next turn: it waits for it if it comes
//! within `MAX_WAIT`, otherwise it refuses (`code: "rate"`) without moving the timer.
//!
//! Where the timer lives:
//! - **Linux**: a file per domain, `$XDG_RUNTIME_DIR/personal-ritmo/<domain>` (or
//!   `/run/user/<uid>/…`), with the nanoseconds of `CLOCK_BOOTTIME` of the last reserved start,
//!   read and written under an exclusive `flock` on the file itself. Every process of the user
//!   that keeps the same rule on the same file shares it (other instances of the app, tests,
//!   tools). If the folder or the file cannot be used, the turns are kept in memory instead.
//! - **Android**: in memory, in the app's process (nothing else there asks the site).
//! - **Windows**: no pace (not tried there; a known limit).
//!
//! A value that cannot be read, or that is further ahead than any reservation can be, is not of
//! the timer: it counts as a request started now (one waits more, never less). An empty or
//! blank file means no request before.

use std::collections::BTreeMap;
use std::io;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The longest the backend waits for a turn before refusing.
pub const MAX_WAIT: Duration = Duration::from_secs(10);
/// A recorded start further ahead than this is not a real reservation (the longest any
/// process sharing the file may book ahead).
const STALE_AHEAD: Duration = Duration::from_secs(60);

/// The paced domain that covers `host`, with its seconds; `None` when the host has no pace.
/// The manifest never declares two domains where one covers the other (`Manifest::validate`).
pub fn domain_for<'a>(host: &str, pace: &'a BTreeMap<String, u64>) -> Option<(&'a str, u64)> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    pace.iter()
        .find(|(d, _)| host == **d || host.ends_with(&format!(".{d}")))
        .map(|(d, s)| (d.as_str(), *s))
}

/// The pace a skill keeps: its own domains, each with the strictest seconds declared for that
/// domain by the installed skills (`others`). Domains it does not declare are not added.
pub fn strictest<'a>(own: &BTreeMap<String, u64>, others: impl Iterator<Item = &'a BTreeMap<String, u64>>) -> BTreeMap<String, u64> {
    let mut out = own.clone();
    for pace in others {
        for (domain, seconds) in pace {
            if let Some(mine) = out.get_mut(domain) {
                *mine = (*mine).max(*seconds);
            }
        }
    }
    out
}

/// The start of the next turn, in nanoseconds of the timer's clock, or how long until a turn
/// would be free when that is over `max_wait`.
fn next_turn(last: Option<i128>, now: i128, every: Duration, max_wait: Duration) -> Result<i128, Duration> {
    let last = last.map(|l| if l > now + STALE_AHEAD.as_nanos() as i128 { now } else { l });
    let start = match last {
        Some(l) => now.max(l + every.as_nanos() as i128),
        None => now,
    };
    let wait = (start - now) as u128;
    if wait > max_wait.as_nanos() {
        return Err(Duration::from_nanos(wait as u64));
    }
    Ok(start)
}

/// Where the turns are kept on this device.
pub struct Pace {
    store: Store,
    /// The turns in memory: the store on Android, the fallback of the files on Linux.
    memory: Memory,
}

enum Store {
    #[cfg(target_os = "linux")]
    Files(std::path::PathBuf),
    Memory,
    Off,
}

struct Memory {
    origin: Instant,
    last: Mutex<BTreeMap<String, i128>>,
}

impl Memory {
    fn new() -> Self {
        Self { origin: Instant::now(), last: Mutex::new(BTreeMap::new()) }
    }

    fn reserve(&self, domain: &str, every: Duration, max_wait: Duration) -> Result<Duration, Duration> {
        let now = self.origin.elapsed().as_nanos() as i128;
        let mut map = self.last.lock().unwrap_or_else(|e| e.into_inner());
        next_turn(map.get(domain).copied(), now, every, max_wait).map(|start| {
            map.insert(domain.to_string(), start);
            Duration::from_nanos((start - now) as u64)
        })
    }
}

impl Pace {
    /// The timer of this device: files on Linux, memory on Android, none elsewhere.
    pub fn for_this_device() -> Self {
        #[cfg(target_os = "linux")]
        {
            let base = std::env::var_os("XDG_RUNTIME_DIR")
                .filter(|d| !d.is_empty())
                .map(std::path::PathBuf::from)
                // SAFETY: getuid has no preconditions and cannot fail.
                .unwrap_or_else(|| format!("/run/user/{}", unsafe { libc::getuid() }).into());
            Self::files(base.join("personal-ritmo"))
        }
        #[cfg(target_os = "android")]
        {
            Self::memory()
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            Self::off()
        }
    }

    /// A timer in files under `dir` (one per domain).
    #[cfg(target_os = "linux")]
    pub fn files(dir: std::path::PathBuf) -> Self {
        Self { store: Store::Files(dir), memory: Memory::new() }
    }

    /// A timer in memory.
    pub fn memory() -> Self {
        Self { store: Store::Memory, memory: Memory::new() }
    }

    /// No pace at all.
    pub fn off() -> Self {
        Self { store: Store::Off, memory: Memory::new() }
    }

    /// Reserves the next turn for `domain`, `every` apart from the previous one: `Ok(wait)`
    /// with the time until it starts (within `max_wait`), or `Err(retry_after)` when it is
    /// further, and then nothing is reserved.
    pub fn reserve(&self, domain: &str, every: Duration, max_wait: Duration) -> io::Result<Result<Duration, Duration>> {
        match &self.store {
            Store::Off => Ok(Ok(Duration::ZERO)),
            Store::Memory => Ok(self.memory.reserve(domain, every, max_wait)),
            // A folder or file that cannot be used (no runtime directory, no permission): the
            // requests still go, paced in memory, instead of failing.
            #[cfg(target_os = "linux")]
            Store::Files(dir) => match files::reserve(dir, domain, every, max_wait) {
                Ok(turn) => Ok(turn),
                Err(e) => {
                    eprintln!("[pace] {domain}: timer file unusable ({e}), turns kept in memory");
                    Ok(self.memory.reserve(domain, every, max_wait))
                }
            },
        }
    }
}

#[cfg(target_os = "linux")]
mod files {
    use super::next_turn;
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Read, Seek, SeekFrom, Write};
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    use std::path::Path;
    use std::time::Duration;

    /// Nanoseconds of `CLOCK_BOOTTIME`: monotonic, the same for every process, counting the
    /// time spent suspended.
    pub fn boottime_ns() -> i128 {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: `ts` is a valid, writable timespec; CLOCK_BOOTTIME exists on every Linux the
        // app supports, and the call only writes into `ts`.
        let rc = unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut ts) };
        assert_eq!(rc, 0, "clock_gettime(CLOCK_BOOTTIME)");
        ts.tv_sec as i128 * 1_000_000_000 + ts.tv_nsec as i128
    }

    /// The start written in the file; `None` (no request before) when it is empty or blank. A
    /// read that fails, bytes that are not UTF-8 and any text that is not a number are not of
    /// the timer: they count as a request started now. Blank is ASCII only: every program that
    /// shares the file has to read it the same way.
    pub fn last_start(file: impl Read, now: i128) -> Option<i128> {
        let mut text = String::new();
        match file.take(64).read_to_string(&mut text) {
            Ok(_) if text.trim_ascii().is_empty() => None,
            Ok(_) => Some(text.trim_ascii().parse().unwrap_or(now)),
            Err(_) => Some(now),
        }
    }

    pub fn reserve(dir: &Path, domain: &str, every: Duration, max_wait: Duration) -> io::Result<Result<Duration, Duration>> {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        let mut file: File = OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).open(dir.join(domain))?;
        file.lock()?;
        let now = boottime_ns();
        let last = last_start(&file, now);
        let outcome = next_turn(last, now, every, max_wait).map(|start| -> io::Result<Duration> {
            file.seek(SeekFrom::Start(0))?;
            file.set_len(0)?;
            file.write_all(start.to_string().as_bytes())?;
            Ok(Duration::from_nanos((start - now) as u64))
        });
        let _ = file.unlock();
        match outcome {
            Ok(written) => Ok(Ok(written?)),
            Err(retry) => Ok(Err(retry)),
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    fn pace_of(entries: &[(&str, u64)]) -> BTreeMap<String, u64> {
        entries.iter().map(|(d, s)| (d.to_string(), *s)).collect()
    }

    #[test]
    fn domain_and_subdomains() {
        let pace = pace_of(&[("personal-prova.invalid", 5)]);
        assert_eq!(domain_for("personal-prova.invalid", &pace), Some(("personal-prova.invalid", 5)));
        assert_eq!(domain_for("www.personal-prova.invalid", &pace), Some(("personal-prova.invalid", 5)));
        assert_eq!(domain_for("CDN.Personal-Prova.Invalid.", &pace), Some(("personal-prova.invalid", 5)));
        assert_eq!(domain_for("altro-personal-prova.invalid", &pace), None);
        assert_eq!(domain_for("personal-prova.invalid.esempio.org", &pace), None);
        assert_eq!(domain_for("esempio.org", &pace), None);
    }

    // Two skills on the same domain: each uses the strictest seconds declared by the
    // installed skills for that domain; its other domains stay as it declared them.
    #[test]
    fn strictest_of_installed() {
        let mine = pace_of(&[("personal-prova.invalid", 5), ("esempio.invalid", 2)]);
        let others = [pace_of(&[("personal-prova.invalid", 9)]), pace_of(&[("personal-prova.invalid", 3), ("altro.invalid", 60)])];
        assert_eq!(strictest(&mine, others.iter()), pace_of(&[("personal-prova.invalid", 9), ("esempio.invalid", 2)]));
        assert_eq!(strictest(&mine, std::iter::empty()), mine);
    }

    #[test]
    fn turns() {
        let every = 5 * S;
        // The first request starts now; the next one `every` after the previous start.
        assert_eq!(next_turn(None, 100, every, 10 * S), Ok(100));
        let after_one = 100 + every.as_nanos() as i128;
        assert_eq!(next_turn(Some(100), 100, every, 10 * S), Ok(after_one));
        // Past the interval: now.
        assert_eq!(next_turn(Some(100), after_one + 7, every, 10 * S), Ok(after_one + 7));
        // Over the longest wait: refused, with the time until a free turn.
        let far = 100 + (12 * S).as_nanos() as i128;
        assert_eq!(next_turn(Some(far), 100, every, 10 * S), Err(17 * S));
        // A start further than any reservation is not of the timer: it counts as now.
        let bogus = 100 + (61 * S).as_nanos() as i128;
        assert_eq!(next_turn(Some(bogus), 100, every, 10 * S), Ok(after_one));
    }

    #[test]
    fn memory_turns() {
        let pace = Pace::memory();
        assert_eq!(pace.reserve("personal-prova.invalid", 5 * S, MAX_WAIT).unwrap(), Ok(Duration::ZERO));
        let second = pace.reserve("personal-prova.invalid", 5 * S, MAX_WAIT).unwrap().unwrap();
        assert!(second > Duration::from_millis(4_900) && second <= 5 * S, "{second:?}");
        let third = pace.reserve("personal-prova.invalid", 5 * S, MAX_WAIT).unwrap().unwrap();
        assert!(third > Duration::from_millis(9_900) && third <= 10 * S, "{third:?}");
        // The fourth would be 15 s away: refused, and the timer does not move.
        let retry = pace.reserve("personal-prova.invalid", 5 * S, MAX_WAIT).unwrap().unwrap_err();
        assert!(retry > Duration::from_millis(14_900), "{retry:?}");
        assert!(pace.reserve("personal-prova.invalid", 5 * S, MAX_WAIT).unwrap().is_err());
        // Another domain has its own timer.
        assert_eq!(pace.reserve("altro.invalid", 5 * S, MAX_WAIT).unwrap(), Ok(Duration::ZERO));
    }

    #[test]
    fn off_never_waits() {
        let pace = Pace::off();
        for _ in 0..3 {
            assert_eq!(pace.reserve("personal-prova.invalid", 5 * S, MAX_WAIT).unwrap(), Ok(Duration::ZERO));
        }
    }

    #[cfg(target_os = "linux")]
    mod linux {
        use super::*;
        use crate::pace::files::{boottime_ns, last_start};

        fn read(dir: &std::path::Path) -> String {
            std::fs::read_to_string(dir.join("personal-prova.invalid")).unwrap()
        }

        // The file holds the nanoseconds of CLOCK_BOOTTIME of the reserved start, and the next
        // turn is exactly `every` later.
        #[test]
        fn file_turns() {
            let dir = tempfile::tempdir().unwrap();
            let pace = Pace::files(dir.path().join("personal-ritmo"));
            let before = boottime_ns();
            assert_eq!(pace.reserve("personal-prova.invalid", 5 * S, MAX_WAIT).unwrap(), Ok(Duration::ZERO));
            let first: i128 = read(&dir.path().join("personal-ritmo")).parse().unwrap();
            assert!(first >= before && first <= boottime_ns());
            assert!(pace.reserve("personal-prova.invalid", 5 * S, MAX_WAIT).unwrap().is_ok());
            let second: i128 = read(&dir.path().join("personal-ritmo")).parse().unwrap();
            assert_eq!(second - first, 5_000_000_000);
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dir.path().join("personal-ritmo")), 0o700);
            assert_eq!(mode(&dir.path().join("personal-ritmo/personal-prova.invalid")), 0o600);
        }

        // A turn over the longest wait is refused and the file stays as it was.
        #[test]
        fn file_too_far() {
            let dir = tempfile::tempdir().unwrap();
            let sub = dir.path().join("personal-ritmo");
            std::fs::create_dir_all(&sub).unwrap();
            let far = (boottime_ns() + 58_000_000_000).to_string();
            std::fs::write(sub.join("personal-prova.invalid"), &far).unwrap();
            let retry = Pace::files(sub.clone()).reserve("personal-prova.invalid", 5 * S, MAX_WAIT).unwrap().unwrap_err();
            assert!(retry > 62 * S && retry <= 63 * S, "{retry:?}");
            assert_eq!(read(&sub), far);
        }

        // Garbage in the file counts as a request started now.
        #[test]
        fn file_unreadable() {
            let dir = tempfile::tempdir().unwrap();
            let sub = dir.path().join("personal-ritmo");
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::write(sub.join("personal-prova.invalid"), "rotto\u{0}\u{ff}").unwrap();
            let wait = Pace::files(sub).reserve("personal-prova.invalid", 5 * S, MAX_WAIT).unwrap().unwrap();
            assert!(wait > Duration::from_millis(4_900) && wait <= 5 * S, "{wait:?}");
        }

        // Bytes that are not UTF-8, also after digits, zero bytes and a space outside ASCII count
        // as a request started now, and the file becomes valid again.
        #[test]
        fn file_ruined() {
            for bytes in [&[0xff, 0xfe][..], b"123\xff", b"\0\0", "\u{a0}".as_bytes()] {
                let dir = tempfile::tempdir().unwrap();
                let sub = dir.path().join("personal-ritmo");
                std::fs::create_dir_all(&sub).unwrap();
                std::fs::write(sub.join("personal-prova.invalid"), bytes).unwrap();
                let before = boottime_ns();
                let wait = Pace::files(sub.clone()).reserve("personal-prova.invalid", 5 * S, MAX_WAIT).unwrap().unwrap();
                assert!(wait > Duration::from_millis(4_900) && wait <= 5 * S, "{bytes:?}: {wait:?}");
                assert!(read(&sub).parse::<i128>().unwrap() >= before + 5_000_000_000, "{bytes:?}");
            }
        }

        // An empty file, or one with only spaces and newlines: no request before.
        #[test]
        fn file_blank() {
            for text in ["", "   ", "\n", " \n\n "] {
                let dir = tempfile::tempdir().unwrap();
                let sub = dir.path().join("personal-ritmo");
                std::fs::create_dir_all(&sub).unwrap();
                std::fs::write(sub.join("personal-prova.invalid"), text).unwrap();
                assert_eq!(Pace::files(sub).reserve("personal-prova.invalid", 5 * S, MAX_WAIT).unwrap(), Ok(Duration::ZERO), "{text:?}");
            }
        }

        // A read that fails counts as a request started now, also after some digits; the same
        // digits read to the end are the start.
        #[test]
        fn failed_read() {
            struct Fails;
            impl io::Read for Fails {
                fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                    Err(io::ErrorKind::Other.into())
                }
            }
            assert_eq!(last_start(Fails, 7), Some(7));
            assert_eq!(last_start(io::Read::chain(&b"5"[..], Fails), 7), Some(7));
            assert_eq!(last_start(&b"5"[..], 7), Some(5));
        }

        // A folder that cannot be made (no runtime directory): the turns are kept in memory,
        // and the requests still go, still paced.
        #[test]
        fn file_folder_unusable() {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("non-una-cartella"), "").unwrap();
            let pace = Pace::files(dir.path().join("non-una-cartella").join("personal-ritmo"));
            assert_eq!(pace.reserve("personal-prova.invalid", 5 * S, MAX_WAIT).unwrap(), Ok(Duration::ZERO));
            let second = pace.reserve("personal-prova.invalid", 5 * S, MAX_WAIT).unwrap().unwrap();
            assert!(second > Duration::from_millis(4_900), "{second:?}");
        }

        // Two threads at once never get the same turn (the lock on the file).
        #[test]
        fn file_concurrent() {
            let dir = tempfile::tempdir().unwrap();
            let sub = dir.path().join("personal-ritmo");
            let waits: Vec<Duration> = std::thread::scope(|s| {
                let handles: Vec<_> = (0..2)
                    .map(|_| {
                        let sub = sub.clone();
                        s.spawn(move || Pace::files(sub).reserve("personal-prova.invalid", 5 * S, MAX_WAIT).unwrap().unwrap())
                    })
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            });
            let (a, b) = (waits[0].min(waits[1]), waits[0].max(waits[1]));
            assert!(a < S && b > Duration::from_millis(4_900), "{waits:?}");
        }
    }
}
