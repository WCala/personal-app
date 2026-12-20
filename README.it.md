# Personal

[English](README.md) · **Italiano**

Un'app che ospita **skill**: piccoli programmi, ognuno con il suo scopo, che scarichi
da un tuo repository e apri dentro l'app. C'è per Linux e Android; Windows è nei piani ma
non ancora disponibile (Tauri 2: interfaccia React + Three.js, backend Rust).

## Scaricare e installare

Ogni versione è una [release di questo repository](https://github.com/WCala/personal-app/releases),
con il tag `v<versione>`, e contiene i file di tutte le piattaforme. Scegli quello del tuo
sistema:

| Sistema | File |
| --- | --- |
| Android 7.0 o più recente | `personal-<versione>-android-universal.apk` |
| Linux con `rpm` (Fedora e simili) | `personal-<versione>-linux-x86_64.rpm` |
| Linux con `apt` (Debian, Ubuntu e simili) | `personal-<versione>-linux-x86_64.deb` |
| Windows | non ancora disponibile |

Accanto a ogni file c'è un file `.sha256`, e nella release c'è anche
`personal-<versione>-third-party-licenses.txt`, le licenze dei componenti che l'app contiene.

**Le versioni `0.y.z` sono di prova**: funzionano, ma sono state provate su pochi
dispositivi, e una versione successiva può ancora cambiare l'aspetto o ciò che le skill
possono fare. La prima versione stabile sarà la `1.0.0`.

### Controllare il file scaricato

Metti il file e il suo `.sha256` nella stessa cartella e lancia:

```bash
sha256sum -c personal-<versione>-android-universal.apk.sha256
```

`OK` vuol dire che il file è arrivato intero. Non dice chi l'ha pubblicato: il `.sha256`
viene dalla stessa pagina del file, quindi chi potesse cambiare l'uno potrebbe cambiare
anche l'altro. Su Android gli aggiornamenti li protegge invece la firma: il sistema installa
un aggiornamento solo se è firmato con la stessa chiave dell'app installata.

### Android

Apri la pagina della release sul telefono, scarica l'`.apk` e aprilo: la prima volta Android
chiede di permettere l'installazione di app dal browser (o dal gestore dei file). Per
aggiornare, scarica il nuovo `.apk` e aprilo allo stesso modo: si installa sopra il vecchio e
tiene i tuoi dati. Per aprire le skill serve Android System WebView 101 o più recente (sotto
la 94 l'app non parte); Android lo aggiorna dal Play Store.

L'app è stata provata su Android 17, nell'emulatore e su un telefono vero, e su Android 11
nell'emulatore. Altri telefoni e altre versioni non sono stati provati.

### Linux

Su Fedora:

```bash
sudo dnf install ./personal-<versione>-linux-x86_64.rpm
```

Su Debian o Ubuntu:

```bash
sudo apt install ./personal-<versione>-linux-x86_64.deb
```

Per aggiornare, installa allo stesso modo il file più nuovo: sostituisce la versione vecchia
e tiene i tuoi dati. I pacchetti vogliono glibc 2.34 o più recente e WebKitGTK 2.38 o più
recente con l'API 4.1 (su Debian e Ubuntu `libwebkit2gtk-4.1-0`, che il pacchetto installa).
Sono stati provati solo su Fedora 45; il `.deb` non è ancora stato installato su Debian o
Ubuntu.

### Aggiornamenti

Su Linux e Android l'app controlla, al massimo una volta al giorno, se qui è uscita una
versione più nuova, e lo dice in Home. Non scarica e non installa mai nulla da sola:
«Scarica» apre la release nel browser. Il controllo si spegne nelle Impostazioni.

## Cosa c'è in questa versione

- Home con luci d'ambiente, mascotte 3D e l'anello che apre l'elenco delle skill.
- Catalogo che somma le skill di più repository, ricaricato da solo ogni 30 secondi mentre è aperto.
- Per ogni skill: chi l'ha creata e da quale repository arriva.
- Scheda di ogni skill con la descrizione presa dal suo README (fino alla riga `<!-- personal:end -->`, se c'è) e il bottone per scaricarla.
- Installazione con controllo dell'impronta di ogni file e richiesta dei permessi.
- Cataloghi firmati, su Linux e Android: chi cura un catalogo firma il suo elenco di skill con una chiave sua, e l'app installa e aggiorna solo ciò che quella chiave ha firmato. La chiave del catalogo predefinito è scritta nell'app; per ogni altro catalogo l'app ricorda la prima chiave che vede, e te la fa confermare se da quel catalogo hai già installato delle skill. Un catalogo non firmato funziona lo stesso, segnato «non firmato», e i suoi aggiornamenti chiedono sempre. Prima di installare, l'app controlla che la skill sia quella mostrata nella sua scheda.
- Aggiornamenti delle skill: su Linux e Android una versione più alta si installa da sola quando arriva dallo stesso repository, firmata, e non chiede nulla di più (mai mentre la skill è aperta; si spegne nelle Impostazioni); ogni altro aggiornamento mostra un pallino sull'icona della skill e «Aggiorna» nella skill. Una versione che chiede un'app più nuova non si installa, e la sua scheda dice quale app serve; una versione che azzera i dati della skill non è mai automatica: l'app chiede prima.
- Controllo dei file delle skill installate, su Linux e Android: dalle Impostazioni l'app ricontrolla i file sul dispositivo contro l'elenco fatto all'installazione, dice quali sono cambiati, in più o mancanti, e reinstalla la skill. Trova file rovinati o cambiati dopo l'installazione; non protegge da un programma che può già scrivere nei dati dell'app.
- Avviso degli aggiornamenti dell'app, su Linux e Android: all'avvio, al massimo una volta al giorno, l'app chiede a GitHub l'elenco delle sue versioni e, se ce n'è una più nuova, lo dice in Home. GitHub riceve l'indirizzo IP del dispositivo e la versione dell'app; si spegne nelle Impostazioni. «Scarica» apre il browser: l'app non scarica e non installa nulla da sé.
- Skill eseguite in un riquadro isolato, con archivio privato e rete limitata agli host dichiarati.
- Un sito dentro l'app, su Linux e su Android 9 o successivi: una skill può aprire una pagina di un sito che ha dichiarato, navighi tu, e la skill riceve solo l'indirizzo della prima pagina che apri tra quelle dichiarate. La vista ha la barra dell'app, con il dominio del sito e una X; i cookie del sito restano separati, e «Cancella i dati dei siti» nelle Impostazioni li cancella.
- Profilo (mascotte modificabile) e Impostazioni (colore, paese, repository).
- Paese dell'utente, ricavato dalla lingua del dispositivo o scelto nelle Impostazioni: le skill lo leggono senza chiedere permessi.
- Impostazioni delle skill: ogni skill dichiara le sue nel manifest, e l'app le mostra e le custodisce. Per un elenco di cose da segnare una per una (sì, no, o niente) gli elementi li fornisce la skill mentre gira.
- Backup dei dati di una skill: dal suo menu «Altre azioni» li esporti in un file e li reimporti, unendoli a quelli presenti o ripristinandoli. Se il file viene da un repository diverso da quello della skill installata, l'app chiede prima di importarlo.
- Archivio già pronto per la sincronizzazione tra dispositivi; le skill installate sono di ogni dispositivo.

## Limiti noti

Che cosa l'app protegge, e che cosa non ancora:

- **Su Linux i file scaricati non sono firmati.** Il `.sha256` dice che un file è arrivato
  intero, non chi l'ha fatto. Su Android il sistema controlla la firma di ogni
  aggiornamento; la prima installazione, su ogni sistema, si fida della pagina della release.
- **Un catalogo che aggiungi è fidato con la prima chiave che mostra.** Chi tiene quella
  chiave decide quali skill arrivano e, con gli aggiornamenti automatici accesi, quando gira
  una versione nuova, sempre dentro i permessi che hai approvato. Se la prima volta che l'app
  lo legge il repository è già in mano ad altri, la chiave ricordata è la loro. Un catalogo
  non firmato è fidato quanto il repository. Aggiungi solo cataloghi di persone di cui ti
  fidi; gli aggiornamenti automatici si spengono nelle Impostazioni.
- **Una chiave di un catalogo rubata non si revoca dall'app.** Per il catalogo predefinito
  serve una versione nuova dell'app.
- **Una skill può mostrare un campo per scegliere un file.** Il file che scegli lì va a
  quella skill, come andrebbe a un sito.
- **Una skill può far contattare al dispositivo indirizzi che non le sono stati dati, e
  usarli per far uscire piccole quantità di dati.** Su Android e su Linux può far aprire al
  dispositivo una connessione verso un indirizzo e una porta che sceglie lei, anche senza il
  permesso di rete. Chi controlla quell'indirizzo vede il contatto, e l'indirizzo, la porta
  o il nome che una skill sceglie possono portare pezzi dei suoi dati. Su ogni sistema, se
  uno degli host che dichiara punta a un dispositivo della tua rete di casa, le immagini e i
  contenuti che carica si chiedono a quel dispositivo. La skill non riceve mai ciò che torna
  indietro. Non contare sull'assenza del permesso di rete per tenere sul dispositivo i dati
  di una skill.
- **Una skill aperta può disturbare l'app**, per esempio rallentarla, far fallire il
  caricamento di una pagina dell'app o farla chiudere. Non ottiene i dati dell'app né
  quelli di un'altra skill.
- **Un sito aperto da una skill è una pagina web come le altre.** Può chiedere una password o
  fingersi un altro sito: guarda il dominio nella barra dell'app. L'indirizzo che si apre lo
  sceglie la skill, e il sito ti vede con i cookie che ha lasciato lì prima, anche da
  un'altra skill.
- **I backup sono testo in chiaro.** Il file esportato da una skill contiene i suoi dati
  senza cifratura: tienilo dove terresti i dati stessi.
- **Non ancora provati**: il `.deb` su Debian o Ubuntu; altre distribuzioni Linux; telefoni
  Android diversi da uno; versioni di Android sotto la 17 fuori dall'emulatore.

Per segnalare una vulnerabilità: [SECURITY.it.md](SECURITY.it.md).

## Costruirla dai sorgenti

Servono Node 22+, Rust e i [prerequisiti di Tauri](https://tauri.app/start/prerequisites/)
per il tuo sistema.

```bash
npm ci
npm run tauri dev

# Con un catalogo che sta in una cartella del computer (percorso assoluto):
PERSONAL_REGISTRY="<cartella del catalogo>" npm run tauri dev
```

Senza `PERSONAL_REGISTRY` l'app usa i repository elencati nelle Impostazioni
(`proprietario/repo`, oppure il percorso di una cartella): all'inizio c'è solo il catalogo
`WCala/personal-skills`, che puoi togliere o affiancare ad altri. In `PERSONAL_REGISTRY` puoi
indicarne più di uno separandoli con `;`. Come si scrive una skill e come si organizza un
catalogo: la guida nel [README di `WCala/personal-skills`](https://github.com/WCala/personal-skills/blob/main/README.it.md).

### Più repository

L'app somma le skill di tutti i repository in elenco. Se due repository pubblicano una
skill con lo stesso id, vale quella del repository che viene prima; una skill già usata
resta legata al repository da cui è arrivata. Per passare a un altro repository l'app
chiede conferma, perché la nuova skill potrà leggere i dati salvati dalla precedente.

Altri comandi:

| Comando | Cosa fa |
| --- | --- |
| `npm run dev` | Solo l'interfaccia nel browser, con un backend finto. Comodo per lavorare sulla grafica. Il catalogo è la prima cartella indicata in `PERSONAL_REGISTRY`; senza, è vuoto. |
| `npm run release:linux` | Crea i pacchetti `.deb` e `.rpm` per Linux (vedi «Costruire una versione»). |
| `npm run test:core` | Esegue i test del backend. |

### Android

Servono l'SDK Android con l'NDK (li installa Android Studio, oppure `sdkmanager` degli
strumenti a riga di comando: piattaforma e build-tools 37, NDK, platform-tools), un JDK,
le variabili `ANDROID_HOME`, `NDK_HOME` e `JAVA_HOME`, e i target Rust:

```bash
rustup target add aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android
npm run tauri android dev                # sul telefono collegato o sull'emulatore
npm run tauri android build -- --debug --apk --target x86_64   # un APK di prova per l'emulatore
npm run release:android                  # l'APK per tutte le architetture, firmato se c'è la chiave
```

Il progetto Android è in `src-tauri/gen/android` (lo ha creato `tauri android init`: non
serve rilanciarlo). Un telefono installa solo un APK firmato, e un aggiornamento solo se è
firmato con la stessa chiave della versione installata. La chiave non sta in questo
repository: per firmare, crea un file `src-tauri/gen/android/keystore.properties` (escluso
da git) che dice dove sta la tua:

```properties
keyAlias=<alias della chiave>
password=<password dell'archivio, uguale a quella della chiave>
storeFile=<percorso assoluto del file .jks>
```

Con il file, `--apk` produce `app-universal-release.apk` firmato; senza, produce
`app-universal-release-unsigned.apk`, che un telefono non installa. Una chiave si crea una
volta con `keytool -genkeypair -keystore <file>.jks -keyalg RSA -keysize 2048 -validity
10000 -alias <alias>`: chi la perde non può più pubblicare aggiornamenti per l'app già
installata, quindi va tenuta anche in un backup.

`keystore.properties` segue le regole dei file `.properties` di Java: una `\` inizia una
sequenza di escape, quindi va scritta `\\`. Ogni APK nuovo vuole anche una `version` più alta
in `src-tauri/tauri.conf.json`, da cui Android prende `versionCode`: un telefono non installa
un aggiornamento con un numero uguale o più basso.

L'app è stata provata su Android 17, nell'emulatore e su un telefono vero, e su Android 11
nell'emulatore: funzionano il catalogo, l'installazione e l'uso delle skill, le
Impostazioni, il Profilo e il backup dei dati.

### Costruire una versione

```bash
npm ci
npm run release:linux      # su Linux: .deb e .rpm in target/release/bundle/
npm run release:android    # l'APK universale in src-tauri/gen/android/app/build/outputs/apk/
```

Tutti e due i comandi costruiscono il codice Rust con `--locked`, quindi con esattamente i
crate di `Cargo.lock`. L'interfaccia si costruisce con i pacchetti di `node_modules`:
esattamente quelli di `package-lock.json` se li hai installati con `npm ci`. Android non ha un
lockfile: le librerie sono dichiarate con versioni fisse in `build.gradle.kts`, le versioni di
ciò da cui dipendono le sceglie Gradle, e lo scaricamento di Gradle si controlla con il suo
sha256. I comandi sostituiscono anche, in ciò che scrive il compilatore Rust, le cartelle
della macchina che costruisce (la cartella di questo repository, quella di Cargo, quella di
rustup e la cartella di build, se Cargo la mette altrove) con nomi neutri, così quei percorsi
non portano la tua cartella personale né il tuo nome utente. Altri strumenti possono scrivere
comunque un percorso: cerca la tua cartella personale in un pacchetto prima di condividerlo. Le
cartelle si leggono dalla macchina mentre costruisce (`CARGO_HOME` e `RUSTUP_HOME`, o i loro
valori predefiniti): non c'è nulla da configurare. I comandi si fermano se è impostata
`RUSTFLAGS` o `CARGO_ENCODED_RUSTFLAGS`, anche vuota, perché sostituirebbe le opzioni che lo
fanno. Le build di sviluppo tengono i percorsi veri, che rendono più leggibili gli errori.

I pacchetti per Linux funzionano solo su sistemi recenti almeno quanto quello che li
costruisce, per glibc e WebKitGTK.

## Com'è fatto

```
crates/core/           Logica senza Tauri, con i suoi test
  manifest.rs          Il manifest di una skill e le sue regole
  settings.rs          Le impostazioni dichiarate dalle skill e il controllo dei loro valori
  country.rs           Il paese dell'utente: dalla lingua del sistema, o scelto
  catalog.rs           L'unione di più repository in un solo catalogo
  registry.rs          Il catalogo: index.signed.json (o index.json) da GitHub, con ETag, o da una cartella
  signing.rs           La firma del catalogo: verifica, la chiave di ogni catalogo
  installer.rs         Download con verifica sha256 e sostituzione in un colpo solo
  store.rs             Archivio a documenti su SQLite, pronto per la sincronizzazione
  backup.rs            Il file di backup dei dati di una skill, controllato per intero in ingresso
  net.rs               Richieste di rete per le skill, solo verso gli host dichiarati
src-tauri/             L'app Tauri
  src/commands.rs      I comandi chiamati dall'interfaccia
  src/files.rs         Le finestre «Salva» e «Apri» del sistema, aperte solo dal backend
  src/protocol.rs      Protocollo skill:// che serve i file delle skill, con la loro CSP
  src/session.rs       Chiave di sessione che separa l'interfaccia dalle skill
src/                   Interfaccia (React)
  lib/bridge.ts        Il ponte tra il riquadro di una skill e il backend
  lib/mock.ts          Backend finto per l'anteprima nel browser
  avatar/              La mascotte 3D costruita in codice
public/__sdk__/sdk.js  L'SDK che le skill includono
src/licenses/          Le licenze di terzi mostrate in Impostazioni › «Licenze»
scripts/release-build.mjs  Le build di rilascio, senza i percorsi della macchina
```

## Come sono isolate le skill

Le skill sono codice scaricato, quindi l'app non si fida:

1. **Riquadro isolato.** Ogni skill gira in un `<iframe sandbox="allow-scripts allow-forms">`:
   ha un'origine tutta sua, non vede la pagina dell'app, non ha `localStorage` e non può
   cambiare pagina alla finestra.
2. **Niente rete diretta.** I file della skill arrivano con una Content-Security-Policy che
   blocca ogni connessione, tranne immagini e media dagli host del manifest (per ciò che
   non copre, vedi «Limiti noti»). La skill chiede all'app (`personal.net.fetch`) e il
   backend accetta solo https verso gli host elencati nel manifest, reindirizzamenti
   compresi. Anche per aprire una pagina nel browser la skill deve chiedere all'app
   (`personal.app.openExternal`): vale solo per gli stessi host, e ogni volta l'app ti
   chiede conferma mostrando l'indirizzo.
3. **Permessi dal manifest approvato.** All'installazione l'app salva il manifest del catalogo;
   i controlli si fanno su quello, non su ciò che la skill dichiara mentre gira.
4. **Chiave di sessione.** I comandi del backend che leggono o cambiano dati chiedono una
   chiave consegnata una sola volta alla pagina principale. Il motore web non sempre
   distingue le richieste di un riquadro da quelle della pagina (su Linux e sui sistemi
   Android meno recenti non lo fa), e questa chiave è ciò che tiene comunque fuori le skill.
5. **File verificati.** Ogni file scaricato deve corrispondere per dimensione e sha256 a
   `index.json`; altrimenti l'installazione si annulla e resta la versione precedente. Su
   Linux e Android quell'elenco si legge solo dopo aver controllato la firma del catalogo
   (`index.signed.json`, minisign): un elenco cambiato senza la chiave blocca il catalogo, e
   le skill già installate si aprono.
6. **Impostazioni disegnate dall'app.** Una skill dichiara le sue impostazioni nel manifest;
   nelle Impostazioni le voci le disegna l'app, come testo, senza eseguire codice della
   skill. Ogni valore è controllato dal backend sul manifest approvato, e una skill non può
   scrivere altrove ciò che l'app custodisce (le raccolte che iniziano con `_`). Gli elementi
   che una skill fornisce per un elenco di segni si controllano allo stesso modo e si
   mostrano come testo.

7. **Backup solo dall'app.** Esportare e importare i dati di una skill lo fa l'app, dal suo
   menu: una skill non può avviarlo, e il file lo scegli tu nella finestra del sistema. Il
   file esportato è in chiaro; quello importato viene controllato per intero prima di
   scrivere qualcosa, ed entra solo nei dati di quella skill.

8. **I siti in una vista a parte.** La pagina di un sito aperto da una skill non sta nel
   riquadro della skill né nella pagina dell'app: è una finestra separata (Linux) o una
   schermata in un processo suo (Android), con i suoi cookie e nulla dell'app dentro. Si apre
   solo dopo che hai toccato la skill, resta sul dominio del sito, e dà alla skill un solo
   indirizzo, senza i suoi parametri.

Chi tiene la chiave di un catalogo controlla comunque quali skill arrivano e con quali
permessi, e, con gli aggiornamenti automatici accesi, quando gira una versione nuova di una
skill installata (sempre dentro i permessi che hai già approvato); per un catalogo non
firmato, chi controlla il repository. Tieni la chiave fuori dal repository, proteggi anche il
repository (ramo `main` protetto, niente collaboratori di cui non ti fidi), e aggiungi
cataloghi di altri solo se ti fidi di chi li cura. Come si firma un catalogo: il README di
[personal-skills](https://github.com/WCala/personal-skills).

## Licenze di terzi

Personal contiene componenti open source: i crate Rust del backend, i pacchetti JavaScript
dell'interfaccia, le librerie di Android e due caratteri. Nomi, versioni, licenze e testi
delle licenze sono nell'app (Impostazioni › «Licenze»), in [`src/licenses/`](src/licenses/)
e, per ogni versione, in `personal-<versione>-third-party-licenses.txt`. I pacchetti per
Linux installano l'elenco anche in `/usr/share/doc/personal/` (`.deb`) e
`/usr/share/licenses/personal/` (`.rpm`).

## Contribuire

Le issue sono benvenute: errori, domande, idee. Le pull request di altri per ora non si
accettano, perché il progetto cambia ancora in fretta e lo rivede una persona sola: se hai
una correzione o un'idea, apri una issue e descrivila lì.

I problemi di sicurezza passano da una segnalazione privata, non da una issue: vedi
[SECURITY.it.md](SECURITY.it.md).

## Licenza

[Apache License 2.0](LICENSE). Copyright 2026 WCala.
