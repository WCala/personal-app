//! Che cosa esce verso un abbinato e che cosa si accetta da lui. Lo stesso elenco di
//! raccolte vale nei due sensi: mai `local`, mai `app/installed`; in `app` solo il colore e
//! il paese scelto (`settings/accent`, `settings/country`), il Profilo, le provenienze, i
//! dispositivi, le revoche e gli interruttori della sincronizzazione per skill; i namespace
//! delle skill installate da tutti e due con lo stesso repository e la stessa versione, con
//! la sincronizzazione accesa e senza scelte in conflitto.

use super::message::{skill_id_of, SkillInfo};
use std::collections::{HashMap, HashSet};

/// L'interruttore di una skill (`app/sync_skill/<id>`): vale per tutti i dispositivi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switch {
    pub attiva: bool,
    pub sorgente: Option<String>,
    pub generazione: String,
    /// La generazione che questa scelta ha sostituito.
    pub base: Option<String>,
    /// Le ultime generazioni (al più `data::CHAIN`), ciascuna con la sua base, dalla più
    /// vecchia; l'ultima è questa. Due scelte sono in conflitto se nessuna delle due catene
    /// contiene la testa dell'altra ma hanno una generazione in comune.
    pub catena: Vec<(String, Option<String>)>,
}

impl Switch {
    /// Un interruttore con la catena fatta solo di sé (come quelli scritti prima della catena).
    #[cfg(test)]
    pub fn new(attiva: bool, sorgente: Option<String>, generazione: String, base: Option<String>) -> Self {
        let catena = vec![(generazione.clone(), base.clone())];
        Self { attiva, sorgente, generazione, base, catena }
    }

    /// Se `g` è in questa catena, come generazione o come base.
    pub fn knows(&self, g: &str) -> bool {
        self.catena.iter().any(|(x, b)| x == g || b.as_deref() == Some(g))
    }
}

/// Ciò che serve per decidere, fotografato all'inizio della sessione (e dopo una pagina che
/// cambia un interruttore).
#[derive(Debug, Default, Clone)]
pub struct Ctx {
    /// Il `device_id` di questo archivio.
    pub me: String,
    /// Il `device_id` dell'abbinato di questa sessione.
    pub peer: String,
    /// Le skill installate qui, con versione e repository portabile.
    pub installed: HashMap<String, SkillInfo>,
    /// Le skill installate dall'abbinato, dal suo hello.
    pub peer_skills: HashMap<String, SkillInfo>,
    /// Le skill con le scelte in conflitto: non viaggiano finché l'utente non sceglie di nuovo.
    pub conflicts: HashSet<String>,
    pub switches: HashMap<String, Switch>,
    /// I namespace in attesa di una generazione nuova: per loro entra solo la ricezione
    /// completa da chi ha quella generazione.
    pub waiting: HashMap<String, String>,
    /// Le generazioni che l'abbinato ha per intero, dal suo hello.
    pub peer_holds: HashSet<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Accept,
    /// Non entra, e non è un errore (una lapide di una provenienza, una skill in attesa).
    Ignore,
    /// Non entra: non doveva arrivare.
    Reject,
}

impl Ctx {
    fn sync_on(&self, id: &str) -> bool {
        self.switches.get(id).is_none_or(|s| s.attiva) && !self.conflicts.contains(id)
    }

    /// La stessa skill qui e dall'abbinato: id, versione e repository (portabile) uguali.
    pub fn same_skill(&self, id: &str) -> bool {
        match (self.installed.get(id), self.peer_skills.get(id)) {
            (Some(a), Some(b)) => a.repository.is_some() && a == b,
            _ => false,
        }
    }

    /// Le skill i cui dati si scambiano con questo abbinato.
    fn shared_skill(&self, id: &str) -> bool {
        self.same_skill(id) && self.sync_on(id)
    }

    /// Se un documento può uscire verso l'abbinato. `me` è il `device_id` di questo archivio.
    pub fn may_send(&self, me: &str, ns: &str, collection: &str, id: &str, deleted: bool) -> bool {
        if ns == "app" {
            return match collection {
                "settings" => matches!(id, "accent" | "country"),
                "profile" | "sync_skill" => true,
                // I conflitti tra scelte viaggiano, perché arrivino anche a chi sta dietro.
                "sync_conflict" => !deleted,
                // Le lapidi delle provenienze non viaggiano.
                "origins" => !deleted,
                // Ognuno manda solo il suo.
                "devices" => id == me,
                // Le revoche viaggiano (non a chi revocano); non si cancellano da remoto.
                "revoked" => !deleted && id != self.peer,
                _ => false,
            };
        }
        match skill_id_of(ns) {
            Some(skill) => self.shared_skill(skill) && !self.waiting.contains_key(ns),
            None => false,
        }
    }

    /// Se un namespace si può mandare per intero a chi lo chiede.
    pub fn may_send_full(&self, ns: &str, my_generation: Option<&str>) -> bool {
        let Some(skill) = skill_id_of(ns) else { return false };
        if !self.shared_skill(skill) || self.waiting.contains_key(ns) {
            return false;
        }
        // Con una sorgente, solo chi ha la generazione in vigore manda.
        match self.switches.get(skill).filter(|s| s.sorgente.is_some()) {
            Some(s) => my_generation == Some(s.generazione.as_str()),
            None => true,
        }
    }

    /// Se una ricezione completa di `ns` da questo abbinato conta (e il suo punto si salva):
    /// solo se la skill si scambia con lui e, con una generazione attesa, se lui la ha.
    /// Altrimenti la richiesta resta, per quando potrà essere servita.
    pub fn full_counts(&self, ns: &str) -> bool {
        let Some(skill) = skill_id_of(ns) else { return false };
        self.shared_skill(skill)
            && match self.waiting.get(ns) {
                Some(g) => self.peer_holds.contains(&(ns.to_string(), g.clone())),
                None => true,
            }
    }

    /// Se un documento arrivato dall'abbinato entra. `full`: fa parte di una ricezione completa.
    pub fn accept(&self, ns: &str, collection: &str, id: &str, deleted: bool, full: bool) -> Verdict {
        if ns == "app" {
            return match collection {
                "settings" if matches!(id, "accent" | "country") => Verdict::Accept,
                "profile" => Verdict::Accept,
                "sync_skill" if crate::manifest::is_valid_id(id) => Verdict::Accept,
                "sync_conflict" if deleted => Verdict::Ignore,
                "sync_conflict" if crate::manifest::is_valid_id(id) => Verdict::Accept,
                "origins" if deleted => Verdict::Ignore,
                // Una provenienza di un altro dispositivo non cambia mai quella di una skill
                // installata qui: vale solo come suggerimento per un'installazione futura.
                "origins" if self.installed.contains_key(id) => Verdict::Reject,
                "origins" if crate::manifest::is_valid_id(id) => Verdict::Accept,
                // Solo da chi ha quel device_id, legato alla sua chiave, in questa sessione.
                "devices" if id == self.peer => Verdict::Accept,
                // Una revoca non si cancella da remoto, e non vale mai contro chi la riceve o
                // chi la consegna (lo farebbe un dispositivo che ha preso il posto di un altro).
                "revoked" if deleted => Verdict::Ignore,
                "revoked" if id != self.me && id != self.peer && super::message::is_device_id(id) => Verdict::Accept,
                _ => Verdict::Reject,
            };
        }
        let Some(skill) = skill_id_of(ns) else { return Verdict::Reject };
        // Repository o versione diversi, o scelte in conflitto: nulla passa.
        if !self.shared_skill(skill) {
            return Verdict::Reject;
        }
        match self.waiting.get(ns) {
            Some(g) if full && self.peer_holds.contains(&(ns.to_string(), g.clone())) => Verdict::Accept,
            Some(_) => Verdict::Ignore,
            // Con una sorgente scelta, entra solo da chi ha già la generazione in vigore: un
            // dispositivo spento al momento della scelta non rimette i suoi dati vecchi prima
            // di essere stato sostituito (restano nel suo backup automatico).
            None => match self.switches.get(skill).filter(|s| s.sorgente.is_some()) {
                Some(s) if !self.peer_holds.contains(&(ns.to_string(), s.generazione.clone())) => Verdict::Ignore,
                _ => Verdict::Accept,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(id: &str, v: &str) -> (String, SkillInfo) {
        (id.into(), SkillInfo { id: id.into(), versione: v.into(), repository: Some("WCala/personal-skills".into()) })
    }

    fn ctx() -> Ctx {
        Ctx {
            me: "pc".into(),
            peer: "telefono".into(),
            installed: [info("note", "1.0.0"), info("spese", "1.0.0"), info("vecchia", "1.0.0")].into(),
            peer_skills: [info("note", "1.0.0"), info("lista", "1.0.0"), info("vecchia", "2.0.0")].into(),
            ..Default::default()
        }
    }

    #[test]
    fn in_uscita_solo_l_elenco_ammesso() {
        let c = ctx();
        for (ns, coll, id, deleted, atteso) in [
            ("local", "installed", "note", false, false),
            ("local", "ui", "x", false, false),
            ("app", "installed", "note", false, false),
            ("app", "settings", "main", false, false),
            ("app", "settings", "accent", false, true),
            ("app", "settings", "country", false, true),
            ("app", "settings", "registries", false, false),
            ("app", "profile", "main", false, true),
            ("app", "origins", "note", false, true),
            ("app", "origins", "note", true, false),
            ("app", "devices", "pc", false, true),
            ("app", "devices", "altro", false, false),
            ("app", "revoked", "altro", false, true),
            ("app", "revoked", "altro", true, false),
            ("app", "revoked", "telefono", false, false),
            ("skill:note", "note", "a", false, true),
            ("skill:spese", "x", "a", false, false),
            ("skill:lista", "x", "a", false, false),
            ("skill:vecchia", "x", "a", false, false),
            ("skill:", "x", "a", false, false),
            ("altro", "x", "a", false, false),
        ] {
            assert_eq!(c.may_send("pc", ns, coll, id, deleted), atteso, "{ns}/{coll}/{id}");
        }
    }

    #[test]
    fn in_entrata_lo_stesso_elenco() {
        let c = ctx();
        for (ns, coll, id, deleted, atteso) in [
            ("local", "installed", "note", false, Verdict::Reject),
            ("app", "installed", "note", false, Verdict::Reject),
            ("app", "settings", "main", false, Verdict::Reject),
            ("app", "settings", "accent", false, Verdict::Accept),
            ("app", "origins", "note", false, Verdict::Reject),
            ("app", "origins", "lista", false, Verdict::Accept),
            ("app", "origins", "lista", true, Verdict::Ignore),
            ("app", "devices", "telefono", false, Verdict::Accept),
            ("app", "devices", "pc", false, Verdict::Reject),
            ("app", "revoked", "tablet", false, Verdict::Accept),
            ("app", "revoked", "tablet", true, Verdict::Ignore),
            ("app", "revoked", "pc", false, Verdict::Reject),
            ("app", "revoked", "telefono", false, Verdict::Reject),
            ("skill:note", "note", "a", false, Verdict::Accept),
            ("skill:lista", "x", "a", false, Verdict::Reject),
            ("skill:vecchia", "x", "a", false, Verdict::Reject),
        ] {
            assert_eq!(c.accept(ns, coll, id, deleted, false), atteso, "{ns}/{coll}/{id}");
        }
    }

    #[test]
    fn repository_diverso_o_senza_repository_portabile_nulla_passa() {
        let mut c = ctx();
        c.peer_skills.insert("note".into(), SkillInfo { id: "note".into(), versione: "1.0.0".into(), repository: Some("un/altro".into()) });
        assert!(!c.may_send("pc", "skill:note", "note", "a", false));
        assert_eq!(c.accept("skill:note", "note", "a", false, false), Verdict::Reject);
        let mut c = ctx();
        for m in [&mut c.installed, &mut c.peer_skills] {
            m.get_mut("note").unwrap().repository = None;
        }
        assert!(!c.may_send("pc", "skill:note", "note", "a", false));
    }

    #[test]
    fn con_la_sincronizzazione_spenta_o_in_conflitto_la_skill_non_viaggia() {
        let mut c = ctx();
        c.switches.insert("note".into(), Switch::new(false, None, "0".repeat(32), None));
        assert!(!c.may_send("pc", "skill:note", "note", "a", false));
        assert_eq!(c.accept("skill:note", "note", "a", false, false), Verdict::Reject);
        assert!(!c.may_send_full("skill:note", None));
        let mut c = ctx();
        c.conflicts.insert("note".into());
        assert!(!c.may_send("pc", "skill:note", "note", "a", false));
        assert_eq!(c.accept("skill:note", "note", "a", false, false), Verdict::Reject);
    }

    #[test]
    fn una_generazione_nuova_entra_solo_per_intero_da_chi_la_ha() {
        let mut c = ctx();
        let g = "1".repeat(32);
        c.waiting.insert("skill:note".into(), g.clone());
        assert_eq!(c.accept("skill:note", "note", "a", false, false), Verdict::Ignore);
        assert_eq!(c.accept("skill:note", "note", "a", false, true), Verdict::Ignore);
        c.peer_holds.insert(("skill:note".into(), g));
        assert_eq!(c.accept("skill:note", "note", "a", false, true), Verdict::Accept);
        assert!(!c.may_send("pc", "skill:note", "note", "a", false));
    }

    #[test]
    fn con_una_sorgente_entra_solo_da_chi_ha_la_generazione() {
        let mut c = ctx();
        let g = "1".repeat(32);
        c.switches.insert("note".into(), Switch::new(true, Some("pc".into()), g.clone(), None));
        assert_eq!(c.accept("skill:note", "note", "a", false, false), Verdict::Ignore);
        c.peer_holds.insert(("skill:note".into(), g));
        assert_eq!(c.accept("skill:note", "note", "a", false, false), Verdict::Accept);
    }
}
