# Personal

Un'app che ospita **skill**: piccoli programmi, ognuno con il suo scopo, che scarichi
da un tuo repository e apri dentro l'app. Una sola base di codice per Windows, Linux
e Android (Tauri 2: interfaccia React + Three.js, backend Rust).

## Cosa c'è in questa versione

- Home con luci d'ambiente, mascotte 3D e l'anello che apre l'elenco delle skill.
- Catalogo che somma le skill di più repository, ricaricato da solo ogni 30 secondi mentre è aperto.
- Per ogni skill: chi l'ha creata e da quale repository arriva.
- Scheda di ogni skill con la descrizione presa dal suo README e il bottone per scaricarla.
- Installazione con controllo dell'impronta di ogni file e richiesta dei permessi.
- Skill eseguite in un riquadro isolato, con archivio privato e rete limitata agli host dichiarati.
- Profilo (mascotte modificabile) e Impostazioni (colore, paese, repository).
- Paese dell'utente, ricavato dalla lingua del dispositivo o scelto nelle Impostazioni: le skill lo leggono senza chiedere permessi.
- Impostazioni delle skill: ogni skill dichiara le sue nel manifest, e l'app le mostra e le custodisce.
- Archivio già pronto per la sincronizzazione tra dispositivi (vedi «Cosa manca»).

## Cosa manca

- **Sincronizzazione telefono–PC.** L'archivio sa già produrre e applicare i cambiamenti
  (`changes_since`, `apply_remote` in `crates/core/src/store.rs`, con i test); manca il
  trasporto: abbinamento dei dispositivi e scambio cifrato in rete locale.
- **Lettura delle notifiche su Android** (serve alla skill dei pagamenti).
- **Connettori** tra skill: il manifest ha già `kind`, `requires` e `provides`, ma l'app non li usa ancora.
- Le skill vere: pagamenti e lista desideri.

## Avvio

Servono Node 22+, Rust e i [prerequisiti di Tauri](https://tauri.app/start/prerequisites/)
per il tuo sistema.

```bash
npm install
npm run tauri dev

# Con un catalogo che sta in una cartella del computer (percorso assoluto):
PERSONAL_REGISTRY="<cartella del catalogo>" npm run tauri dev
# Windows (PowerShell):  $env:PERSONAL_REGISTRY="<cartella del catalogo>"; npm run tauri dev
```

Senza `PERSONAL_REGISTRY` l'app usa i repository elencati nelle Impostazioni
(`proprietario/repo`, oppure il percorso di una cartella): all'inizio c'è solo il catalogo
`WCala/personal-skills`, che puoi togliere o affiancare ad altri. In `PERSONAL_REGISTRY` puoi
indicarne più di uno separandoli con `;`. Per un tuo catalogo prendi a modello
`WCala/personal-skills`.

### Più repository

L'app somma le skill di tutti i repository in elenco. Se due repository pubblicano una
skill con lo stesso id, vale quella del repository che viene prima; una skill già usata
resta legata al repository da cui è arrivata. Per passare a un altro repository l'app
chiede conferma, perché la nuova skill potrà leggere i dati salvati dalla precedente.

Altri comandi:

| Comando | Cosa fa |
| --- | --- |
| `npm run dev` | Solo l'interfaccia nel browser, con un backend finto. Comodo per lavorare sulla grafica. Il catalogo è la prima cartella indicata in `PERSONAL_REGISTRY`; senza, è vuoto. |
| `npm run tauri build` | Crea il programma installabile per il sistema su cui lo esegui. |
| `npm run test:core` | Esegue i test del backend. |

### Android

Servono Android Studio (SDK e NDK), `JAVA_HOME` e `ANDROID_HOME` impostati, e i target Rust:

```bash
rustup target add aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android
npm run tauri android init     # una volta sola: crea src-tauri/gen/android
npm run tauri android dev      # sul telefono collegato o sull'emulatore
npm run tauri android build    # crea l'APK
```

La build Android non è ancora stata provata: il codice è scritto per compilare anche
lì (nessuna dipendenza da librerie di sistema), ma va verificato su un dispositivo.

## Com'è fatto

```
crates/core/           Logica senza Tauri, con i suoi test
  manifest.rs          Il manifest di una skill e le sue regole
  settings.rs          Le impostazioni dichiarate dalle skill e il controllo dei loro valori
  country.rs           Il paese dell'utente: dalla lingua del sistema, o scelto
  catalog.rs           L'unione di più repository in un solo catalogo
  registry.rs          Il catalogo: index.json da GitHub (con ETag) o da una cartella
  installer.rs         Download con verifica sha256 e sostituzione in un colpo solo
  store.rs             Archivio a documenti su SQLite, pronto per la sincronizzazione
  net.rs               Richieste di rete per le skill, solo verso gli host dichiarati
src-tauri/             L'app Tauri
  src/commands.rs      I comandi chiamati dall'interfaccia
  src/protocol.rs      Protocollo skill:// che serve i file delle skill, con la loro CSP
  src/session.rs       Chiave di sessione che separa l'interfaccia dalle skill
src/                   Interfaccia (React)
  lib/bridge.ts        Il ponte tra il riquadro di una skill e il backend
  lib/mock.ts          Backend finto per l'anteprima nel browser
  avatar/              La mascotte 3D costruita in codice
public/__sdk__/sdk.js  L'SDK che le skill includono
```

## Come sono isolate le skill

Le skill sono codice scaricato, quindi l'app non si fida:

1. **Riquadro isolato.** Ogni skill gira in un `<iframe sandbox="allow-scripts allow-forms">`:
   ha un'origine tutta sua, non vede la pagina dell'app, non ha `localStorage` e non può
   cambiare pagina alla finestra.
2. **Niente rete diretta.** I file della skill arrivano con una Content-Security-Policy che
   blocca ogni connessione. La skill chiede all'app (`personal.net.fetch`) e il backend
   accetta solo https verso gli host elencati nel manifest, reindirizzamenti compresi.
   Anche per aprire una pagina nel browser la skill deve chiedere all'app
   (`personal.app.openExternal`): vale solo per gli stessi host, e ogni volta l'app ti
   chiede conferma mostrando l'indirizzo.
3. **Permessi dal manifest approvato.** All'installazione l'app salva il manifest del catalogo;
   i controlli si fanno su quello, non su ciò che la skill dichiara mentre gira.
4. **Chiave di sessione.** Ogni comando del backend chiede una chiave consegnata una sola volta
   alla pagina principale. Su Linux e Android il motore web non distingue le richieste di un
   riquadro da quelle della pagina, e questa chiave è ciò che tiene comunque fuori le skill.
5. **File verificati.** Ogni file scaricato deve corrispondere per dimensione e sha256 a
   `index.json`; altrimenti l'installazione si annulla e resta la versione precedente.
6. **Impostazioni disegnate dall'app.** Una skill dichiara le sue impostazioni nel manifest;
   nelle Impostazioni le voci le disegna l'app, come testo, senza eseguire codice della
   skill. Ogni valore è controllato dal backend sul manifest approvato, e una skill non può
   scrivere altrove ciò che l'app custodisce (le raccolte che iniziano con `_`).

Chi controlla un repository controlla comunque quali skill arrivano e con quali permessi:
proteggi il tuo (ramo `main` protetto, niente collaboratori di cui non ti fidi) e aggiungi
repository di altri solo se ti fidi di chi li cura.

## Come si lavora sul progetto

- `main` è sempre la versione stabile: ci arriva solo codice che compila e passa i test.
- Ogni novità nasce su un ramo (`feat/…`, `fix/…`) e arriva su `main` con una pull request.
- Il progetto non usa i workflow di GitHub: i controlli si lanciano a mano prima di ogni
  pull request e di nuovo dopo il merge, prima di spingere `main`: `npm run build`
  (interfaccia) e `npm run test:core` (backend). Prima di lanciarli `git status` non deve
  mostrare file fuori dal commit: i controlli leggono la cartella, non ciò che finirà su
  GitHub.
- Una versione si costruisce sul computer con `npm run tauri build`, una volta per sistema
  (su Linux escono i pacchetti per Linux, su Windows quelli per Windows), e si allega a
  mano a una release di GitHub. Il numero di versione è in `src-tauri/tauri.conf.json`; i
  pacchetti escono in `target/release/bundle/`. Questa procedura non è ancora stata
  provata; i pacchetti per Linux funzionano solo su sistemi recenti almeno quanto quello
  su cui sono stati costruiti.

## Licenza

[Apache License 2.0](LICENSE). Copyright 2026 WCala.
