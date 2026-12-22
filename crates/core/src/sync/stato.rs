//! Lo stato dei dati di una skill su questo dispositivo (ADR 0005).
//!
//! Cinque fasi (completo, unione, ricezione, spento, sospesa) in una riga di `sync_ns`, e
//! una sola funzione che decide che cosa succede a ogni evento: `next(riga, evento, fatti)`,
//! con un `match` esaustivo su fase × evento (nessun `_ =>`). Le azioni che ne escono le
//! esegue `esegui`, nella transazione immediata di chi chiama, che ha riletto riga,
//! interruttore e conflitto.
//!
//! I dati di una generazione scelta altrove (una «Qui» fatta su un altro dispositivo)
//! arrivano in `sync_appoggio`, che non legge nessuno: i dati di qui restano interi finché
//! la ricezione non è finita, e alla fine si sostituiscono in una transazione sola.

use super::message::NsStato;
use super::policy::{Anello, Switch, Tipo};
use crate::error::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

/// La generazione di partenza: una skill su cui nessuno ha mai scelto nulla.
pub(crate) const GENESIS: &str = "00000000000000000000000000000000";
/// Al più tanti byte nell'appoggio di una skill (come un backup: una skill più grande non
/// si sostituirebbe comunque, perché il backup automatico non si farebbe)…
pub(crate) const APPOGGIO_MAX: u64 = crate::backup::MAX_BACKUP_BYTES;
/// …e in tutto.
pub(crate) const APPOGGIO_TOTALE: u64 = 100 * 1024 * 1024;
/// Un appoggio fermo da tanto si butta (i dati di qui sono interi comunque).
pub(crate) const APPOGGIO_FERMO_MS: u64 = 24 * 60 * 60 * 1000;
/// I backup automatici non riusciti di fila dopo i quali una ricezione si ferma.
pub(crate) const BACKUP_TENTATIVI: u32 = 3;
/// Un abbinato in `da` di un'unione che non si vede da tanto non la tiene aperta.
pub(crate) const ASSENTE_MS: u64 = 30 * 24 * 60 * 60 * 1000;

pub(crate) const TABLES: &str = "
CREATE TABLE IF NOT EXISTS sync_ns (
  ns TEXT PRIMARY KEY, dati TEXT, fase TEXT NOT NULL, sospesa INTEGER NOT NULL DEFAULT 0,
  verso TEXT, da TEXT NOT NULL DEFAULT '{}', dal_seq INTEGER, appoggio_dal INTEGER,
  nota TEXT, errore TEXT);
CREATE TABLE IF NOT EXISTS sync_appoggio (
  ns TEXT NOT NULL, collection TEXT NOT NULL, id TEXT NOT NULL,
  data TEXT NOT NULL, hlc TEXT NOT NULL, deleted INTEGER NOT NULL, peer TEXT NOT NULL,
  PRIMARY KEY (ns, collection, id));
CREATE TABLE IF NOT EXISTS sync_appoggio_m (
  ns TEXT NOT NULL, collection TEXT NOT NULL, id TEXT NOT NULL,
  PRIMARY KEY (ns, collection, id));
";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Fase {
    Completo,
    Unione,
    Ricezione,
    Spento,
    /// Non si salva come fase: è `Riga::sospesa` (il conflitto contiene la generazione in vigore).
    Sospesa,
}

impl Fase {
    pub(crate) fn nome(self) -> &'static str {
        match self {
            Fase::Completo => "completo",
            Fase::Unione => "unione",
            Fase::Ricezione => "ricezione",
            Fase::Spento => "spento",
            Fase::Sospesa => "sospesa",
        }
    }

    fn da_nome(s: &str) -> Option<Self> {
        Some(match s {
            "completo" => Fase::Completo,
            "unione" => Fase::Unione,
            "ricezione" => Fase::Ricezione,
            "spento" => Fase::Spento,
            _ => return None,
        })
    }
}

/// Una ricezione completa da fare da un abbinato: fin dove si è arrivati, e il suo numero
/// d'ordine all'inizio (dalla prima pagina), da cui ripartono poi le sue pagine normali.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Attesa {
    #[serde(default)]
    pub punto: Option<(String, String)>,
    #[serde(default)]
    pub inizio: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Riga {
    pub ns: String,
    /// La generazione a cui appartengono i dati di qui (`None`: nessun dato, o dati superati
    /// dopo una reinstallazione con la skill spenta).
    pub dati: Option<String>,
    /// Mai `Sospesa`: la sospensione è il campo sotto.
    pub fase: Fase,
    pub sospesa: bool,
    /// Ricezione: la generazione che si riceve.
    pub verso: Option<String>,
    /// Le ricezioni complete da fare, per chiave pubblica (esadecimale) dell'abbinato.
    pub da: BTreeMap<String, Attesa>,
    pub dal_seq: Option<i64>,
    pub appoggio_dal: Option<u64>,
    pub nota: Option<String>,
    pub errore: Option<String>,
}

impl Riga {
    /// La riga di una skill che non ne ha ancora una: completo sulla generazione di partenza.
    pub(crate) fn nuova(ns: &str) -> Self {
        Riga { ns: ns.to_string(), dati: Some(GENESIS.to_string()), fase: Fase::Completo, sospesa: false, verso: None, da: BTreeMap::new(), dal_seq: None, appoggio_dal: None, nota: None, errore: None }
    }

    /// La fase vista da fuori (con la sospensione).
    pub(crate) fn fase_vista(&self) -> Fase {
        if self.sospesa {
            Fase::Sospesa
        } else {
            self.fase
        }
    }

    /// Ciò che si annuncia nell'hello per questa skill.
    pub(crate) fn annuncio(&self) -> NsStato {
        NsStato { ns: self.ns.clone(), dati: self.dati.clone(), verso: self.verso.clone(), stato: self.fase_vista().nome().to_string() }
    }

    fn con(&self, fase: Fase) -> Self {
        Riga { fase, verso: None, da: BTreeMap::new(), dal_seq: None, appoggio_dal: None, errore: None, ..self.clone() }
    }
}

/// Un abbinato, per le decisioni su questa skill: dal suo ultimo hello.
#[derive(Debug, Clone)]
pub(crate) struct Abbinato {
    pub chiave: String,
    /// La stessa skill (id, versione, repository portabile) installata da lui.
    pub stessa_skill: bool,
    /// Ciò che il suo ultimo hello diceva di questa skill.
    pub stato: Option<NsStato>,
    pub visto: Option<i64>,
    pub revocato: bool,
    pub sospeso: bool,
}

impl Abbinato {
    pub(crate) fn attivo(&self) -> bool {
        !self.revocato && !self.sospeso
    }

    /// Ha per intero la generazione `g`: completo o unione su `g`.
    pub(crate) fn ha(&self, g: &str) -> bool {
        self.attivo() && self.stato.as_ref().is_some_and(|s| matches!(s.stato.as_str(), "completo" | "unione") && s.dati.as_deref() == Some(g))
    }
}

/// Ciò che serve per decidere e non sta nella riga.
pub(crate) struct Fatti<'a> {
    pub me: &'a str,
    /// L'interruttore in vigore (nessuno: mai scelto nulla).
    pub vigore: Option<&'a Switch>,
    /// L'insieme del conflitto di questa skill, se c'è.
    pub conflitto: &'a [String],
    pub abbinati: &'a [Abbinato],
    /// Ci sono documenti vivi di questa skill qui.
    pub ha_dati: bool,
    /// La generazione da usare se l'evento ne crea una.
    pub nuova: &'a str,
    pub ora: u64,
    /// L'ultimo numero d'ordine dell'archivio.
    pub seq: i64,
}

impl Fatti<'_> {
    fn condivisa(&self) -> BTreeMap<String, Attesa> {
        self.abbinati.iter().filter(|a| a.attivo() && a.stessa_skill).map(|a| (a.chiave.clone(), Attesa::default())).collect()
    }

    fn abbinato(&self, chiave: &str) -> Option<&Abbinato> {
        self.abbinati.iter().find(|a| a.chiave == chiave)
    }

    fn vigore_gen(&self) -> Option<&str> {
        self.vigore.map(|s| s.generazione.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scelta {
    /// `conferma`: l'utente ha confermato anche senza documenti qui (gli altri resteranno
    /// senza dati).
    Qui { conferma: bool },
    Unisci,
    Spegni,
}

/// Gli eventi 12, 18 e 19 non cambiano nulla (il punto si salva con ogni pagina, le scritture
/// restano nell'archivio, la riga sopravvive al riavvio): sono nel `match` perché la tabella
/// sia completa, e li provano i test.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum Evento<'a> {
    /// 1–3.
    Scelta(Scelta),
    /// 4–6: l'interruttore in vigore è cambiato (a fine turno); dentro si decide se i dati di
    /// qui sono superati o valgono.
    InVigore,
    /// 8: il conflitto contiene la generazione in vigore (a fine turno).
    Conflitto,
    /// 9: una pagina normale di questa skill da un abbinato (per chiave pubblica).
    Pagina { da: &'a str },
    /// 10. `partenza`: da dove comincia la pagina (il `dopo` chiesto nell'hello, poi la fine
    /// della pagina prima): deve essere il punto salvato, se no la pagina lascerebbe un buco.
    PaginaCompleta { da: &'a str, generazione: &'a str, partenza: Option<(String, String)>, dopo: Option<(String, String)>, inizio: Option<i64> },
    /// 11.
    Fine { da: &'a str, generazione: &'a str },
    /// 12.
    Interrotta { da: &'a str },
    /// 13.
    Hello { da: &'a str },
    /// 14.
    Rimosso { da: &'a str },
    /// 15.
    Elimina,
    /// 16.
    Disinstalla,
    /// 17.
    Installa,
    /// 18.
    Scrittura,
    /// 19.
    Riavvio,
    /// 20.
    BackupFallito,
    /// 21: un abbinato chiede questa skill per intero (lato di chi manda).
    Richiesta { da: &'a str, generazione: Option<&'a str> },
    /// 22.
    Tempo,
    /// 24: lo spazio dell'appoggio è finito mentre entrava una pagina.
    SpazioFinito,
    /// 23: l'hello di P mostra per la prima volta la stessa skill di qui (prima aveva un'altra
    /// versione o un altro repository, o non la aveva), dopo almeno una sessione con lui.
    DiventaUguale { da: &'a str },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Azione {
    /// Scrive una scelta nuova (`Fatti::nuova`) di questo tipo, con base la generazione in
    /// vigore; se la skill è sospesa, nella catena anche le teste dell'altro ramo.
    Interruttore(Tipo),
    ButtaAppoggio,
    /// All'ingresso in ricezione: le chiavi dei dati di qui (M), per decidere alla fine quali
    /// scritture fatte nel frattempo rimettere sopra.
    FotografaM,
    /// La fine di una ricezione da questo abbinato: backup, sostituzione, scritture filtrate,
    /// e le sue pagine normali da `inizio`.
    Sostituisci { da: String },
    CancellaRiga,
    Registro(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdetto {
    /// Entra nei dati di qui.
    Entra,
    /// Entra nell'appoggio.
    Appoggio,
    /// Non entra (non è un errore).
    Rifiuta,
    Manda,
    NonMandare,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rifiuto {
    /// «Qui» senza documenti qui e senza la conferma.
    Conferma,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Esito {
    /// La riga dopo (`None`: la riga si cancella).
    pub riga: Option<Riga>,
    pub azioni: Vec<Azione>,
    pub verdetto: Option<Verdetto>,
    pub rifiuto: Option<Rifiuto>,
}

impl Esito {
    fn uguale(r: &Riga) -> Self {
        Esito { riga: Some(r.clone()), azioni: vec![], verdetto: None, rifiuto: None }
    }

    fn con(riga: Riga, azioni: Vec<Azione>) -> Self {
        Esito { riga: Some(riga), azioni, verdetto: None, rifiuto: None }
    }

    fn verdetto(r: &Riga, v: Verdetto) -> Self {
        Esito { verdetto: Some(v), ..Esito::uguale(r) }
    }
}

/// Se i dati della generazione `dati` sono superati dalla generazione in vigore `n`: dopo di
/// loro, nella catena di `n`, c'è una scelta «Qui» non annullata (o `dati` non c'è: oltre le
/// 8 scelte, per prudenza superati). Senza dati: superati.
pub(crate) fn superati(dati: Option<&str>, n: &Switch) -> bool {
    let Some(d) = dati else { return true };
    if d == n.generazione {
        return false;
    }
    let after = match n.catena.iter().position(|a| a.generazione == d) {
        Some(p) => p + 1,
        None if n.catena.first().is_some_and(|a| a.base.as_deref() == Some(d)) => 0,
        None => return true,
    };
    n.catena[after..].iter().any(|a| a.tipo == Tipo::Qui && !annullata(&a.generazione, n))
}

fn annullata(g: &str, n: &Switch) -> bool {
    n.catena.iter().any(|b| b.tipo == Tipo::Annulla && b.base.as_deref() == Some(g))
}

/// Se i dati delle generazioni `a` e `b` sono della stessa linea (in vigore `n`): uguali, o
/// tra le due, nella catena, nessuna «Qui» non annullata. Senza un interruttore (mai scelto
/// nulla) tutto è della stessa linea.
pub(crate) fn stessa_linea(a: Option<&str>, b: Option<&str>, n: Option<&Switch>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return false };
    if a == b {
        return true;
    }
    let Some(n) = n else { return a == GENESIS && b == GENESIS };
    let pos = |g: &str| -> Option<usize> {
        match n.catena.iter().position(|x| x.generazione == g) {
            Some(p) => Some(p + 1),
            None if n.catena.first().is_some_and(|x| x.base.as_deref() == Some(g)) => Some(0),
            None => None,
        }
    };
    let (Some(pa), Some(pb)) = (pos(a), pos(b)) else { return false };
    let (lo, hi) = (pa.min(pb), pa.max(pb));
    // Le scelte fatte dopo la più vecchia, fino alla più nuova compresa (gli anelli sono
    // numerati da 1: la posizione 0 è la base del primo).
    !n.catena[lo..hi].iter().any(|x| x.tipo == Tipo::Qui && !annullata(&x.generazione, n))
}

/// L'ingresso in ricezione verso `verso`, dai dati `dati`.
fn ricezione(r: &Riga, dati: Option<String>, verso: &str, f: &Fatti) -> Riga {
    Riga {
        dati,
        fase: Fase::Ricezione,
        sospesa: false,
        verso: Some(verso.to_string()),
        da: f.condivisa(),
        // Da una ricezione a un'altra (N → N'): le scritture fatte qui contano dall'inizio
        // della prima, e M resta quella fotografata allora.
        dal_seq: if r.fase == Fase::Ricezione { r.dal_seq } else { Some(f.seq) },
        appoggio_dal: Some(f.ora),
        nota: None,
        errore: None,
        ..r.clone()
    }
}

/// L'unione su `g` (con tutti gli abbinati che hanno la stessa skill; nessuno: completo).
fn unione(r: &Riga, g: &str, f: &Fatti) -> Riga {
    // Tutti gli abbinati attivi, anche quelli che all'ultimo hello avevano un'altra versione o
    // un altro repository: la skill può essere cambiata anche da loro (una reinstallazione sui
    // due lati). Chi al suo hello non ha la stessa skill esce da `da` (evento 13).
    let da: BTreeMap<String, Attesa> = f.abbinati.iter().filter(|a| a.attivo()).map(|a| (a.chiave.clone(), Attesa::default())).collect();
    let fase = if da.is_empty() { Fase::Completo } else { Fase::Unione };
    Riga { dati: Some(g.to_string()), fase, sospesa: false, verso: None, da, dal_seq: None, appoggio_dal: None, nota: None, errore: None, ..r.clone() }
}

/// Dopo che un abbinato esce da `da` di un'unione: vuoto → completo.
fn fuori_da(r: &Riga, chiave: &str) -> Riga {
    let mut n = r.clone();
    n.da.remove(chiave);
    if n.fase == Fase::Unione && n.da.is_empty() {
        n.fase = Fase::Completo;
    }
    n
}

/// L'interruttore in vigore è cambiato: i dati di qui sono superati (ricezione) o valgono
/// (unione o spento). `buttare`: c'era un appoggio da buttare.
fn in_vigore(r: &Riga, f: &Fatti, buttare: bool) -> Esito {
    let Some(n) = f.vigore else { return Esito::uguale(r) };
    let target = n.generazione.as_str();
    let gia = match r.fase {
        Fase::Ricezione => r.verso.as_deref() == Some(target),
        _ => r.dati.as_deref() == Some(target),
    };
    if gia {
        return Esito::uguale(r);
    }
    let mut azioni = if buttare { vec![Azione::ButtaAppoggio] } else { vec![] };
    let superati = superati(r.dati.as_deref(), n);
    let mut riga = if !n.attiva {
        // Spenta: ognuno tiene la sua copia, e nessuno manda (evento 21). Dati superati
        // restano segnati (`dati` = NULL), come dopo una reinstallazione da spenta (evento 17):
        // alla riaccensione con «Unisci» si riceve da capo.
        Riga { dati: if superati { None } else { Some(target.to_string()) }, ..r.con(Fase::Spento) }
    } else if superati {
        if r.fase != Fase::Ricezione {
            azioni.push(Azione::FotografaM);
        }
        ricezione(r, r.dati.clone(), target, f)
    } else {
        unione(r, target, f)
    };
    riga.sospesa = false;
    if n.catena.last().is_some_and(|a| a.tipo == Tipo::Annulla) && r.fase == Fase::Ricezione {
        // La scelta che si stava ricevendo è stata annullata (la sorgente ha eliminato i dati).
        riga.nota = Some("annullata".into());
    }
    Esito::con(riga, azioni)
}

/// Una scelta fatta qui. `fase`: quella di partenza (sotto la sospensione, se c'è).
fn scelta(r: &Riga, s: Scelta, f: &Fatti) -> Esito {
    let nuova = f.nuova.to_string();
    let mut azioni = if r.fase == Fase::Ricezione { vec![Azione::ButtaAppoggio] } else { vec![] };
    let riga = match s {
        Scelta::Qui { conferma } => {
            if !f.ha_dati && !conferma {
                return Esito { rifiuto: Some(Rifiuto::Conferma), ..Esito::uguale(r) };
            }
            azioni.push(Azione::Interruttore(Tipo::Qui));
            Riga { dati: Some(nuova), sospesa: false, nota: None, ..r.con(Fase::Completo) }
        }
        Scelta::Unisci => {
            azioni.push(Azione::Interruttore(Tipo::Unisci));
            // Dati superati (reinstallati con la skill spenta): prima si riceve da chi è in
            // unione, per non riproporre documenti tolti altrove.
            if r.fase == Fase::Spento && r.dati.is_none() && f.ha_dati {
                azioni.push(Azione::FotografaM);
                ricezione(r, None, &nuova, f)
            } else {
                unione(r, &nuova, f)
            }
        }
        Scelta::Spegni => {
            azioni.push(Azione::Interruttore(Tipo::Spegni));
            // Se i dati erano superati (ricezione, reinstallazione) lo restano anche da spenta
            // (`dati` = NULL, come in `in_vigore`): alla riaccensione con «Unisci» si riceve da capo.
            let dati = match r.fase {
                Fase::Ricezione => None,
                Fase::Spento if r.dati.is_none() => None,
                _ => Some(nuova),
            };
            Riga { dati, sospesa: false, nota: None, ..r.con(Fase::Spento) }
        }
    };
    Esito::con(riga, azioni)
}

/// Che cosa succede alla skill di `r` con l'evento `e`.
pub(crate) fn next(r: &Riga, e: &Evento<'_>, f: &Fatti<'_>) -> Esito {
    use Fase::{Completo, Ricezione, Sospesa, Spento, Unione};
    match (r.fase_vista(), e) {
        // 1–3: una scelta fatta qui; da sospesa la chiude (le teste dell'altro ramo vanno nella
        // catena: lo fa l'azione, che vede `sospesa`).
        (Completo | Unione | Ricezione | Spento | Sospesa, Evento::Scelta(s)) => scelta(r, *s, f),

        // 4–6.
        (Completo | Unione | Spento, Evento::InVigore) => in_vigore(r, f, false),
        (Ricezione, Evento::InVigore) => in_vigore(r, f, true),
        (Sospesa, Evento::InVigore) => {
            // Chiusa se la generazione in vigore non è più nel conflitto.
            match f.vigore_gen() {
                Some(g) if !f.conflitto.iter().any(|c| c == g) => {
                    let sotto = Riga { sospesa: false, ..r.clone() };
                    in_vigore(&sotto, f, sotto.fase == Ricezione)
                }
                _ => Esito::uguale(r),
            }
        }

        // 8.
        (Completo | Unione | Spento, Evento::Conflitto) => Esito::con(Riga { sospesa: true, ..r.clone() }, vec![Azione::Registro("conflitto")]),
        (Ricezione, Evento::Conflitto) => {
            let riga = Riga { sospesa: true, da: r.da.keys().map(|k| (k.clone(), Attesa::default())).collect(), appoggio_dal: None, ..r.clone() };
            Esito::con(riga, vec![Azione::ButtaAppoggio, Azione::Registro("conflitto")])
        }
        (Sospesa, Evento::Conflitto) => Esito::uguale(r),

        // 9.
        (Completo | Unione, Evento::Pagina { da }) => {
            let linea = f.abbinato(da).and_then(|a| a.stato.as_ref().filter(|s| matches!(s.stato.as_str(), "completo" | "unione")).map(|s| s.dati.clone()));
            let ok = linea.is_some_and(|d| stessa_linea(d.as_deref(), r.dati.as_deref(), f.vigore));
            Esito::verdetto(r, if ok { Verdetto::Entra } else { Verdetto::Rifiuta })
        }
        (Ricezione, Evento::Pagina { da }) => {
            let ok = r.verso.as_deref().is_some_and(|n| f.abbinato(da).is_some_and(|a| a.ha(n)));
            Esito::verdetto(r, if ok { Verdetto::Appoggio } else { Verdetto::Rifiuta })
        }
        (Spento | Sospesa, Evento::Pagina { .. }) => Esito::verdetto(r, Verdetto::Rifiuta),

        // 10.
        (Completo | Spento | Sospesa, Evento::PaginaCompleta { .. }) => Esito::verdetto(r, Verdetto::Rifiuta),
        (Unione, Evento::PaginaCompleta { da, generazione, partenza, dopo, inizio }) => {
            if !r.da.contains_key(*da) || !stessa_linea(Some(generazione), r.dati.as_deref(), f.vigore) || r.da.get(*da).and_then(|a| a.punto.as_ref()) != partenza.as_ref() {
                return Esito::verdetto(r, Verdetto::Rifiuta);
            }
            let mut riga = r.clone();
            let a = riga.da.entry(da.to_string()).or_default();
            a.punto = dopo.clone();
            a.inizio = a.inizio.or(*inizio);
            Esito { verdetto: Some(Verdetto::Entra), ..Esito::con(riga, vec![]) }
        }
        (Ricezione, Evento::PaginaCompleta { da, generazione, partenza, dopo, inizio }) => {
            let ok = r.verso.as_deref() == Some(generazione)
                && f.abbinato(da).is_some_and(|a| a.ha(generazione))
                && r.da.get(*da).and_then(|a| a.punto.as_ref()) == partenza.as_ref();
            if !ok {
                return Esito::verdetto(r, Verdetto::Rifiuta);
            }
            let mut riga = r.clone();
            // Ricominciata da capo dopo che lo spazio era finito: si riprova.
            if partenza.is_none() && riga.errore.as_deref() == Some("spazio") {
                riga.errore = None;
            }
            let a = riga.da.entry(da.to_string()).or_default();
            a.punto = dopo.clone();
            a.inizio = a.inizio.or(*inizio);
            riga.appoggio_dal = Some(f.ora);
            Esito { verdetto: Some(Verdetto::Appoggio), ..Esito::con(riga, vec![]) }
        }

        // 11.
        (Completo | Spento | Sospesa, Evento::Fine { .. }) => Esito::verdetto(r, Verdetto::Rifiuta),
        (Unione, Evento::Fine { da, generazione }) => {
            if !r.da.contains_key(*da) || !stessa_linea(Some(generazione), r.dati.as_deref(), f.vigore) {
                return Esito::verdetto(r, Verdetto::Rifiuta);
            }
            Esito { verdetto: Some(Verdetto::Entra), ..Esito::con(fuori_da(r, da), vec![]) }
        }
        (Ricezione, Evento::Fine { da, generazione }) => {
            // Con lo spazio finito l'appoggio ha dei buchi: non sostituisce nulla.
            if r.verso.as_deref() != Some(generazione) || r.errore.as_deref() == Some("spazio") {
                return Esito::verdetto(r, Verdetto::Rifiuta);
            }
            let mut riga = Riga { dati: r.verso.clone(), nota: None, ..r.con(Completo) };
            // Verso un «Unisci» (o un annullamento): i dati di chi l'ha mandata sono la sua parte,
            // non l'unione di tutti. Si uniscono poi quelli degli altri abbinati, che altrimenti
            // non arriverebbero più.
            if f.vigore.is_some_and(|s| s.generazione == *generazione && matches!(s.tipo(), Tipo::Unisci | Tipo::Annulla)) {
                riga = fuori_da(&unione(&riga, generazione, f), da);
            }
            Esito { verdetto: Some(Verdetto::Entra), ..Esito::con(riga, vec![Azione::Sostituisci { da: da.to_string() }]) }
        }

        // 12: il punto è già salvato con l'ultima pagina; l'appoggio resta (al più 24 h).
        (Completo | Unione | Ricezione | Spento | Sospesa, Evento::Interrotta { .. }) => Esito::uguale(r),

        // 13.
        (Unione, Evento::Hello { da }) => match f.abbinato(da) {
            Some(a) if a.attivo() && a.stessa_skill => Esito::uguale(r),
            _ if r.da.contains_key(*da) => Esito::con(fuori_da(r, da), vec![]),
            _ => Esito::uguale(r),
        },
        // In ricezione: chi ora ha N (abbinato dopo, o aggiornato alla stessa skill) entra in `da`.
        (Ricezione, Evento::Hello { da }) => match (f.abbinato(da), r.verso.as_deref()) {
            (Some(a), Some(n)) if a.attivo() && a.stessa_skill && a.ha(n) && !r.da.contains_key(*da) => {
                let mut riga = r.clone();
                riga.da.insert(da.to_string(), Attesa::default());
                Esito::con(riga, vec![])
            }
            _ => Esito::uguale(r),
        },
        (Completo | Spento | Sospesa, Evento::Hello { .. }) => Esito::uguale(r),

        // 24: l'appoggio avrebbe dei buchi. Si butta, i punti ripartono da capo, e la fine non
        // sostituisce finché una ricezione ricominciata da capo non entra per intero (eventi 10 e 11).
        (Ricezione, Evento::SpazioFinito) => {
            let riga = Riga { errore: Some("spazio".into()), da: r.da.keys().map(|k| (k.clone(), Attesa::default())).collect(), appoggio_dal: Some(f.ora), ..r.clone() };
            Esito { verdetto: Some(Verdetto::Rifiuta), ..Esito::con(riga, vec![Azione::ButtaAppoggio]) }
        }
        (Completo | Unione | Spento | Sospesa, Evento::SpazioFinito) => Esito::uguale(r),

        // 23: ciò che P ha scritto mentre la skill era diversa non è passato (il cursore delle
        // sue pagine normali è andato oltre): se P è sulla stessa linea, un'unione con lui.
        (Completo | Unione, Evento::DiventaUguale { da }) => match (f.abbinato(da), r.dati.as_deref()) {
            (Some(a), Some(d)) if a.stessa_skill && a.ha(d) && !r.da.contains_key(*da) => {
                let mut riga = r.clone();
                riga.fase = Unione;
                riga.da.insert(da.to_string(), Attesa::default());
                Esito::con(riga, vec![])
            }
            _ => Esito::uguale(r),
        },
        // In ricezione chi ha N entra in `da` con l'hello (evento 13); spenta o sospesa nulla passa.
        (Ricezione | Spento | Sospesa, Evento::DiventaUguale { .. }) => Esito::uguale(r),

        // 14.
        (Unione, Evento::Rimosso { da }) => Esito::con(fuori_da(r, da), vec![]),
        (Ricezione, Evento::Rimosso { da }) => {
            // Ciò che ha mandato lui nell'appoggio non si tiene: si riparte da un altro.
            let mandava = r.da.get(*da).is_some_and(|a| a.punto.is_some() || a.inizio.is_some());
            let mut riga = r.clone();
            riga.da.remove(*da);
            if mandava {
                riga.da = riga.da.keys().map(|k| (k.clone(), Attesa::default())).collect();
                riga.appoggio_dal = Some(f.ora);
                return Esito::con(riga, vec![Azione::ButtaAppoggio]);
            }
            Esito::con(riga, vec![])
        }
        (Completo | Spento | Sospesa, Evento::Rimosso { .. }) => Esito::uguale(r),

        // 15.
        (Completo | Unione, Evento::Elimina) => {
            let sorgente = f.vigore.is_some_and(|s| s.catena.last().is_some_and(|a| a.tipo == Tipo::Qui) && s.sorgente.as_deref() == Some(f.me));
            let altri = r.dati.as_deref().is_some_and(|d| f.abbinati.iter().any(|a| a.ha(d)));
            if sorgente && !altri {
                // Questo dispositivo era la sorgente, e nessun altro ha i suoi dati: la scelta si
                // annulla, e si uniscono i dati di tutti.
                let riga = unione(&Riga { dati: None, ..r.clone() }, f.nuova, f);
                return Esito::con(riga, vec![Azione::Interruttore(Tipo::Annulla), Azione::Registro("scelta_annullata")]);
            }
            Esito { riga: None, azioni: vec![Azione::CancellaRiga], verdetto: None, rifiuto: None }
        }
        (Ricezione, Evento::Elimina) => Esito { riga: None, azioni: vec![Azione::ButtaAppoggio, Azione::CancellaRiga], verdetto: None, rifiuto: None },
        (Spento | Sospesa, Evento::Elimina) => Esito::con(Riga { dati: None, ..r.clone() }, vec![]),

        // 16: la skill non c'è più qui; la riga resta ferma (non si annuncia, nulla entra o esce).
        (Ricezione, Evento::Disinstalla) => {
            let riga = Riga { da: r.da.keys().map(|k| (k.clone(), Attesa::default())).collect(), appoggio_dal: None, ..r.clone() };
            Esito::con(riga, vec![Azione::ButtaAppoggio])
        }
        (Completo | Unione | Spento | Sospesa, Evento::Disinstalla) => Esito::uguale(r),

        // 17.
        (Completo | Unione | Ricezione, Evento::Installa) => match f.vigore {
            // Mai scelto nulla: si unisce ciò che hanno tutti.
            None => Esito::con(unione(r, GENESIS, f), vec![]),
            // Si riceve da capo (niente documenti risorti); con i dati di prima, fotografati.
            Some(n) => {
                // I dati di qui sono già quelli in vigore e nessun altro abbinato attivo li ha
                // (la sorgente che reinstalla, un dispositivo solo): non c'è da chi riceverli.
                let nessuno = !f.abbinati.iter().any(|a| a.attivo() && a.stessa_skill && a.ha(&n.generazione));
                if r.fase != Ricezione && f.ha_dati && r.dati.as_deref() == Some(n.generazione.as_str()) && nessuno {
                    return Esito::uguale(r);
                }
                let dati = if f.ha_dati { r.dati.clone() } else { None };
                // Da una ricezione, M resta quella fotografata all'inizio.
                let azioni = if r.fase == Ricezione { vec![Azione::ButtaAppoggio] } else { vec![Azione::FotografaM] };
                Esito::con(ricezione(r, dati, &n.generazione, f), azioni)
            }
        },
        (Spento, Evento::Installa) => Esito::con(Riga { dati: if f.ha_dati { None } else { r.dati.clone() }, ..r.clone() }, vec![]),
        (Sospesa, Evento::Installa) => Esito::uguale(r),

        // 18–19.
        (Completo | Unione | Ricezione | Spento | Sospesa, Evento::Scrittura | Evento::Riavvio) => Esito::uguale(r),

        // 20.
        // Al terzo backup non riuscito di fila (dati oltre il tetto, disco pieno) la ricezione si
        // ferma: l'appoggio non resta occupato e non si chiede più nulla finché non si sceglie di
        // nuovo (o arriva un'altra generazione, o si reinstalla).
        (Ricezione, Evento::BackupFallito) => {
            let n = r.errore.as_deref().and_then(|e| e.strip_prefix("backup:")).and_then(|n| n.parse::<u32>().ok()).unwrap_or(0) + 1;
            if n >= BACKUP_TENTATIVI {
                let riga = Riga { errore: Some("backup_fermo".into()), da: r.da.keys().map(|k| (k.clone(), Attesa::default())).collect(), ..r.clone() };
                return Esito::con(riga, vec![Azione::ButtaAppoggio, Azione::Registro("backup_non_riuscito"), Azione::Registro("ricezione_fermata")]);
            }
            Esito::con(Riga { errore: Some(format!("backup:{n}")), ..r.clone() }, vec![Azione::Registro("backup_non_riuscito")])
        }
        (Completo | Unione | Spento | Sospesa, Evento::BackupFallito) => Esito::uguale(r),

        // 21.
        (Completo | Unione, Evento::Richiesta { generazione, .. }) => {
            let ok = generazione.is_none_or(|g| stessa_linea(Some(g), r.dati.as_deref(), f.vigore));
            Esito::verdetto(r, if ok { Verdetto::Manda } else { Verdetto::NonMandare })
        }
        (Ricezione | Spento | Sospesa, Evento::Richiesta { .. }) => Esito::verdetto(r, Verdetto::NonMandare),

        // 22.
        (Ricezione, Evento::Tempo) => {
            if r.appoggio_dal.is_some_and(|t| f.ora.saturating_sub(t) >= APPOGGIO_FERMO_MS) {
                let riga = Riga { da: r.da.keys().map(|k| (k.clone(), Attesa::default())).collect(), appoggio_dal: Some(f.ora), ..r.clone() };
                return Esito::con(riga, vec![Azione::ButtaAppoggio, Azione::Registro("ricezione_ripresa_da_capo")]);
            }
            Esito::uguale(r)
        }
        (Unione, Evento::Tempo) => {
            let assenti: Vec<String> = r
                .da
                .keys()
                .filter(|k| f.abbinato(k).is_none_or(|a| !a.attivo() || a.visto.is_some_and(|v| f.ora.saturating_sub(v.max(0) as u64) >= ASSENTE_MS)))
                .cloned()
                .collect();
            if assenti.is_empty() {
                return Esito::uguale(r);
            }
            let riga = assenti.iter().fold(r.clone(), |acc, k| fuori_da(&acc, k));
            Esito::con(riga, vec![Azione::Registro("unione_senza_assenti")])
        }
        (Completo | Spento | Sospesa, Evento::Tempo) => Esito::uguale(r),
    }
}

// ---- La riga nell'archivio --------------------------------------------------------------

pub(crate) fn carica(conn: &Connection, ns: &str) -> Result<Option<Riga>> {
    let row = conn
        .query_row(
            "SELECT dati, fase, sospesa, verso, da, dal_seq, appoggio_dal, nota, errore FROM sync_ns WHERE ns = ?1",
            [ns],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, bool>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                    r.get::<_, Option<i64>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                ))
            },
        )
        .optional()?;
    Ok(row.and_then(|(dati, fase, sospesa, verso, da, dal_seq, appoggio_dal, nota, errore)| {
        Some(Riga {
            ns: ns.to_string(),
            dati,
            fase: Fase::da_nome(&fase)?,
            sospesa,
            verso,
            da: serde_json::from_str(&da).unwrap_or_default(),
            dal_seq,
            appoggio_dal: appoggio_dal.map(|t| t.max(0) as u64),
            nota,
            errore,
        })
    }))
}

pub(crate) fn salva(conn: &Connection, r: &Riga) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO sync_ns (ns, dati, fase, sospesa, verso, da, dal_seq, appoggio_dal, nota, errore)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![r.ns, r.dati, r.fase.nome(), r.sospesa, r.verso, serde_json::to_string(&r.da)?, r.dal_seq, r.appoggio_dal.map(|t| t as i64), r.nota, r.errore],
    )?;
    Ok(())
}

/// Le righe di tutte le skill.
pub(crate) fn righe(conn: &Connection) -> Result<Vec<Riga>> {
    let mut stmt = conn.prepare("SELECT ns FROM sync_ns ORDER BY ns")?;
    let ns: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    ns.iter().filter_map(|n| carica(conn, n).transpose()).collect::<Result<_>>()
}

/// Butta ciò che è arrivato. La fotografia di M resta finché si è in ricezione (la toglie
/// `data::passo` quando la riga esce dalla ricezione): serve alla fine per decidere quali
/// scritture fatte qui si rimettono sopra.
pub(crate) fn butta_appoggio(conn: &Connection, ns: &str) -> Result<()> {
    // Le pagine normali finite qui dentro (da chi ha N) non torneranno da sole: il cursore di
    // chi le ha mandate è già oltre. Le sue pagine normali ripartono da capo (si applica a fine
    // sessione, o all'inizio della prossima: `session::riavvolgi`).
    conn.execute(
        "UPDATE sync_peers SET riprendi = 0 WHERE device_id IN (SELECT DISTINCT peer FROM sync_appoggio WHERE ns = ?1)",
        [ns],
    )?;
    conn.execute("DELETE FROM sync_appoggio WHERE ns = ?1", [ns])?;
    Ok(())
}

/// Quanti documenti e quanti byte ci sono nell'appoggio (di `ns`, o di tutti).
pub(crate) fn peso_appoggio(conn: &Connection, ns: Option<&str>) -> Result<(i64, i64)> {
    Ok(conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(LENGTH(CAST(data AS BLOB))), 0) FROM sync_appoggio WHERE ?1 IS NULL OR ns = ?1",
        [ns],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Un documento nell'appoggio: vince l'HLC più recente (le pagine di più abbinati che hanno
/// la stessa generazione si possono incrociare). `Err` se il tetto è pieno.
pub(crate) fn in_appoggio(conn: &Connection, it: &super::message::Item, text: &str, peer: &str, pesi: &mut Pesi) -> Result<std::result::Result<bool, ()>> {
    let current: Option<(String, i64)> = conn
        .query_row("SELECT hlc, LENGTH(CAST(data AS BLOB)) FROM sync_appoggio WHERE ns = ?1 AND collection = ?2 AND id = ?3", params![it.ns, it.collection, it.id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    if current.as_ref().is_some_and(|(c, _)| c.as_str() >= it.hlc.as_str()) {
        return Ok(Ok(false));
    }
    // Il documento che si sostituisce non conta più.
    let vecchio = current.map_or(0, |(_, n)| n);
    let tutti = match pesi.tutti {
        Some(t) => t,
        None => *pesi.tutti.insert(peso_appoggio(conn, None)?.1),
    };
    let mio = match pesi.per_ns.get(&it.ns) {
        Some(m) => *m,
        None => *pesi.per_ns.entry(it.ns.clone()).or_insert(peso_appoggio(conn, Some(&it.ns))?.1),
    };
    let delta = text.len() as i64 - vecchio;
    if (mio + delta) as u64 > APPOGGIO_MAX || (tutti + delta) as u64 > APPOGGIO_TOTALE {
        return Ok(Err(()));
    }
    conn.execute(
        "INSERT OR REPLACE INTO sync_appoggio (ns, collection, id, data, hlc, deleted, peer) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![it.ns, it.collection, it.id, text, it.hlc, it.data.is_none(), peer],
    )?;
    pesi.tutti = Some(tutti + delta);
    pesi.per_ns.insert(it.ns.clone(), mio + delta);
    Ok(Ok(true))
}

/// I byte nell'appoggio, letti una volta per pagina e poi tenuti aggiornati (non una somma su
/// tutto l'appoggio per ogni documento).
#[derive(Debug, Default)]
pub(crate) struct Pesi {
    tutti: Option<i64>,
    per_ns: std::collections::HashMap<String, i64>,
}

/// All'ingresso in ricezione: le chiavi dei dati di qui (vivi).
pub(crate) fn fotografa_m(conn: &Connection, ns: &str) -> Result<()> {
    conn.execute("DELETE FROM sync_appoggio_m WHERE ns = ?1", [ns])?;
    conn.execute("INSERT INTO sync_appoggio_m (ns, collection, id) SELECT ns, collection, id FROM docs WHERE ns = ?1 AND deleted = 0", [ns])?;
    Ok(())
}

/// Com'è andata la fine di una ricezione.
#[derive(Debug, Default)]
pub(crate) struct Sostituzione {
    /// Le scritture fatte qui durante la ricezione su documenti che N aveva tolto: scartate.
    pub scartate: usize,
    pub rimesse: usize,
}

/// La fine di una ricezione (nella transazione di chi chiama): i dati di qui lasciano il posto
/// all'appoggio; sopra, le scritture fatte qui dopo `dal_seq` su documenti che sono in N o
/// che non c'erano né in M né in N, con un HLC nuovo. Il backup lo ha già fatto chi chiama.
pub(crate) fn sostituisci(conn: &Connection, store: &crate::store::Store, r: &Riga) -> Result<Sostituzione> {
    let ns = r.ns.as_str();
    let dal = r.dal_seq.unwrap_or(i64::MAX);
    // Le scritture rimesse sopra prendono un HLC più alto di ogni documento di N: l'orologio
    // vede l'appoggio prima (anche quello arrivato in sessioni di prima, o prima di un riavvio).
    let massimo: Option<String> = conn.query_row("SELECT MAX(hlc) FROM sync_appoggio WHERE ns = ?1", [ns], |x| x.get(0))?;
    if let Some(h) = massimo {
        store.observe(&h);
    }
    // Le scritture di qui durante la ricezione.
    let locali: Vec<(String, String, String, bool)> = {
        let mut stmt = conn.prepare("SELECT collection, id, data, deleted FROM docs WHERE ns = ?1 AND origin = '' AND seq > ?2")?;
        let rows = stmt.query_map(params![ns, dal], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let in_m: HashSet<(String, String)> = {
        let mut stmt = conn.prepare("SELECT collection, id FROM sync_appoggio_m WHERE ns = ?1")?;
        let rows = stmt.query_map([ns], |x| Ok((x.get(0)?, x.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let in_n: HashSet<(String, String)> = {
        let mut stmt = conn.prepare("SELECT collection, id FROM sync_appoggio WHERE ns = ?1 AND deleted = 0")?;
        let rows = stmt.query_map([ns], |x| Ok((x.get(0)?, x.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    crate::store::drop_ns(conn, ns)?;
    {
        let mut stmt = conn.prepare("SELECT collection, id, data, hlc, deleted, peer FROM sync_appoggio WHERE ns = ?1 ORDER BY collection, id")?;
        let rows: Vec<(String, String, String, String, bool, String)> =
            stmt.query_map([ns], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?, x.get(4)?, x.get(5)?)))?.collect::<rusqlite::Result<_>>()?;
        for (c, i, d, h, del, p) in rows {
            crate::store::upsert(conn, ns, &c, &i, &d, &h, del, &p)?;
        }
    }
    let mut out = Sostituzione::default();
    for (c, i, d, del) in locali {
        let key = (c.clone(), i.clone());
        if in_n.contains(&key) || !in_m.contains(&key) {
            crate::store::upsert(conn, ns, &c, &i, &d, &store.tick(), del, "")?;
            out.rimesse += 1;
        } else {
            out.scartate += 1;
        }
    }
    // Consumato, non buttato: nessun cursore da riavvolgere.
    conn.execute("DELETE FROM sync_appoggio WHERE ns = ?1", [ns])?;
    Ok(out)
}

/// Converte una volta le tabelle di prima (`sync_generation`, `sync_full`, `sync_conflict`
/// locale), se ci sono: nessuna versione pubblicata le ha avute, ma gli archivi delle prove sì.
pub(crate) fn migra(conn: &Connection) -> Result<()> {
    conn.execute_batch(TABLES)?;
    let old: bool = conn.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sync_generation')", [], |r| r.get(0))?;
    if old {
        let rows: Vec<(String, String, bool)> = {
            let mut stmt = conn.prepare("SELECT ns, generation, complete FROM sync_generation")?;
            let r = stmt.query_map([], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)))?;
            r.collect::<rusqlite::Result<_>>()?
        };
        for (ns, g, complete) in rows {
            let mut riga = Riga::nuova(&ns);
            if complete {
                riga.dati = Some(g);
            } else {
                riga.dati = None;
                riga.fase = Fase::Ricezione;
                riga.verso = Some(g);
            }
            salva(conn, &riga)?;
        }
        conn.execute_batch("DROP TABLE IF EXISTS sync_generation; DROP TABLE IF EXISTS sync_full; DROP TABLE IF EXISTS sync_conflict;")?;
    }
    Ok(())
}

/// Gli anelli della catena di una scelta nuova: quella in vigore, più (chiudendo un
/// conflitto) le teste dell'altro ramo come anelli neutri, più la scelta.
pub(crate) fn catena_nuova(vigore: Option<&Switch>, conflitto: &[String], sospesa: bool, nuova: &str, tipo: Tipo, me: &str) -> Vec<Anello> {
    let mut catena: Vec<Anello> = vigore.map(|s| s.catena.clone()).unwrap_or_default();
    let base = vigore.map_or(GENESIS.to_string(), |s| s.generazione.clone());
    if sospesa {
        for other in conflitto {
            if *other != base && !catena.iter().any(|a| a.generazione == *other || a.base.as_deref() == Some(other.as_str())) {
                catena.push(Anello { generazione: other.clone(), base: None, tipo: Tipo::Unisci, sorgente: None });
            }
        }
    }
    catena.push(Anello { generazione: nuova.to_string(), base: Some(base), tipo, sorgente: (tipo == Tipo::Qui).then(|| me.to_string()) });
    catena
}

#[cfg(test)]
mod tests {
    //! Un test per ogni coppia fase × evento: il numero nel nome è quello di `Evento`
    //! (`c17_spento`: l'evento 17 da spento).
    //! Generazioni: M = 1 (i dati di qui), N = 2 («Qui» del telefono dopo M),
    //! U = 3 («Unisci» dopo M), O = 4 («Spegni» dopo M); nuova = 9. P è l'abbinato.
    use super::*;

    const ME: &str = "pc0000000001";
    const P: &str = "aa";
    const ORA: u64 = 100 * 24 * 60 * 60 * 1000;

    fn g(c: char) -> String {
        c.to_string().repeat(32)
    }

    fn anello(gen: char, base: Option<char>, tipo: Tipo, sorgente: Option<&str>) -> Anello {
        Anello { generazione: g(gen), base: base.map(g), tipo, sorgente: sorgente.map(String::from) }
    }

    fn sw(catena: Vec<Anello>) -> Switch {
        let last = catena.last().unwrap().clone();
        Switch { attiva: last.tipo != Tipo::Spegni, sorgente: last.sorgente.clone(), generazione: last.generazione.clone(), base: last.base.clone(), catena }
    }

    /// In vigore N: «Qui» del telefono dopo M.
    fn vig_n() -> Switch {
        sw(vec![anello('1', Some('0'), Tipo::Unisci, None), anello('2', Some('1'), Tipo::Qui, Some("tel000000001"))])
    }
    fn vig_u() -> Switch {
        sw(vec![anello('1', Some('0'), Tipo::Unisci, None), anello('3', Some('1'), Tipo::Unisci, None)])
    }
    fn vig_o() -> Switch {
        sw(vec![anello('1', Some('0'), Tipo::Unisci, None), anello('4', Some('1'), Tipo::Spegni, None)])
    }
    /// In vigore M, scelta «Qui» qui.
    fn vig_m_mia() -> Switch {
        sw(vec![anello('1', Some('0'), Tipo::Qui, Some(ME))])
    }

    fn ns_stato(dati: char, stato: &str) -> NsStato {
        NsStato { ns: "skill:note".into(), dati: Some(g(dati)), verso: None, stato: stato.into() }
    }

    fn p(stato: Option<NsStato>) -> Abbinato {
        Abbinato { chiave: P.into(), stessa_skill: true, stato, visto: Some(ORA as i64), revocato: false, sospeso: false }
    }

    fn riga(fase: Fase) -> Riga {
        let mut r = Riga::nuova("skill:note");
        r.dati = Some(g('1'));
        match fase {
            Fase::Completo => {}
            Fase::Unione => {
                r.fase = Fase::Unione;
                r.da.insert(P.into(), Attesa::default());
            }
            Fase::Ricezione => {
                r.fase = Fase::Ricezione;
                r.verso = Some(g('2'));
                r.da.insert(P.into(), Attesa { punto: Some(("note".into(), "k".into())), inizio: Some(7) });
                r.dal_seq = Some(5);
                r.appoggio_dal = Some(ORA);
            }
            Fase::Spento => r.fase = Fase::Spento,
            Fase::Sospesa => r.sospesa = true,
        }
        r
    }

    fn fatti<'a>(vigore: Option<&'a Switch>, conflitto: &'a [String], abbinati: &'a [Abbinato], nuova: &'a str) -> Fatti<'a> {
        Fatti { me: ME, vigore, conflitto, abbinati, ha_dati: true, nuova, ora: ORA, seq: 10 }
    }

    const FASI: [Fase; 5] = [Fase::Completo, Fase::Unione, Fase::Ricezione, Fase::Spento, Fase::Sospesa];

    /// Un caso: la fase di partenza, l'interruttore in vigore, l'abbinato, e i fatti in più.
    struct Caso {
        r: Riga,
        vig: Option<Switch>,
        conflitto: Vec<String>,
        ab: Vec<Abbinato>,
        ha_dati: bool,
        ora: u64,
    }

    impl Caso {
        fn new(fase: Fase) -> Self {
            let vig = match fase {
                Fase::Ricezione => Some(vig_n()),
                _ => Some(sw(vec![anello('1', Some('0'), Tipo::Unisci, None)])),
            };
            let conflitto = if fase == Fase::Sospesa { vec![g('1'), g('5')] } else { vec![] };
            Caso { r: riga(fase), vig, conflitto, ab: vec![p(Some(ns_stato('1', "completo")))], ha_dati: true, ora: ORA }
        }
        fn next(&self, e: &Evento<'_>) -> Esito {
            let nuova = g('9');
            let mut f = fatti(self.vig.as_ref(), &self.conflitto, &self.ab, &nuova);
            f.ha_dati = self.ha_dati;
            f.ora = self.ora;
            next(&self.r, e, &f)
        }
    }

    fn fase(e: &Esito) -> Option<Fase> {
        e.riga.as_ref().map(Riga::fase_vista)
    }
    fn ha(e: &Esito, a: &Azione) -> bool {
        e.azioni.contains(a)
    }
    fn uguale(c: &Caso, e: &Esito) -> bool {
        e.riga.as_ref() == Some(&c.r) && e.azioni.is_empty()
    }

    macro_rules! cella {
        ($nome:ident, $fase:expr, |$c:ident| $prep:block, $ev:expr, |$e:ident| $check:block) => {
            #[test]
            fn $nome() {
                #[allow(unused_mut)]
                let mut $c = Caso::new($fase);
                $prep
                let $e = $c.next(&$ev);
                $check
            }
        };
    }

    // ---- 1 «Qui» ----
    cella!(c1_completo, Fase::Completo, |c| {}, Evento::Scelta(Scelta::Qui { conferma: false }), |e| {
        assert_eq!(fase(&e), Some(Fase::Completo));
        assert!(ha(&e, &Azione::Interruttore(Tipo::Qui)));
        assert_eq!(e.riga.unwrap().dati, Some(g('9')));
    });
    cella!(c1_completo_senza_documenti, Fase::Completo, |c| { c.ha_dati = false; }, Evento::Scelta(Scelta::Qui { conferma: false }), |e| {
        assert_eq!(e.rifiuto, Some(Rifiuto::Conferma));
        assert!(e.azioni.is_empty());
    });
    cella!(c1_completo_senza_documenti_confermato, Fase::Completo, |c| { c.ha_dati = false; }, Evento::Scelta(Scelta::Qui { conferma: true }), |e| {
        assert_eq!(fase(&e), Some(Fase::Completo));
    });
    cella!(c1_unione, Fase::Unione, |c| {}, Evento::Scelta(Scelta::Qui { conferma: false }), |e| {
        assert_eq!(fase(&e), Some(Fase::Completo));
        assert!(e.riga.unwrap().da.is_empty());
    });
    cella!(c1_ricezione, Fase::Ricezione, |c| {}, Evento::Scelta(Scelta::Qui { conferma: false }), |e| {
        assert!(ha(&e, &Azione::ButtaAppoggio) && ha(&e, &Azione::Interruttore(Tipo::Qui)));
        assert_eq!(fase(&e), Some(Fase::Completo));
    });
    cella!(c1_spento, Fase::Spento, |c| {}, Evento::Scelta(Scelta::Qui { conferma: false }), |e| {
        assert_eq!(fase(&e), Some(Fase::Completo));
    });
    cella!(c1_sospesa, Fase::Sospesa, |c| {}, Evento::Scelta(Scelta::Qui { conferma: false }), |e| {
        assert_eq!(fase(&e), Some(Fase::Completo), "la scelta chiude il conflitto");
        assert!(ha(&e, &Azione::Interruttore(Tipo::Qui)));
    });

    // ---- 2 «Unisci» ----
    cella!(c2_completo, Fase::Completo, |c| {}, Evento::Scelta(Scelta::Unisci), |e| {
        let r = e.riga.clone().unwrap();
        assert_eq!((r.fase, r.dati, r.da.len()), (Fase::Unione, Some(g('9')), 1));
        assert!(ha(&e, &Azione::Interruttore(Tipo::Unisci)));
    });
    cella!(c2_completo_senza_abbinati, Fase::Completo, |c| { c.ab.clear(); }, Evento::Scelta(Scelta::Unisci), |e| {
        assert_eq!(fase(&e), Some(Fase::Completo));
    });
    cella!(c2_unione, Fase::Unione, |c| {}, Evento::Scelta(Scelta::Unisci), |e| {
        assert_eq!(fase(&e), Some(Fase::Unione));
        assert_eq!(e.riga.unwrap().dati, Some(g('9')));
    });
    cella!(c2_ricezione, Fase::Ricezione, |c| {}, Evento::Scelta(Scelta::Unisci), |e| {
        assert!(ha(&e, &Azione::ButtaAppoggio));
        assert_eq!(fase(&e), Some(Fase::Unione));
    });
    cella!(c2_spento, Fase::Spento, |c| {}, Evento::Scelta(Scelta::Unisci), |e| {
        assert_eq!(fase(&e), Some(Fase::Unione));
    });
    cella!(c2_spento_dati_superati, Fase::Spento, |c| { c.r.dati = None; }, Evento::Scelta(Scelta::Unisci), |e| {
        assert_eq!(fase(&e), Some(Fase::Ricezione), "dati reinstallati da spenta: si riceve prima");
        assert!(ha(&e, &Azione::FotografaM));
    });
    cella!(c2_sospesa, Fase::Sospesa, |c| {}, Evento::Scelta(Scelta::Unisci), |e| {
        assert_eq!(fase(&e), Some(Fase::Unione));
    });

    // ---- 3 «Spegni» ----
    cella!(c3_completo, Fase::Completo, |c| {}, Evento::Scelta(Scelta::Spegni), |e| {
        assert_eq!(fase(&e), Some(Fase::Spento));
        assert!(ha(&e, &Azione::Interruttore(Tipo::Spegni)));
    });
    cella!(c3_unione, Fase::Unione, |c| {}, Evento::Scelta(Scelta::Spegni), |e| {
        assert_eq!(fase(&e), Some(Fase::Spento));
    });
    cella!(c3_ricezione, Fase::Ricezione, |c| {}, Evento::Scelta(Scelta::Spegni), |e| {
        assert!(ha(&e, &Azione::ButtaAppoggio));
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.dati), (Fase::Spento, None), "i dati di qui restano, segnati superati (come R×6)");
    });
    cella!(c2_spento_dopo_una_ricezione_spenta, Fase::Spento, |c| { c.r.dati = None; }, Evento::Scelta(Scelta::Unisci), |e| {
        // Riaccesa con «Unisci»: dati superati non entrano nell'unione (documenti tolti da N
        // tornerebbero); prima si riceve da chi è in unione.
        assert!(ha(&e, &Azione::FotografaM));
        assert_eq!(fase(&e), Some(Fase::Ricezione));
    });
    cella!(c3_spento, Fase::Spento, |c| {}, Evento::Scelta(Scelta::Spegni), |e| {
        assert_eq!(fase(&e), Some(Fase::Spento));
    });
    cella!(c3_sospesa, Fase::Sospesa, |c| {}, Evento::Scelta(Scelta::Spegni), |e| {
        assert_eq!(fase(&e), Some(Fase::Spento));
    });

    // ---- 4–6 l'interruttore in vigore cambia ----
    cella!(c4_completo, Fase::Completo, |c| { c.vig = Some(vig_n()); }, Evento::InVigore, |e| {
        let r = e.riga.clone().unwrap();
        assert_eq!((r.fase, r.verso, r.dal_seq), (Fase::Ricezione, Some(g('2')), Some(10)));
        assert!(ha(&e, &Azione::FotografaM));
    });
    cella!(c5_completo, Fase::Completo, |c| { c.vig = Some(vig_u()); }, Evento::InVigore, |e| {
        assert_eq!(fase(&e), Some(Fase::Unione));
    });
    cella!(c6_completo, Fase::Completo, |c| { c.vig = Some(vig_o()); }, Evento::InVigore, |e| {
        assert_eq!(fase(&e), Some(Fase::Spento));
    });
    cella!(c4_unione, Fase::Unione, |c| { c.vig = Some(vig_n()); }, Evento::InVigore, |e| {
        assert_eq!(fase(&e), Some(Fase::Ricezione));
    });
    cella!(c4_ricezione_stessa, Fase::Ricezione, |c| {}, Evento::InVigore, |e| {
        assert!(uguale(&c, &e));
    });
    cella!(c4_ricezione_nuova, Fase::Ricezione, |c| {
        let mut n = vig_n().catena;
        n.push(anello('6', Some('2'), Tipo::Qui, Some("tab000000001")));
        c.vig = Some(sw(n));
    }, Evento::InVigore, |e| {
        assert!(ha(&e, &Azione::ButtaAppoggio));
        assert!(!ha(&e, &Azione::FotografaM), "M resta quella dell'inizio");
        let r = e.riga.unwrap();
        assert_eq!(r.verso, Some(g('6')));
        assert_eq!(r.dal_seq, Some(5), "le scritture fatte qui contano dall'inizio della prima ricezione");
    });
    cella!(c5_ricezione_annullata, Fase::Ricezione, |c| {
        let mut n = vig_n().catena;
        n.push(anello('7', Some('2'), Tipo::Annulla, None));
        c.vig = Some(sw(n));
    }, Evento::InVigore, |e| {
        assert!(ha(&e, &Azione::ButtaAppoggio));
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.nota.as_deref()), (Fase::Unione, Some("annullata")));
    });
    cella!(c4_spento, Fase::Spento, |c| { c.vig = Some(vig_n()); }, Evento::InVigore, |e| {
        assert_eq!(fase(&e), Some(Fase::Ricezione));
    });
    cella!(c4_sospesa_resta, Fase::Sospesa, |c| {}, Evento::InVigore, |e| {
        assert!(uguale(&c, &e));
    });
    cella!(c4_sospesa_chiusa, Fase::Sospesa, |c| { c.vig = Some(vig_u()); }, Evento::InVigore, |e| {
        assert_eq!(fase(&e), Some(Fase::Unione), "la scelta nuova chiude il conflitto");
    });
    cella!(c5_unione, Fase::Unione, |c| { c.vig = Some(vig_u()); }, Evento::InVigore, |e| {
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.dati), (Fase::Unione, Some(g('3'))));
        assert!(r.da.contains_key(P), "`da` di nuovo tutti");
    });
    cella!(c5_spento, Fase::Spento, |c| { c.vig = Some(vig_u()); }, Evento::InVigore, |e| {
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.dati), (Fase::Unione, Some(g('3'))));
    });
    cella!(c6_unione, Fase::Unione, |c| { c.vig = Some(vig_o()); }, Evento::InVigore, |e| {
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.dati), (Fase::Spento, Some(g('4'))));
    });
    cella!(c6_ricezione, Fase::Ricezione, |c| {
        // Spenta dopo il «Qui» che si stava ricevendo: l'appoggio si butta.
        let mut n = vig_n().catena;
        n.push(anello('4', Some('2'), Tipo::Spegni, None));
        c.vig = Some(sw(n));
    }, Evento::InVigore, |e| {
        assert!(ha(&e, &Azione::ButtaAppoggio));
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.dati), (Fase::Spento, None), "non resta ad aspettare una generazione spenta; i dati restano segnati superati");
    });
    cella!(c6_completo_superati, Fase::Completo, |c| {
        // Il «Qui» del telefono e lo spegnimento arrivano insieme: qui i dati erano di prima.
        let mut n = vig_n().catena;
        n.push(anello('4', Some('2'), Tipo::Spegni, None));
        c.vig = Some(sw(n));
    }, Evento::InVigore, |e| {
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.dati), (Fase::Spento, None));
    });
    cella!(c6_spento, Fase::Spento, |c| { c.vig = Some(vig_o()); }, Evento::InVigore, |e| {
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.dati), (Fase::Spento, Some(g('4'))));
    });
    cella!(c4_sospesa_chiusa_superati, Fase::Sospesa, |c| {
        c.vig = Some(sw(vec![anello('1', Some('0'), Tipo::Unisci, None), anello('5', Some('1'), Tipo::Unisci, None), anello('6', Some('5'), Tipo::Qui, Some("tel000000001"))]));
    }, Evento::InVigore, |e| {
        assert_eq!(fase(&e), Some(Fase::Ricezione), "chiude, e i dati di qui sono superati");
    });
    cella!(c6_sospesa_chiusa, Fase::Sospesa, |c| {
        c.vig = Some(sw(vec![anello('1', Some('0'), Tipo::Unisci, None), anello('5', Some('1'), Tipo::Unisci, None), anello('4', Some('5'), Tipo::Spegni, None)]));
    }, Evento::InVigore, |e| {
        assert_eq!(fase(&e), Some(Fase::Spento));
    });

    // ---- 8 conflitto ----
    cella!(c8_completo, Fase::Completo, |c| {}, Evento::Conflitto, |e| {
        assert_eq!(fase(&e), Some(Fase::Sospesa));
    });
    cella!(c8_unione, Fase::Unione, |c| {}, Evento::Conflitto, |e| {
        assert_eq!(fase(&e), Some(Fase::Sospesa));
    });
    cella!(c8_ricezione, Fase::Ricezione, |c| {}, Evento::Conflitto, |e| {
        assert!(ha(&e, &Azione::ButtaAppoggio));
        assert_eq!(fase(&e), Some(Fase::Sospesa));
    });
    cella!(c8_spento, Fase::Spento, |c| {}, Evento::Conflitto, |e| {
        assert_eq!(fase(&e), Some(Fase::Sospesa));
    });
    cella!(c8_sospesa, Fase::Sospesa, |c| {}, Evento::Conflitto, |e| {
        assert!(uguale(&c, &e));
    });

    // ---- 9 pagina normale ----
    cella!(c9_completo, Fase::Completo, |c| {}, Evento::Pagina { da: P }, |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Entra));
    });
    cella!(c9_completo_altra_linea, Fase::Completo, |c| {
        c.vig = Some(vig_n());
        c.ab = vec![p(Some(ns_stato('2', "completo")))];
    }, Evento::Pagina { da: P }, |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta), "dati di linee diverse non si mescolano");
    });
    cella!(c9_unione, Fase::Unione, |c| {}, Evento::Pagina { da: P }, |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Entra));
    });
    cella!(c9_ricezione, Fase::Ricezione, |c| { c.ab = vec![p(Some(ns_stato('2', "completo")))]; }, Evento::Pagina { da: P }, |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Appoggio));
    });
    cella!(c9_ricezione_da_chi_non_ha_n, Fase::Ricezione, |c| {}, Evento::Pagina { da: P }, |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta));
    });
    cella!(c9_spento, Fase::Spento, |c| {}, Evento::Pagina { da: P }, |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta));
    });
    cella!(c9_sospesa, Fase::Sospesa, |c| {}, Evento::Pagina { da: P }, |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta));
    });

    // ---- 10 pagina completa ----
    fn completa(gen: &str) -> Evento<'_> {
        completa_da(gen, None)
    }
    fn completa_da(gen: &str, partenza: Option<(String, String)>) -> Evento<'_> {
        Evento::PaginaCompleta { da: P, generazione: gen, partenza, dopo: Some(("note".into(), "z".into())), inizio: Some(3) }
    }
    fn k() -> Option<(String, String)> {
        Some(("note".into(), "k".into()))
    }
    cella!(c10_completo, Fase::Completo, |c| {}, completa(&g('1')), |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta));
    });
    cella!(c10_unione, Fase::Unione, |c| {}, completa(&g('1')), |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Entra));
        assert_eq!(e.riga.unwrap().da[P], Attesa { punto: Some(("note".into(), "z".into())), inizio: Some(3) });
    });
    cella!(c10_ricezione_partenza_sbagliata, Fase::Ricezione, |c| { c.ab = vec![p(Some(ns_stato('2', "completo")))]; }, completa(&g('2')), |e| {
        // Il punto salvato è «k»: una pagina che riparte da capo lascerebbe un buco (o da un
        // punto che non è più quello: l'appoggio buttato dopo l'hello).
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta));
        assert!(e.azioni.is_empty());
    });
    cella!(c10_unione_partenza_sbagliata, Fase::Unione, |c| {}, completa_da(&g('1'), k()), |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta));
    });
    cella!(c10_ricezione_dopo_lo_spazio_finito, Fase::Ricezione, |c| {
        c.ab = vec![p(Some(ns_stato('2', "completo")))];
        c.r.errore = Some("spazio".into());
        c.r.da.insert(P.into(), Attesa::default());
    }, completa(&g('2')), |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Appoggio));
        assert_eq!(e.riga.unwrap().errore, None, "ricominciata da capo");
    });
    cella!(c10_ricezione, Fase::Ricezione, |c| { c.ab = vec![p(Some(ns_stato('2', "completo")))]; }, completa_da(&g('2'), k()), |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Appoggio));
        let a = e.riga.unwrap().da[P].clone();
        assert_eq!((a.punto, a.inizio), (Some(("note".into(), "z".into())), Some(7)), "`inizio` resta quello della prima pagina");
    });
    cella!(c10_ricezione_altra_generazione, Fase::Ricezione, |c| { c.ab = vec![p(Some(ns_stato('2', "completo")))]; }, completa(&g('6')), |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta));
    });
    cella!(c10_spento, Fase::Spento, |c| {}, completa(&g('1')), |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta));
    });
    cella!(c10_sospesa, Fase::Sospesa, |c| {}, completa(&g('1')), |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta));
    });

    // ---- 11 fine ----
    cella!(c11_completo, Fase::Completo, |c| {}, Evento::Fine { da: P, generazione: &g('1') }, |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta));
    });
    cella!(c11_unione, Fase::Unione, |c| {}, Evento::Fine { da: P, generazione: &g('1') }, |e| {
        assert_eq!(fase(&e), Some(Fase::Completo), "ha mandato l'ultimo che mancava");
    });
    cella!(c11_ricezione, Fase::Ricezione, |c| {}, Evento::Fine { da: P, generazione: &g('2') }, |e| {
        assert!(ha(&e, &Azione::Sostituisci { da: P.into() }));
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.dati), (Fase::Completo, Some(g('2'))));
    });
    cella!(c11_ricezione_verso_unisci, Fase::Ricezione, |c| {
        // Un «Unisci» dopo il «Qui» del telefono: qui i dati erano di prima, e si ricevono; poi
        // si uniscono quelli del tablet, che quelli del telefono non contengono.
        c.vig = Some(sw(vec![anello('2', Some('1'), Tipo::Qui, Some("tel000000001")), anello('7', Some('2'), Tipo::Unisci, None)]));
        c.r.verso = Some(g('7'));
        let mut altro = c.ab[0].clone();
        altro.chiave = "q".repeat(64);
        c.ab.push(altro);
    }, Evento::Fine { da: P, generazione: &g('7') }, |e| {
        assert!(ha(&e, &Azione::Sostituisci { da: P.into() }));
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.dati.as_deref()), (Fase::Unione, Some(g('7').as_str())));
        assert_eq!(r.da.keys().cloned().collect::<Vec<_>>(), ["q".repeat(64)], "chi l'ha mandata no, gli altri sì");
    });
    cella!(c11_ricezione_verso_unisci_da_solo, Fase::Ricezione, |c| {
        c.vig = Some(sw(vec![anello('2', Some('1'), Tipo::Qui, Some("tel000000001")), anello('7', Some('2'), Tipo::Unisci, None)]));
        c.r.verso = Some(g('7'));
    }, Evento::Fine { da: P, generazione: &g('7') }, |e| {
        assert_eq!(fase(&e), Some(Fase::Completo), "nessun altro: completo");
    });
    cella!(c11_ricezione_con_lo_spazio_finito, Fase::Ricezione, |c| { c.r.errore = Some("spazio".into()); }, Evento::Fine { da: P, generazione: &g('2') }, |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta), "l'appoggio ha dei buchi: nulla si sostituisce");
        assert!(e.azioni.is_empty());
    });
    cella!(c11_ricezione_altra_generazione, Fase::Ricezione, |c| {}, Evento::Fine { da: P, generazione: &g('6') }, |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta));
        assert!(e.azioni.is_empty());
    });
    cella!(c11_spento, Fase::Spento, |c| {}, Evento::Fine { da: P, generazione: &g('1') }, |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta));
    });
    cella!(c11_sospesa, Fase::Sospesa, |c| {}, Evento::Fine { da: P, generazione: &g('1') }, |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta));
    });

    // ---- 12 interrotta, 18 scrittura, 19 riavvio: nulla cambia ----
    #[test]
    fn c12_18_19_in_ogni_fase_nulla_cambia() {
        for f in FASI {
            let c = Caso::new(f);
            for ev in [Evento::Interrotta { da: P }, Evento::Scrittura, Evento::Riavvio] {
                assert!(uguale(&c, &c.next(&ev)), "{f:?} × {ev:?}");
            }
        }
    }

    // ---- 13 hello ----
    cella!(c13_ricezione_entra_chi_ha_n, Fase::Ricezione, |c| {
        let mut altro = p(Some(ns_stato('2', "completo")));
        altro.chiave = "q".repeat(64);
        c.ab.push(altro);
    }, Evento::Hello { da: &"q".repeat(64) }, |e| {
        assert!(e.riga.unwrap().da.contains_key(&"q".repeat(64)), "aggiorna chi ha N");
    });
    // ---- 23 la skill diventa uguale su P ----
    cella!(c23_completo, Fase::Completo, |c| {}, Evento::DiventaUguale { da: P }, |e| {
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.dati), (Fase::Unione, Some(g('1'))), "un'unione con P, sulla stessa linea");
        assert_eq!(r.da.keys().cloned().collect::<Vec<_>>(), [P.to_string()]);
    });
    cella!(c23_completo_altra_linea, Fase::Completo, |c| { c.ab = vec![p(Some(ns_stato('7', "completo")))]; }, Evento::DiventaUguale { da: P }, |e| {
        assert!(uguale(&c, &e), "su un'altra generazione decidono gli interruttori");
    });
    cella!(c23_unione, Fase::Unione, |c| { c.r.da.clear(); c.r.da.insert("q".repeat(64), Attesa::default()); }, Evento::DiventaUguale { da: P }, |e| {
        assert!(e.riga.unwrap().da.contains_key(P));
    });
    #[test]
    fn c23_nelle_altre_fasi_nulla_cambia() {
        for f in [Fase::Ricezione, Fase::Spento, Fase::Sospesa] {
            let c = Caso::new(f);
            assert!(uguale(&c, &c.next(&Evento::DiventaUguale { da: P })), "{f:?}");
        }
    }
    cella!(c13_unione, Fase::Unione, |c| { c.ab[0].stessa_skill = false; }, Evento::Hello { da: P }, |e| {
        assert_eq!(fase(&e), Some(Fase::Completo), "non ha più la stessa skill: non la si aspetta");
    });
    #[test]
    fn c13_nelle_altre_fasi_nulla_cambia() {
        for f in [Fase::Completo, Fase::Ricezione, Fase::Spento, Fase::Sospesa] {
            let mut c = Caso::new(f);
            c.ab[0].stessa_skill = false;
            assert!(uguale(&c, &c.next(&Evento::Hello { da: P })), "{f:?}");
        }
    }

    // ---- 14 rimosso ----
    cella!(c14_unione, Fase::Unione, |c| {}, Evento::Rimosso { da: P }, |e| {
        assert_eq!(fase(&e), Some(Fase::Completo));
    });
    cella!(c14_ricezione, Fase::Ricezione, |c| {}, Evento::Rimosso { da: P }, |e| {
        assert!(ha(&e, &Azione::ButtaAppoggio), "ciò che ha mandato lui non si tiene");
        assert!(!e.riga.unwrap().da.contains_key(P));
    });
    #[test]
    fn c14_nelle_altre_fasi_nulla_cambia() {
        for f in [Fase::Completo, Fase::Spento, Fase::Sospesa] {
            let c = Caso::new(f);
            assert!(uguale(&c, &c.next(&Evento::Rimosso { da: P })), "{f:?}");
        }
    }

    // ---- 15 elimina ----
    cella!(c15_completo_sorgente_unica, Fase::Completo, |c| {
        c.vig = Some(vig_m_mia());
        c.ab = vec![p(Some(ns_stato('0', "ricezione")))];
    }, Evento::Elimina, |e| {
        assert!(ha(&e, &Azione::Interruttore(Tipo::Annulla)));
        assert_eq!(fase(&e), Some(Fase::Unione));
    });
    cella!(c15_completo_altri_hanno, Fase::Completo, |c| { c.vig = Some(vig_m_mia()); }, Evento::Elimina, |e| {
        assert!(e.riga.is_none() && ha(&e, &Azione::CancellaRiga), "l'altro ha i dati: chi aspetta li prende da lui");
    });
    cella!(c15_unione, Fase::Unione, |c| {}, Evento::Elimina, |e| {
        assert!(e.riga.is_none());
    });
    cella!(c15_ricezione, Fase::Ricezione, |c| {}, Evento::Elimina, |e| {
        assert!(e.riga.is_none() && ha(&e, &Azione::ButtaAppoggio));
    });
    cella!(c15_spento, Fase::Spento, |c| {}, Evento::Elimina, |e| {
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.dati), (Fase::Spento, None));
    });
    cella!(c15_sospesa, Fase::Sospesa, |c| {}, Evento::Elimina, |e| {
        let r = e.riga.unwrap();
        assert!(r.sospesa && r.dati.is_none());
    });

    // ---- 16 disinstalla ----
    cella!(c16_ricezione, Fase::Ricezione, |c| {}, Evento::Disinstalla, |e| {
        assert!(ha(&e, &Azione::ButtaAppoggio));
        assert!(e.riga.unwrap().da[P].punto.is_none());
    });
    #[test]
    fn c16_nelle_altre_fasi_nulla_cambia() {
        for f in [Fase::Completo, Fase::Unione, Fase::Spento, Fase::Sospesa] {
            let c = Caso::new(f);
            assert!(uguale(&c, &c.next(&Evento::Disinstalla)), "{f:?}");
        }
    }

    // ---- 17 installa ----
    cella!(c17_completo, Fase::Completo, |c| { c.vig = Some(vig_n()); }, Evento::Installa, |e| {
        assert_eq!(fase(&e), Some(Fase::Ricezione), "si riceve da capo: niente documenti risorti");
    });
    cella!(c17_completo_mai_scelto, Fase::Completo, |c| { c.vig = None; }, Evento::Installa, |e| {
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.dati), (Fase::Unione, Some(GENESIS.to_string())));
    });
    // Never chosen, with a paired device that had another version.
    cella!(c17_unchosen_peer_other_version, Fase::Completo, |c| { c.vig = None; c.ab[0].stessa_skill = false; }, Evento::Installa, |e| {
        // Anche lui può aver reinstallato: si aspetta il suo hello (l'evento 13 lo toglie se non torna).
        let r = e.riga.unwrap();
        assert_eq!(r.fase, Fase::Unione);
        assert!(r.da.contains_key(P));
    });
    cella!(c17_sorgente_che_reinstalla, Fase::Completo, |c| {
        // I dati di qui sono quelli in vigore (la sorgente), e nessun altro li ha.
        c.vig = Some(vig_m_mia());
        c.r.dati = Some(g('1'));
        c.ab = vec![p(Some(ns_stato('7', "ricezione")))];
    }, Evento::Installa, |e| {
        assert!(uguale(&c, &e), "non resta in ricezione da nessuno");
    });
    cella!(c17_solo_dispositivo, Fase::Completo, |c| { c.vig = Some(vig_m_mia()); c.ab = vec![]; }, Evento::Installa, |e| {
        assert!(uguale(&c, &e));
    });
    cella!(c17_unione, Fase::Unione, |c| {}, Evento::Installa, |e| {
        assert_eq!(fase(&e), Some(Fase::Ricezione));
    });
    cella!(c17_ricezione, Fase::Ricezione, |c| {}, Evento::Installa, |e| {
        assert!(ha(&e, &Azione::ButtaAppoggio));
        assert_eq!(fase(&e), Some(Fase::Ricezione));
    });
    cella!(c17_spento, Fase::Spento, |c| {}, Evento::Installa, |e| {
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.dati), (Fase::Spento, None), "dati segnati superati");
    });
    cella!(c17_sospesa, Fase::Sospesa, |c| {}, Evento::Installa, |e| {
        assert!(uguale(&c, &e));
    });

    // ---- 20 backup non riuscito ----
    cella!(c20_ricezione, Fase::Ricezione, |c| {}, Evento::BackupFallito, |e| {
        assert!(ha(&e, &Azione::Registro("backup_non_riuscito")));
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.errore.as_deref()), (Fase::Ricezione, Some("backup:1")));
    });
    cella!(c20_ricezione_terzo, Fase::Ricezione, |c| { c.r.errore = Some("backup:2".into()); }, Evento::BackupFallito, |e| {
        assert!(ha(&e, &Azione::ButtaAppoggio));
        // `data::passo` esegue di questa cella solo «butta» e il registro.
        assert!(e.azioni.iter().all(|a| matches!(a, Azione::ButtaAppoggio | Azione::Registro(_))));
        let r = e.riga.unwrap();
        assert_eq!((r.fase, r.errore.as_deref()), (Fase::Ricezione, Some("backup_fermo")));
        assert!(r.da.values().all(|a| a.punto.is_none()));
    });
    // ---- 24 spazio finito ----
    cella!(c24_ricezione, Fase::Ricezione, |c| {}, Evento::SpazioFinito, |e| {
        assert!(ha(&e, &Azione::ButtaAppoggio));
        assert_eq!(e.verdetto, Some(Verdetto::Rifiuta));
        let r = e.riga.unwrap();
        assert_eq!(r.errore.as_deref(), Some("spazio"));
        assert!(r.da.values().all(|a| a.punto.is_none()), "si ricomincia da capo");
    });
    #[test]
    fn c24_nelle_altre_fasi_nulla_cambia() {
        for f in [Fase::Completo, Fase::Unione, Fase::Spento, Fase::Sospesa] {
            let c = Caso::new(f);
            assert!(uguale(&c, &c.next(&Evento::SpazioFinito)), "{f:?}");
        }
    }
    #[test]
    fn c20_nelle_altre_fasi_nulla_cambia() {
        for f in [Fase::Completo, Fase::Unione, Fase::Spento, Fase::Sospesa] {
            let c = Caso::new(f);
            assert!(uguale(&c, &c.next(&Evento::BackupFallito)), "{f:?}");
        }
    }

    // ---- 21 richiesta ----
    cella!(c21_completo, Fase::Completo, |c| {}, Evento::Richiesta { da: P, generazione: Some(&g('1')) }, |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Manda));
    });
    cella!(c21_completo_altra_linea, Fase::Completo, |c| { c.vig = Some(vig_n()); }, Evento::Richiesta { da: P, generazione: Some(&g('2')) }, |e| {
        assert_eq!(e.verdetto, Some(Verdetto::NonMandare));
    });
    cella!(c21_unione, Fase::Unione, |c| {}, Evento::Richiesta { da: P, generazione: Some(&g('1')) }, |e| {
        assert_eq!(e.verdetto, Some(Verdetto::Manda));
    });
    #[test]
    fn c21_ricezione_spento_sospesa_non_mandano() {
        for f in [Fase::Ricezione, Fase::Spento, Fase::Sospesa] {
            let c = Caso::new(f);
            assert_eq!(c.next(&Evento::Richiesta { da: P, generazione: Some(&g('1')) }).verdetto, Some(Verdetto::NonMandare), "{f:?}");
        }
    }

    // ---- 22 tempo ----
    cella!(c22_ricezione_ferma, Fase::Ricezione, |c| { c.ora = ORA + APPOGGIO_FERMO_MS; }, Evento::Tempo, |e| {
        assert!(ha(&e, &Azione::ButtaAppoggio));
        assert_eq!(fase(&e), Some(Fase::Ricezione));
    });
    cella!(c22_ricezione_viva, Fase::Ricezione, |c| { c.ora = ORA + 1000; }, Evento::Tempo, |e| {
        assert!(e.azioni.is_empty());
    });
    cella!(c22_unione_assente, Fase::Unione, |c| { c.ora = ORA + ASSENTE_MS; }, Evento::Tempo, |e| {
        assert_eq!(fase(&e), Some(Fase::Completo));
    });
    #[test]
    fn c22_nelle_altre_fasi_nulla_cambia() {
        for f in [Fase::Completo, Fase::Spento, Fase::Sospesa] {
            let mut c = Caso::new(f);
            c.ora = ORA + ASSENTE_MS;
            assert!(uguale(&c, &c.next(&Evento::Tempo)), "{f:?}");
        }
    }

    // ---- la regola di discendenza e la stessa linea ----
    // Superseded if a later "Qui" (here) choice follows and is not cancelled.
    #[test]
    fn superseded_by_later_here() {
        assert!(superati(Some(&g('1')), &vig_n()));
        assert!(!superati(Some(&g('1')), &vig_u()));
        assert!(!superati(Some(&g('1')), &vig_o()));
        assert!(superati(None, &vig_u()), "senza dati: superati");
        assert!(superati(Some(&g('8')), &vig_u()), "fuori dalla catena: superati");
        let mut c = vig_n().catena;
        c.push(anello('7', Some('2'), Tipo::Annulla, None));
        assert!(!superati(Some(&g('1')), &sw(c)), "il «Qui» annullato non conta");
    }

    #[test]
    fn la_stessa_linea() {
        assert!(stessa_linea(Some(&g('1')), Some(&g('3')), Some(&vig_u())));
        assert!(!stessa_linea(Some(&g('1')), Some(&g('2')), Some(&vig_n())));
        assert!(stessa_linea(Some(GENESIS), Some(GENESIS), None));
        assert!(!stessa_linea(None, Some(&g('1')), Some(&vig_u())));
    }

    #[test]
    fn nessuna_coppia_fase_evento_manca() {
        // Il `match` di `next` è esaustivo (lo controlla il compilatore); qui si controlla che
        // ogni coppia dia un esito senza fermarsi.
        let ev: Vec<Evento<'static>> = vec![
            Evento::Scelta(Scelta::Qui { conferma: true }),
            Evento::Scelta(Scelta::Unisci),
            Evento::Scelta(Scelta::Spegni),
            Evento::InVigore,
            Evento::Conflitto,
            Evento::Pagina { da: P },
            Evento::PaginaCompleta { da: P, generazione: "1111", partenza: None, dopo: None, inizio: Some(1) },
            Evento::Fine { da: P, generazione: "1111" },
            Evento::Interrotta { da: P },
            Evento::Hello { da: P },
            Evento::Rimosso { da: P },
            Evento::Elimina,
            Evento::Disinstalla,
            Evento::Installa,
            Evento::Scrittura,
            Evento::Riavvio,
            Evento::BackupFallito,
            Evento::Richiesta { da: P, generazione: None },
            Evento::Tempo,
            Evento::DiventaUguale { da: P },
            Evento::SpazioFinito,
        ];
        for f in FASI {
            for e in &ev {
                let _ = Caso::new(f).next(e);
            }
        }
    }
}
