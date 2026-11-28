//! Che cosa esce verso un abbinato e che cosa si accetta da lui. Lo stesso elenco di
//! raccolte vale nei due sensi: mai `local`, mai `app/installed`; in `app` solo il colore e
//! il paese scelto (`settings/accent`, `settings/country`), il Profilo, le provenienze, i
//! dispositivi e gli interruttori della sincronizzazione per skill; i namespace delle skill
//! installate da tutti e due, con la sincronizzazione accesa.

use super::message::skill_id_of;
use std::collections::{HashMap, HashSet};

/// L'interruttore di una skill (`app/sync_skill/<id>`): vale per tutti i dispositivi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switch {
    pub attiva: bool,
    pub sorgente: Option<String>,
    pub generazione: String,
}

/// Ciò che serve per decidere, fotografato all'inizio della sessione (e dopo una pagina che
/// cambia un interruttore).
#[derive(Debug, Default)]
pub struct Ctx {
    /// Il `device_id` dell'abbinato di questa sessione.
    pub peer: String,
    /// Le skill installate qui.
    pub installed: HashSet<String>,
    /// Le skill installate dall'abbinato, dal suo hello.
    pub peer_skills: HashSet<String>,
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
        self.switches.get(id).is_none_or(|s| s.attiva)
    }

    /// Le skill i cui dati si scambiano con questo abbinato.
    fn shared_skill(&self, id: &str) -> bool {
        self.installed.contains(id) && self.peer_skills.contains(id) && self.sync_on(id)
    }

    /// Se un documento può uscire verso l'abbinato. `me` è il `device_id` di questo archivio.
    pub fn may_send(&self, me: &str, ns: &str, collection: &str, id: &str, deleted: bool) -> bool {
        if ns == "app" {
            return match collection {
                "settings" => matches!(id, "accent" | "country"),
                "profile" | "sync_skill" => true,
                // Le lapidi delle provenienze non viaggiano.
                "origins" => !deleted,
                // Ognuno manda solo il suo.
                "devices" => id == me,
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
        if !(self.installed.contains(skill) && self.sync_on(skill)) || self.waiting.contains_key(ns) {
            return false;
        }
        // Con una sorgente, solo chi ha la generazione in vigore manda.
        match self.switches.get(skill).filter(|s| s.sorgente.is_some()) {
            Some(s) => my_generation == Some(s.generazione.as_str()),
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
                "origins" if deleted => Verdict::Ignore,
                // Una provenienza di un altro dispositivo non cambia mai quella di una skill
                // installata qui: vale solo come suggerimento per un'installazione futura.
                "origins" if self.installed.contains(id) => Verdict::Reject,
                "origins" if crate::manifest::is_valid_id(id) => Verdict::Accept,
                // Solo da chi ha quel device_id, legato alla sua chiave, in questa sessione.
                "devices" if id == self.peer => Verdict::Accept,
                _ => Verdict::Reject,
            };
        }
        let Some(skill) = skill_id_of(ns) else { return Verdict::Reject };
        if !self.installed.contains(skill) || !self.sync_on(skill) {
            return Verdict::Reject;
        }
        match self.waiting.get(ns) {
            Some(g) if full && self.peer_holds.contains(&(ns.to_string(), g.clone())) => Verdict::Accept,
            Some(_) => Verdict::Ignore,
            None => Verdict::Accept,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Ctx {
        Ctx {
            peer: "telefono".into(),
            installed: ["note", "spese"].map(String::from).into(),
            peer_skills: ["note", "lista"].map(String::from).into(),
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
            ("skill:note", "note", "a", false, true),
            ("skill:spese", "x", "a", false, false),
            ("skill:lista", "x", "a", false, false),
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
            ("skill:note", "note", "a", false, Verdict::Accept),
            ("skill:lista", "x", "a", false, Verdict::Reject),
        ] {
            assert_eq!(c.accept(ns, coll, id, deleted, false), atteso, "{ns}/{coll}/{id}");
        }
    }

    #[test]
    fn con_la_sincronizzazione_spenta_la_skill_non_viaggia() {
        let mut c = ctx();
        c.switches.insert("note".into(), Switch { attiva: false, sorgente: None, generazione: "0".repeat(32) });
        assert!(!c.may_send("pc", "skill:note", "note", "a", false));
        assert_eq!(c.accept("skill:note", "note", "a", false, false), Verdict::Reject);
        assert!(!c.may_send_full("skill:note", None));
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
}
