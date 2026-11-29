//! Che cosa esce verso un abbinato e che cosa si accetta da lui. Lo stesso elenco di
//! raccolte vale nei due sensi: mai `local`, mai `app/installed`; in `app` solo il colore e
//! il paese scelto (`settings/accent`, `settings/country`), il Profilo, le provenienze, i
//! dispositivi, le revoche e gli interruttori della sincronizzazione per skill; i namespace
//! delle skill installate da tutti e due con lo stesso repository e la stessa versione, con
//! la sincronizzazione accesa e senza scelte in conflitto.

use super::message::{skill_id_of, SkillInfo};
use std::collections::{HashMap, HashSet};

/// Il tipo di una scelta, in ogni anello della catena (ADR 0005).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tipo {
    /// «Tieni i dati di questo dispositivo»: la sorgente è chi ha scelto.
    Qui,
    /// «Unisci»: nessuna sorgente.
    Unisci,
    /// Spenta: nessuna sorgente.
    Spegni,
    /// La sorgente della scelta `qui` che è la base di questo anello ha eliminato i dati, e
    /// nessun altro li aveva: quella scelta non vale più, e si uniscono i dati di tutti.
    Annulla,
}

impl Tipo {
    pub fn nome(self) -> &'static str {
        match self {
            Tipo::Qui => "qui",
            Tipo::Unisci => "unisci",
            Tipo::Spegni => "spegni",
            Tipo::Annulla => "annulla",
        }
    }

    pub fn da_nome(s: &str) -> Option<Self> {
        Some(match s {
            "qui" => Tipo::Qui,
            "unisci" => Tipo::Unisci,
            "spegni" => Tipo::Spegni,
            "annulla" => Tipo::Annulla,
            _ => return None,
        })
    }
}

/// Un anello della catena: una scelta, la sua base, il suo tipo (e la sorgente per «Qui»).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anello {
    pub generazione: String,
    pub base: Option<String>,
    pub tipo: Tipo,
    pub sorgente: Option<String>,
}

/// L'interruttore di una skill (`app/sync_skill/<id>`): vale per tutti i dispositivi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switch {
    pub attiva: bool,
    pub sorgente: Option<String>,
    pub generazione: String,
    /// La generazione che questa scelta ha sostituito.
    pub base: Option<String>,
    /// Le ultime scelte (al più `data::CHAIN`), dalla più vecchia; l'ultima è questa.
    pub catena: Vec<Anello>,
}

impl Switch {
    /// Il tipo di questa scelta (l'ultimo anello).
    pub fn tipo(&self) -> Tipo {
        self.catena.last().map_or(if !self.attiva { Tipo::Spegni } else if self.sorgente.is_some() { Tipo::Qui } else { Tipo::Unisci }, |a| a.tipo)
    }

    /// Un interruttore con la catena fatta solo di sé.
    #[cfg(test)]
    pub fn new(attiva: bool, sorgente: Option<String>, generazione: String, base: Option<String>) -> Self {
        let tipo = if !attiva { Tipo::Spegni } else if sorgente.is_some() { Tipo::Qui } else { Tipo::Unisci };
        let catena = vec![Anello { generazione: generazione.clone(), base: base.clone(), tipo, sorgente: sorgente.clone() }];
        Self { attiva, sorgente, generazione, base, catena }
    }

    /// Se `g` è in questa catena, come generazione o come base.
    pub fn knows(&self, g: &str) -> bool {
        self.catena.iter().any(|a| a.generazione == g || a.base.as_deref() == Some(g))
    }
}

/// Ciò che serve per decidere, fotografato all'inizio della sessione (e rifatto quando lo
/// stato di una skill cambia).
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
    /// I namespace di skill le cui pagine normali escono verso l'abbinato: lo decide lo
    /// stato di ognuna (`stato::next`, evento 9 visto da qui e da lui).
    pub manda: HashSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Accept,
    /// Non entra, e non è un errore (una lapide di una provenienza).
    Ignore,
    /// Non entra: non doveva arrivare.
    Reject,
}

impl Ctx {
    /// La stessa skill qui e dall'abbinato: id, versione e repository (portabile) uguali.
    pub fn same_skill(&self, id: &str) -> bool {
        match (self.installed.get(id), self.peer_skills.get(id)) {
            (Some(a), Some(b)) => a.repository.is_some() && a == b,
            _ => false,
        }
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
            Some(skill) => self.same_skill(skill) && self.manda.contains(ns),
            None => false,
        }
    }

    /// Se un documento arrivato dall'abbinato può entrare. Per i dati di una skill basta la
    /// stessa skill: dove vanno (dati, appoggio, nessuna parte) lo decide lo stato.
    pub fn accept(&self, ns: &str, collection: &str, id: &str, deleted: bool) -> Verdict {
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
        // Repository o versione diversi: nulla passa.
        match skill_id_of(ns) {
            Some(skill) if self.same_skill(skill) => Verdict::Accept,
            _ => Verdict::Reject,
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
            manda: ["skill:note".to_string()].into(),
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
            assert_eq!(c.accept(ns, coll, id, deleted), atteso, "{ns}/{coll}/{id}");
        }
    }

    // With a different repository, or without a portable repository, nothing passes.
    #[test]
    fn repository_mismatch_blocks() {
        let mut c = ctx();
        c.peer_skills.insert("note".into(), SkillInfo { id: "note".into(), versione: "1.0.0".into(), repository: Some("un/altro".into()) });
        assert!(!c.may_send("pc", "skill:note", "note", "a", false));
        assert_eq!(c.accept("skill:note", "note", "a", false), Verdict::Reject);
        let mut c = ctx();
        for m in [&mut c.installed, &mut c.peer_skills] {
            m.get_mut("note").unwrap().repository = None;
        }
        assert!(!c.may_send("pc", "skill:note", "note", "a", false));
    }

    // A skill's normal pages go out only if its state says so.
    #[test]
    fn normal_pages_follow_state() {
        let mut c = ctx();
        c.manda.clear();
        assert!(!c.may_send("pc", "skill:note", "note", "a", false));
    }
}
