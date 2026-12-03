# Personal

**English** · [Italiano](README.it.md)

An app that hosts **skills**: small programs, each with its own purpose, that you download
from a repository of yours and open inside the app. One codebase for Windows, Linux and
Android (Tauri 2: React + Three.js interface, Rust backend).

## What is in this version

- Home with ambient lights, a 3D mascot and the ring that opens the list of skills.
- A catalog that adds up the skills of several repositories, reloaded by itself every 30 seconds while open.
- For each skill: who created it and which repository it comes from.
- A card for each skill with the description taken from its README (up to the line `<!-- personal:end -->`, if there is one) and the button to download it.
- Installation that checks the hash of every file and asks for the permissions.
- Skill updates: on Linux and Android a newer version installs by itself when it comes from the same repository and asks for nothing more (never while the skill is open; it can be turned off in Settings); any other update shows a dot on the skill's icon and «Aggiorna» in the skill. A version that asks for a newer app is not installed, and its card says which app it needs; a version that wipes the skill's data is never automatic: the app asks first.
- A check of the installed skills' files, on Linux and Android: from Settings the app checks the files on the device against the list made at installation, says which are changed, extra or missing, and reinstalls the skill. It finds files damaged or changed after installation; it does not protect against a program that can already write to the app's data.
- A notice of the app's own updates, on Linux and Android: at start, at most once a day, the app asks GitHub for the list of its versions and, if there is a newer one, says so on the Home. GitHub receives the device's IP address and the app's version; it can be turned off in Settings. «Scarica» opens the browser: the app downloads and installs nothing by itself.
- Skills run in an isolated frame, with private storage and network limited to the declared hosts.
- Profile (editable mascot) and Settings (color, country, repositories).
- The user's country, derived from the device's language or chosen in Settings: skills read it without asking for permissions.
- Skill settings: each skill declares its own in the manifest, and the app shows and keeps them. For a list of things to mark one by one (yes, no, or nothing) the skill gives the elements while it runs.
- Backup of a skill's data: from its «Altre azioni» menu you export it to a file and import it back, merging it with the data present or restoring it. If the file comes from a repository other than the installed skill's, the app asks before importing it.
- Storage already prepared for syncing between devices; installed skills belong to each device.

## Getting started

You need Node 22+, Rust and the [Tauri prerequisites](https://tauri.app/start/prerequisites/)
for your system.

```bash
npm install
npm run tauri dev

# With a catalog that lives in a folder on the computer (absolute path):
PERSONAL_REGISTRY="<catalog folder>" npm run tauri dev
# Windows (PowerShell):  $env:PERSONAL_REGISTRY="<catalog folder>"; npm run tauri dev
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
| `npm run tauri build` | Builds the installable program for the system you run it on. |
| `npm run test:core` | Runs the backend tests. |

### Android

You need the Android SDK with the NDK (installed by Android Studio, or by `sdkmanager` from
the command-line tools: platform and build-tools 37, NDK, platform-tools), a JDK, the
variables `ANDROID_HOME`, `NDK_HOME` and `JAVA_HOME`, and the Rust targets:

```bash
rustup target add aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android
npm run tauri android dev                # on the connected phone or on the emulator
npm run tauri android build -- --debug --apk --target x86_64   # a test APK for the emulator
npm run tauri android build -- --apk     # the APK for all architectures, signed if the key is there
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
escape, so write it as `\\` (in paths, `/` also works on Windows). Every new APK also
needs a higher `version` in `src-tauri/tauri.conf.json`, from which Android takes
`versionCode`: a phone does not install an update with the same or a lower number.

On Android the app has been tested **only in an emulator** (Android 17), never on a real
phone nor on earlier versions of Android: the catalog, installing and using skills,
Settings, Profile and the data backup work.

## How it is made

```
crates/core/           Logic without Tauri, with its tests
  manifest.rs          A skill's manifest and its rules
  settings.rs          The settings declared by skills and the check of their values
  country.rs           The user's country: from the system language, or chosen
  catalog.rs           Merging several repositories into one catalog
  registry.rs          The catalog: index.json from GitHub (with ETag) or from a folder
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
```

## How skills are isolated

Skills are downloaded code, so the app does not trust them:

1. **Isolated frame.** Each skill runs in an `<iframe sandbox="allow-scripts allow-forms">`:
   it has an origin of its own, does not see the app's page, has no `localStorage` and
   cannot change the window's page.
2. **No direct network.** The skill's files arrive with a Content-Security-Policy that
   blocks every connection, except images and media from the hosts in the manifest. The skill asks the app (`personal.net.fetch`) and the backend
   accepts only https to the hosts listed in the manifest, redirects included. To open a
   page in the browser, too, the skill has to ask the app (`personal.app.openExternal`): it
   works only for the same hosts, and every time the app asks you for confirmation,
   showing the address.
3. **Permissions from the approved manifest.** At installation the app saves the catalog's
   manifest; the checks are made on that one, not on what the skill declares while it
   runs.
4. **Session key.** The backend commands that read or change data require a key handed
   out only once to the main page. The web engine does not always tell a frame's requests from the page's (on Linux
   and on less recent Android systems it does not), and this key is what keeps the skills
   out anyway.
5. **Verified files.** Every downloaded file must match `index.json` in size and sha256;
   otherwise the installation is cancelled and the previous version stays.
6. **Settings drawn by the app.** A skill declares its settings in the manifest; in Settings
   the app draws the entries, as text, without running any of the skill's code. Every value
   is checked by the backend against the approved manifest, and a skill cannot write
   elsewhere what the app keeps (the collections whose name starts with `_`). The elements a
   skill gives for a list of marks are checked the same way and shown as text.

7. **Backup only from the app.** Exporting and importing a skill's data is done by the app,
   from its menu: a skill cannot start it, and you choose the file in the system's dialog.
   The exported file is in plain text; the imported one is checked in full before anything
   is written, and goes only into that skill's data.

Whoever controls a repository still controls which skills arrive and with which
permissions, and, with automatic updates on, when a new version of an installed skill runs
(always within the permissions you already approved): protect yours (protected `main` branch, no collaborators you do not trust) and
add other people's repositories only if you trust who maintains them.

## License

[Apache License 2.0](LICENSE). Copyright 2026 WCala.
