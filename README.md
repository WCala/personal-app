# Personal

**English** · [Italiano](README.it.md)

An app that hosts **skills**: small programs, each with its own purpose, that you download
from a repository of yours and open inside the app. It is available for Linux and Android;
Windows is planned but not available yet (Tauri 2: React + Three.js interface, Rust
backend).

## Download and install

Every version is a [release of this repository](https://github.com/WCala/personal-app/releases),
tagged `v<version>`, with the files of every platform. Pick the one for your system:

| System | File |
| --- | --- |
| Android 7.0 or newer | `personal-<version>-android-universal.apk` |
| Linux with `rpm` (Fedora and similar) | `personal-<version>-linux-x86_64.rpm` |
| Linux with `apt` (Debian, Ubuntu and similar) | `personal-<version>-linux-x86_64.deb` |
| Windows | not available yet |

Next to each file there is a `.sha256` file, and the release also has
`personal-<version>-third-party-licenses.txt`, the licenses of the components inside the app.

**Versions `0.y.z` are test versions**: they work, but they have been tried on few devices,
and a later version may still change how things look or what skills can do. The first stable
version will be `1.0.0`.

### Check the download

Put the file and its `.sha256` in the same folder and run:

```bash
sha256sum -c personal-<version>-android-universal.apk.sha256
```

`OK` means the file arrived whole. It does not say who published it: the `.sha256` comes from
the same page as the file, so whoever could change one could change the other. On Android,
updates are protected by the signature instead: the system installs an update only if it is
signed with the same key as the installed app.

### Android

Open the release page on the phone, download the `.apk` and open it: Android asks you to
allow installing apps from the browser (or from the file manager) the first time. To update,
download the new `.apk` and open it in the same way: it installs over the old one and keeps
your data. You need Android System WebView 101 or newer to open skills (the app does not
start below 94); Android updates it from the Play Store.

The app has been tried on Android 17, in the emulator and on one real phone, and on
Android 11 in the emulator. Other phones and versions have not been tried.

### Linux

On Fedora:

```bash
sudo dnf install ./personal-<version>-linux-x86_64.rpm
```

On Debian or Ubuntu:

```bash
sudo apt install ./personal-<version>-linux-x86_64.deb
```

To update, install the newer file in the same way: it replaces the old version and keeps your
data. The packages need glibc 2.34 or newer and WebKitGTK 2.38 or newer with the 4.1 API (on
Debian and Ubuntu `libwebkit2gtk-4.1-0`, which the package installs). They have been tried
only on Fedora 45; the `.deb` has not been installed on Debian or Ubuntu yet.

### Updates

On Linux and Android the app checks, at most once a day, whether a newer version has been
published here, and says so on the Home. It never downloads or installs anything by itself:
«Scarica» opens the release in your browser. You can turn the check off in Settings.

## What is in this version

- Home with ambient lights, a 3D mascot and the ring that opens the list of skills.
- A catalog that adds up the skills of several repositories, reloaded by itself every 30 seconds while open.
- For each skill: who created it and which repository it comes from.
- A card for each skill with the description taken from its README (up to the line `<!-- personal:end -->`, if there is one) and the button to download it.
- Installation that checks the hash of every file and asks for the permissions.
- Signed catalogs, on Linux and Android: whoever maintains a catalog signs its list of skills with a key of their own, and the app installs and updates only what that key signed. The key of the default catalog is built into the app; for any other catalog the app remembers the first key it sees, and asks you to confirm it when skills from that catalog are already installed. A catalog that is not signed still works, marked «non firmato», and its updates always ask. Before installing, the app checks that the skill is the one shown on its card.
- Skill updates: on Linux and Android a newer version installs by itself when it comes from the same repository, signed, and asks for nothing more (never while the skill is open; it can be turned off in Settings); any other update shows a dot on the skill's icon and «Aggiorna» in the skill. A version that asks for a newer app is not installed, and its card says which app it needs; a version that wipes the skill's data is never automatic: the app asks first.
- A check of the installed skills' files, on Linux and Android: from Settings the app checks the files on the device against the list made at installation, says which are changed, extra or missing, and reinstalls the skill. It finds files damaged or changed after installation; it does not protect against a program that can already write to the app's data.
- A notice of the app's own updates, on Linux and Android: at start, at most once a day, the app asks GitHub for the list of its versions and, if there is a newer one, says so on the Home. GitHub receives the device's IP address and the app's version; it can be turned off in Settings. «Scarica» opens the browser: the app downloads and installs nothing by itself.
- Skills run in an isolated frame, with private storage and network limited to the declared hosts.
- A site inside the app, on Linux and Android 9 or later: a skill can open a page of a site it declared, you browse it, and the skill receives only the address of the first page you open among those it declared. The view has the app's own bar, with the site's domain and an X; the site's cookies stay apart, and «Cancella i dati dei siti» in Settings deletes them.
- Profile (editable mascot) and Settings (color, country, repositories).
- The user's country, derived from the device's language or chosen in Settings: skills read it without asking for permissions.
- Skill settings: each skill declares its own in the manifest, and the app shows and keeps them. For a list of things to mark one by one (yes, no, or nothing) the skill gives the elements while it runs.
- Backup of a skill's data: from its «Altre azioni» menu you export it to a file and import it back, merging it with the data present or restoring it. If the file comes from a repository other than the installed skill's, the app asks before importing it.
- Storage already prepared for syncing between devices; installed skills belong to each device.

## Known limitations

What the app protects, and what it does not yet:

- **Downloaded files are not signed on Linux.** The `.sha256` tells you a file arrived whole,
  not who made it. On Android the system checks the signature of every update; the first
  installation, on any system, trusts the release page.
- **A catalog you add is trusted with the first key it shows.** Whoever holds that key decides
  which skills arrive and, with automatic updates on, when a new version runs, always within
  the permissions you approved. If the repository is already in someone else's hands the
  first time the app reads it, their key is the one remembered. A catalog that is not signed
  is trusted as the repository is. Add only catalogs of people you trust; automatic updates
  can be turned off in Settings.
- **A stolen catalog key cannot be revoked from the app.** For the default catalog a new
  version of the app is needed.
- **A skill can show a field to pick a file.** The file you choose there goes to that skill,
  as it would to a website.
- **A skill can make the device contact addresses it was not given, and use them to send out
  small amounts of data.** On Android and on Linux it can make the device open a connection
  to an address and a port it chooses, even without the network permission. Whoever controls
  that address sees the contact, and the address, port or name a skill chooses can carry
  pieces of its data. On every system, if one of its declared hosts points to a device of
  your home network, the images and media it loads are requested from that device. The skill
  never receives what comes back. Do not count on a missing network permission to keep a
  skill's data on your device.
- **An open skill can disturb the app**, for example make it slow, make a page of the app fail
  to load, or make it close. It does not get the app's data or another skill's.
- **A site opened by a skill is a web page like any other.** It can ask for a password or
  pretend to be another site: look at the domain in the app's bar. A skill chooses the address
  it opens, and the site sees you with the cookies it left there before, also from another
  skill.
- **Backups are plain text.** A file exported from a skill contains its data unencrypted: keep
  it where you would keep the data itself.
- **Not tried yet**: the `.deb` on Debian or Ubuntu; other Linux distributions;
  Android phones other than one; Android versions below 17 beyond the emulator.

To report a vulnerability, see [SECURITY.md](SECURITY.md).

## Building from source

You need Node 22+, Rust and the [Tauri prerequisites](https://tauri.app/start/prerequisites/)
for your system.

```bash
npm ci
npm run tauri dev

# With a catalog that lives in a folder on the computer (absolute path):
PERSONAL_REGISTRY="<catalog folder>" npm run tauri dev
```

Without `PERSONAL_REGISTRY` the app uses the repositories listed in Settings
(`owner/repo`, or the path of a folder): at first there is only the catalog
`WCala/personal-skills`, which you can remove or put next to others. In `PERSONAL_REGISTRY`
you can list more than one, separated by `;`. How to write a skill and how to organize a
catalog: the guide in the [README of `WCala/personal-skills`](https://github.com/WCala/personal-skills/blob/main/README.md).

### Several repositories

The app adds up the skills of all the repositories in the list. If two repositories
publish a skill with the same id, the one from the repository listed first wins; a skill
already in use stays tied to the repository it came from. To switch to another repository
the app asks for confirmation, because the new skill will be able to read the data saved
by the previous one.

Other commands:

| Command | What it does |
| --- | --- |
| `npm run dev` | Only the interface in the browser, with a fake backend. Handy for working on the graphics. The catalog is the first folder listed in `PERSONAL_REGISTRY`; without it, it is empty. |
| `npm run release:linux` | Builds the `.deb` and `.rpm` packages for Linux (see «Building a release»). |
| `npm run test:core` | Runs the backend tests. |

### Android

You need the Android SDK with the NDK (installed by Android Studio, or by `sdkmanager` from
the command-line tools: platform and build-tools 37, NDK, platform-tools), a JDK, the
variables `ANDROID_HOME`, `NDK_HOME` and `JAVA_HOME`, and the Rust targets:

```bash
rustup target add aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android
npm run tauri android dev                # on the connected phone or on the emulator
npm run tauri android build -- --debug --apk --target x86_64   # a test APK for the emulator
npm run release:android                  # the APK for all architectures, signed if the key is there
```

The Android project is in `src-tauri/gen/android` (created by `tauri android init`: no need
to run it again). A phone installs only a signed APK, and an update only if it is signed
with the same key as the installed version. The key is not in this repository: to sign,
create a file `src-tauri/gen/android/keystore.properties` (ignored by git) that says where
yours is:

```properties
keyAlias=<key alias>
password=<keystore password, the same as the key password>
storeFile=<absolute path of the .jks file>
```

With the file, `--apk` produces a signed `app-universal-release.apk`; without it, it
produces `app-universal-release-unsigned.apk`, which a phone does not install. A key is
created once with `keytool -genkeypair -keystore <file>.jks -keyalg RSA -keysize 2048
-validity 10000 -alias <alias>`: whoever loses it can no longer publish updates for the
installed app, so keep it in a backup too.

`keystore.properties` follows the rules of Java `.properties` files: a `\` starts an
escape, so write it as `\\`. Every new APK also needs a higher `version` in
`src-tauri/tauri.conf.json`, from which Android takes `versionCode`: a phone does not install
an update with the same or a lower number.

The app has been tried on Android 17, in the emulator and on one real phone, and on Android 11
in the emulator: the catalog, installing and using skills, Settings, Profile and the data
backup work.

### Building a release

```bash
npm ci
npm run release:linux      # on Linux: .deb and .rpm in target/release/bundle/
npm run release:android    # the universal APK in src-tauri/gen/android/app/build/outputs/apk/
```

Both commands build the Rust code with `--locked`, so with exactly the crates in
`Cargo.lock`. The interface is built with the packages in `node_modules`: exactly those of
`package-lock.json` if you installed them with `npm ci`. Android has no lockfile: the
libraries are declared with fixed versions in `build.gradle.kts`, Gradle chooses the versions
of what they depend on, and the Gradle download is checked against its sha256. The commands
also replace, in what the Rust compiler writes, the folders of the machine that builds it
(the folder of this repository, the Cargo folder, the rustup folder and the build folder, if
Cargo puts it elsewhere) with neutral names, so those paths do not carry your home folder or
your user name. Other tools can still write a path: look for your home folder in a package
before you share it. The folders are read from the
machine while it builds (`CARGO_HOME` and `RUSTUP_HOME`, or their defaults): nothing to
configure. The commands stop if `RUSTFLAGS` or `CARGO_ENCODED_RUSTFLAGS` is set, even empty,
because it would replace the flags that do this. Development builds keep the real paths,
which make errors easier to read.

Linux packages work only on systems at least as recent as the one that builds them, for
glibc and WebKitGTK.

## How it is made

```
crates/core/           Logic without Tauri, with its tests
  manifest.rs          A skill's manifest and its rules
  settings.rs          The settings declared by skills and the check of their values
  country.rs           The user's country: from the system language, or chosen
  catalog.rs           Merging several repositories into one catalog
  registry.rs          The catalog: index.signed.json (or index.json) from GitHub, with ETag, or from a folder
  signing.rs           The catalog's signature: verification, the key of each catalog
  installer.rs         Download with sha256 check and replacement in one step
  store.rs             Document storage on SQLite, prepared for syncing
  backup.rs            The backup file of a skill's data, fully checked on the way in
  net.rs               Network requests for skills, only to the declared hosts
src-tauri/             The Tauri app
  src/commands.rs      The commands called by the interface
  src/files.rs         The system's «Save» and «Open» dialogs, opened only by the backend
  src/protocol.rs      The skill:// protocol that serves the skills' files, with their CSP
  src/session.rs       Session key that separates the interface from the skills
src/                   Interface (React)
  lib/bridge.ts        The bridge between a skill's frame and the backend
  lib/mock.ts          Fake backend for the preview in the browser
  avatar/              The 3D mascot built in code
public/__sdk__/sdk.js  The SDK that skills include
src/licenses/          The third-party licenses shown in Settings › «Licenze»
scripts/release-build.mjs  The release builds, without the paths of the machine
```

## How skills are isolated

Skills are downloaded code, so the app does not trust them:

1. **Isolated frame.** Each skill runs in an `<iframe sandbox="allow-scripts allow-forms">`:
   it has an origin of its own, does not see the app's page, has no `localStorage` and
   cannot change the window's page.
2. **No direct network.** The skill's files arrive with a Content-Security-Policy that
   blocks every connection, except images and media from the hosts in the manifest (for
   what it does not cover, see «Known limitations»). The skill asks the app
   (`personal.net.fetch`) and the backend accepts only https to the hosts listed in the
   manifest, redirects included. To open a page in the browser, too, the skill has to ask
   the app (`personal.app.openExternal`): it works only for the same hosts, and every time
   the app asks you for confirmation, showing the address.
3. **Permissions from the approved manifest.** At installation the app saves the catalog's
   manifest; the checks are made on that one, not on what the skill declares while it
   runs.
4. **Session key.** The backend commands that read or change data require a key handed
   out only once to the main page. The web engine does not always tell a frame's requests
   from the page's (on Linux and on less recent Android systems it does not), and this key
   is what keeps the skills out anyway.
5. **Verified files.** Every downloaded file must match `index.json` in size and sha256;
   otherwise the installation is cancelled and the previous version stays. On Linux and
   Android that list is read only after checking the catalog's signature
   (`index.signed.json`, minisign): a list changed without the key blocks the catalog, and
   the skills already installed still open.
6. **Settings drawn by the app.** A skill declares its settings in the manifest; in Settings
   the app draws the entries, as text, without running any of the skill's code. Every value
   is checked by the backend against the approved manifest, and a skill cannot write
   elsewhere what the app keeps (the collections whose name starts with `_`). The elements a
   skill gives for a list of marks are checked the same way and shown as text.

7. **Backup only from the app.** Exporting and importing a skill's data is done by the app,
   from its menu: a skill cannot start it, and you choose the file in the system's dialog.
   The exported file is in plain text; the imported one is checked in full before anything
   is written, and goes only into that skill's data.

8. **Sites in a view of their own.** The page of a site a skill opens is not in the skill's
   frame nor in the app's page: it is a separate window (Linux) or screen in its own process
   (Android), with its own cookies and nothing of the app inside. It opens only after you
   touch the skill, stays on the site's domain, and gives the skill one address, without its
   parameters.

Whoever holds a catalog's key still controls which skills arrive and with which permissions,
and, with automatic updates on, when a new version of an installed skill runs (always within
the permissions you already approved); for a catalog that is not signed, whoever controls
the repository. Keep your key off the repository, protect the repository too (protected
`main` branch, no collaborators you do not trust), and add other people's catalogs only if
you trust who maintains them. How to sign a catalog: the README of
[personal-skills](https://github.com/WCala/personal-skills).

## Third-party licenses

Personal contains open-source components: the Rust crates of the backend, the JavaScript
packages of the interface, the Android libraries and two typefaces. Their names, versions,
licenses and license texts are in the app (Settings › «Licenze»), in
[`src/licenses/`](src/licenses/) and, for each release, in
`personal-<version>-third-party-licenses.txt`. The Linux packages also install the list in
`/usr/share/doc/personal/` (`.deb`) and `/usr/share/licenses/personal/` (`.rpm`).

## Contributing

Issues are welcome: bugs, questions, ideas. Pull requests from others are not accepted for
now, because the project is still changing quickly and is reviewed by one person: if you have
a fix or an idea, open an issue and describe it there.

Security problems go through a private report, not an issue: see [SECURITY.md](SECURITY.md).

## License

[Apache License 2.0](LICENSE). Copyright 2026 WCala.
