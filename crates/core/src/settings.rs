//! Le impostazioni che una skill dichiara nel manifest (`settings`) e i loro valori.
//!
//! La skill dichiara le voci, l'app le disegna nelle Impostazioni con i suoi componenti e
//! ne custodisce i valori: lì non gira codice della skill. Ogni valore, da qualunque parte
//! arrivi (il predefinito del manifest, una scrittura della skill o dell'utente, l'archivio
//! sincronizzato), passa dagli stessi controlli, fatti qui sul manifest approvato.

use crate::error::{Error, Result};
use crate::manifest::{has_visible_text, is_shown_as_written, is_valid_id};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;

pub const MAX_SETTINGS: usize = 20;
/// Caratteri di un testo, e di ogni elemento di un elenco.
pub const MAX_TEXT: usize = 200;
/// Elementi di un elenco.
pub const MAX_ITEMS: usize = 200;
const MAX_LABEL: usize = 60;
const MAX_OPTIONS: usize = 30;
/// Tutti i predefiniti insieme: le impostazioni di una skill stanno in un solo documento.
const MAX_DEFAULTS_BYTES: usize = 16 * 1024;
/// A `marks` entry: its groups, the elements the skill gives while it runs, and their texts.
pub const MAX_GROUPS: usize = 12;
pub const MAX_MARK_OPTIONS: usize = 500;
const MAX_MARK_ID: usize = 64;
const MAX_OPTION_LABEL: usize = 80;
const MAX_NOTE: usize = 80;
/// The saved list of one `marks` entry: the lists of a skill share one document.
pub const MAX_OPTIONS_BYTES: usize = 96 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingType {
    Boolean,
    Number,
    Text,
    Choice,
    List,
    /// One mark per element, "yes" or "no" or none: the groups are declared here, the
    /// elements come from the skill while it runs (`with_options`).
    Marks,
}

/// A group of a `marks` entry. `min`: how many of its elements must stay not marked "no".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<u32>,
}

/// An element of a `marks` entry, given by the skill. `read_only`: shown, never marked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MarkOption {
    pub id: String,
    pub label: String,
    pub group: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
}

/// Una delle scelte di una voce `choice`: `value` si salva, `label` si mostra.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChoiceOption {
    pub value: String,
    pub label: String,
}

/// Una voce di `settings` nel manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Setting {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: SettingType,
    pub label: String,
    /// Required for every type but `marks`, which starts without marks and has none.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub default: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<ChoiceOption>,
    /// Only for `marks`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
}

/// The id of a group or of an element of a `marks` entry: 1–64 of `[a-z0-9-]`.
fn is_mark_id(s: &str) -> bool {
    (1..=MAX_MARK_ID).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn minimum_message(group: &Group) -> String {
    match group.min.unwrap_or(0) {
        1 => format!("in «{}» deve restare almeno 1 elemento non escluso", group.label),
        min => format!("in «{}» devono restare almeno {min} elementi non esclusi", group.label),
    }
}

/// Un testo che l'app mostrerà così com'è nella sua pagina: corto, senza a capo né
/// caratteri nascosti (un a capo in un'etichetta potrebbe fingere un'altra voce).
fn fits(s: &str, max: usize) -> bool {
    s.chars().count() <= max && is_shown_as_written(s)
}

/// Come `fits`, ma deve anche esserci qualcosa da leggere.
fn is_plain_text(s: &str, max: usize) -> bool {
    has_visible_text(s) && fits(s, max)
}

impl Setting {
    /// Why `option` cannot be an element of this `marks` entry.
    fn check_option(&self, option: &MarkOption) -> std::result::Result<(), String> {
        if !is_mark_id(&option.id) {
            return Err(format!("l'id di un elemento ha da 1 a {MAX_MARK_ID} caratteri tra minuscole, cifre e trattini"));
        }
        if !is_plain_text(&option.label, MAX_OPTION_LABEL) {
            return Err(format!("l'elemento «{}» vuole un'etichetta di massimo {MAX_OPTION_LABEL} caratteri, senza a capo né caratteri nascosti", option.id));
        }
        if !self.groups.iter().any(|g| g.id == option.group) {
            return Err(format!("l'elemento «{}» è in un gruppo non dichiarato", option.id));
        }
        Ok(())
    }

    /// The saved marks of this entry that still hold with the list `options`: "yes" or "no",
    /// on an element of the list that is not read-only.
    fn marks_kept(&self, saved: Option<&Value>, options: &[MarkOption]) -> Map<String, Value> {
        let markable: HashSet<&str> = options.iter().filter(|o| !o.read_only).map(|o| o.id.as_str()).collect();
        saved
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter(|(id, mark)| matches!(mark.as_str(), Some("yes" | "no")) && markable.contains(id.as_str()))
            .map(|(id, mark)| (id.clone(), mark.clone()))
            .collect()
    }

    /// The first group that `marks` would leave under its minimum: fewer elements not marked
    /// "no" than `min`, or than the group has when it has fewer.
    fn under_minimum(&self, options: &[MarkOption], marks: &Map<String, Value>) -> Option<&Group> {
        self.groups.iter().find(|g| {
            let Some(min) = g.min else { return false };
            let members = || options.iter().filter(|o| o.group == g.id);
            let left = members().filter(|o| marks.get(&o.id).and_then(Value::as_str) != Some("no")).count();
            left < (min as usize).min(members().count())
        })
    }

    /// Dice perché `value` non può essere il valore di questa voce. `options`: the list of a
    /// `marks` entry (`options`); the other types do not look at it.
    pub fn check_value(&self, value: &Value, options: &[MarkOption]) -> std::result::Result<(), String> {
        match self.kind {
            SettingType::Marks => {
                let marks = value.as_object().ok_or("deve essere un elenco di segni, da un id a \"yes\" o \"no\"")?;
                for (id, mark) in marks {
                    let option = options.iter().find(|o| &o.id == id).ok_or_else(|| format!("«{id}» non è tra gli elementi"))?;
                    if option.read_only {
                        return Err(format!("«{id}» non si può segnare"));
                    }
                    if !matches!(mark.as_str(), Some("yes" | "no")) {
                        return Err(format!("il segno di «{id}» deve essere \"yes\" o \"no\""));
                    }
                }
                self.under_minimum(options, marks).map_or(Ok(()), |group| Err(minimum_message(group)))
            }
            SettingType::Boolean if value.is_boolean() => Ok(()),
            SettingType::Boolean => Err("deve essere vero o falso".into()),
            SettingType::Number => {
                let n = value.as_f64().filter(|n| n.is_finite()).ok_or("deve essere un numero")?;
                match (self.min, self.max) {
                    (Some(min), _) if n < min => Err(format!("non può essere meno di {min}")),
                    (_, Some(max)) if n > max => Err(format!("non può essere più di {max}")),
                    _ => Ok(()),
                }
            }
            SettingType::Text if value.as_str().is_some_and(|s| fits(s, MAX_TEXT)) => Ok(()),
            SettingType::Text => Err(format!("deve essere un testo di massimo {MAX_TEXT} caratteri, senza a capo né caratteri nascosti")),
            SettingType::Choice => match value.as_str() {
                Some(v) if self.options.iter().any(|o| o.value == v) => Ok(()),
                _ => Err("deve essere una delle scelte previste".into()),
            },
            SettingType::List => match value.as_array() {
                Some(items) if items.len() > MAX_ITEMS => Err(format!("può avere al massimo {MAX_ITEMS} elementi")),
                Some(items) if items.iter().all(|v| v.as_str().is_some_and(|s| is_plain_text(s, MAX_TEXT))) => Ok(()),
                _ => Err(format!(
                    "deve essere un elenco di testi non vuoti, ognuno di massimo {MAX_TEXT} caratteri, senza a capo né caratteri nascosti"
                )),
            },
        }
    }

    fn check_declaration(&self) -> std::result::Result<(), String> {
        if !is_plain_text(&self.label, MAX_LABEL) {
            return Err(format!("serve un'etichetta di massimo {MAX_LABEL} caratteri"));
        }
        if self.kind != SettingType::Number && (self.min.is_some() || self.max.is_some()) {
            return Err("`min` e `max` valgono solo per il tipo `number`".into());
        }
        if [self.min, self.max].into_iter().flatten().any(|n| !n.is_finite()) {
            return Err("`min` e `max` devono essere numeri".into());
        }
        if let (Some(min), Some(max)) = (self.min, self.max) {
            if min > max {
                return Err("`min` è maggiore di `max`".into());
            }
        }
        if self.kind == SettingType::Choice {
            if !(2..=MAX_OPTIONS).contains(&self.options.len()) {
                return Err(format!("`options` deve avere da 2 a {MAX_OPTIONS} scelte"));
            }
            for (i, o) in self.options.iter().enumerate() {
                if !is_plain_text(&o.value, MAX_LABEL) || !is_plain_text(&o.label, MAX_LABEL) {
                    return Err(format!("ogni scelta ha `value` e `label`, di massimo {MAX_LABEL} caratteri"));
                }
                if self.options[..i].iter().any(|other| other.value == o.value) {
                    return Err(format!("la scelta «{}» è ripetuta", o.value));
                }
            }
        } else if !self.options.is_empty() {
            return Err("`options` vale solo per il tipo `choice`".into());
        }
        if self.kind != SettingType::Marks {
            if !self.groups.is_empty() {
                return Err("`groups` vale solo per il tipo `marks`".into());
            }
            return self.check_value(&self.default, &[]).map_err(|e| format!("`default` {e}"));
        }
        if !self.default.is_null() {
            return Err("`default` non vale per il tipo `marks`: si parte senza segni".into());
        }
        if !(1..=MAX_GROUPS).contains(&self.groups.len()) {
            return Err(format!("`groups` deve avere da 1 a {MAX_GROUPS} gruppi"));
        }
        for (i, g) in self.groups.iter().enumerate() {
            if !is_mark_id(&g.id) {
                return Err(format!("id di un gruppo non valido: «{}»", g.id));
            }
            if self.groups[..i].iter().any(|other| other.id == g.id) {
                return Err(format!("il gruppo «{}» è ripetuto", g.id));
            }
            if !is_plain_text(&g.label, MAX_LABEL) || g.note.as_deref().is_some_and(|n| !is_plain_text(n, MAX_NOTE)) {
                return Err(format!("il gruppo «{}» vuole un'etichetta di massimo {MAX_LABEL} caratteri, e la nota di massimo {MAX_NOTE}", g.id));
            }
            if g.min.is_some_and(|min| !(1..=MAX_MARK_OPTIONS as u32).contains(&min)) {
                return Err(format!("`min` del gruppo «{}» va da 1 a {MAX_MARK_OPTIONS}", g.id));
            }
        }
        Ok(())
    }
}

/// Controlla le voci dichiarate in un manifest. L'errore dice quale voce e perché.
pub fn check_declarations(settings: &[Setting]) -> std::result::Result<(), String> {
    if settings.len() > MAX_SETTINGS {
        return Err(format!("troppe impostazioni (max {MAX_SETTINGS})"));
    }
    for (i, s) in settings.iter().enumerate() {
        if !is_valid_id(&s.id) {
            return Err(format!("id di un'impostazione non valido: «{}»", s.id));
        }
        if settings[..i].iter().any(|other| other.id == s.id) {
            return Err(format!("l'impostazione «{}» è dichiarata due volte", s.id));
        }
        s.check_declaration().map_err(|e| format!("impostazione «{}»: {e}", s.id))?;
    }
    let defaults = serde_json::to_vec(&values(settings, None, None)).map(|bytes| bytes.len()).unwrap_or(usize::MAX);
    if defaults > MAX_DEFAULTS_BYTES {
        return Err(format!("i valori predefiniti delle impostazioni occupano troppo spazio (max {} KB in tutto)", MAX_DEFAULTS_BYTES / 1024));
    }
    Ok(())
}

/// The saved list of the `marks` entry `setting`, from the document of the lists (`stored`),
/// checked again: what is not a valid element, or comes twice, is left out.
pub fn options(setting: &Setting, stored: Option<&Value>) -> Vec<MarkOption> {
    let saved = stored.and_then(|doc| doc.get(&setting.id)).and_then(Value::as_array);
    let mut seen = HashSet::new();
    saved
        .into_iter()
        .flatten()
        .take(MAX_MARK_OPTIONS)
        .filter_map(|item| serde_json::from_value::<MarkOption>(item.clone()).ok())
        .filter(|o| setting.check_option(o).is_ok() && seen.insert(o.id.clone()))
        .collect()
}

/// The value of one entry as it is read: the saved one if it passes the checks, otherwise the
/// default. For `marks`, the saved marks that still hold; none if they leave a group under
/// its minimum.
fn read_value(setting: &Setting, saved: Option<&Value>, lists: Option<&Value>) -> Value {
    if setting.kind != SettingType::Marks {
        return saved.filter(|v| setting.check_value(v, &[]).is_ok()).unwrap_or(&setting.default).clone();
    }
    let list = options(setting, lists);
    let marks = setting.marks_kept(saved, &list);
    Value::Object(if setting.under_minimum(&list, &marks).is_some() { Map::new() } else { marks })
}

/// I valori di tutte le voci dichiarate: quello salvato se supera i controlli, altrimenti
/// il predefinito. Ciò che è salvato ma non è dichiarato non esce. `lists`: the document of
/// the lists of the `marks` entries.
pub fn values(settings: &[Setting], stored: Option<&Value>, lists: Option<&Value>) -> Map<String, Value> {
    let stored = stored.and_then(Value::as_object);
    settings.iter().map(|s| (s.id.clone(), read_value(s, stored.and_then(|doc| doc.get(&s.id)), lists))).collect()
}

/// Il documento da salvare dopo aver scritto `value` nella voce `id`: le voci già scelte
/// (dichiarate e ancora valide) più questa. Le voci mai toccate non ci entrano: per loro
/// continua a valere il predefinito del manifest, anche se una versione nuova lo cambia.
/// Rifiuta una voce non dichiarata e un valore che non supera i controlli.
pub fn with_value(settings: &[Setting], stored: Option<&Value>, lists: Option<&Value>, id: &str, value: Value) -> Result<Map<String, Value>> {
    let setting = settings
        .iter()
        .find(|s| s.id == id)
        .ok_or_else(|| Error::Invalid(format!("La skill non ha dichiarato l'impostazione «{id}»")))?;
    setting.check_value(&value, &options(setting, lists)).map_err(|e| Error::Invalid(format!("Impostazione «{id}»: {e}")))?;
    let mut doc: Map<String, Value> = match stored.and_then(Value::as_object) {
        Some(saved) => settings
            .iter()
            .filter(|s| saved.contains_key(&s.id))
            .map(|s| (s.id.clone(), read_value(s, saved.get(&s.id), lists)))
            // A value back at its default, or marks that no longer hold, are not chosen values.
            .filter(|(id, v)| saved.get(id) == Some(v) || v.as_object().is_some_and(|marks| !marks.is_empty()))
            .collect(),
        None => Map::new(),
    };
    doc.insert(setting.id.clone(), value);
    Ok(doc)
}

/// The document of the lists to save after `list` becomes the list of the `marks` entry `id`;
/// `None` when it is the saved one already, so nothing is written. All or nothing: one
/// element that does not pass refuses the whole list. `stored`: the saved lists; `values`:
/// the saved values, whose marks must not be left under a group's minimum.
pub fn with_options(settings: &[Setting], stored: Option<&Value>, values: Option<&Value>, id: &str, list: &Value) -> Result<Option<Map<String, Value>>> {
    let marks = |s: &&Setting| s.kind == SettingType::Marks;
    let setting = settings
        .iter()
        .filter(marks)
        .find(|s| s.id == id)
        .ok_or_else(|| Error::Invalid(format!("La skill non ha dichiarato un'impostazione a segni «{id}»")))?;
    let bad = |why: String| Error::Invalid(format!("Impostazione «{id}»: {why}"));
    let items = list.as_array().ok_or_else(|| bad("l'elenco deve essere una lista di elementi".into()))?;
    if items.len() > MAX_MARK_OPTIONS {
        return Err(bad(format!("l'elenco può avere al massimo {MAX_MARK_OPTIONS} elementi")));
    }
    let mut new = Vec::with_capacity(items.len());
    let mut seen = HashSet::new();
    for item in items {
        let option: MarkOption = serde_json::from_value(item.clone())
            .map_err(|_| bad("ogni elemento ha `id`, `label`, `group` e, se serve, `readOnly`: testi, e nient'altro".into()))?;
        setting.check_option(&option).map_err(bad)?;
        if !seen.insert(option.id.clone()) {
            return Err(bad(format!("l'elemento «{}» è ripetuto", option.id)));
        }
        new.push(option);
    }
    let saved_list = serde_json::to_value(&new)?;
    if serde_json::to_vec(&saved_list)?.len() > MAX_OPTIONS_BYTES {
        return Err(bad(format!("l'elenco occupa troppo spazio (max {} KB)", MAX_OPTIONS_BYTES / 1024)));
    }
    let kept = setting.marks_kept(values.and_then(|doc| doc.get(id)), &new);
    if let Some(group) = setting.under_minimum(&new, &kept) {
        return Err(bad(minimum_message(group)));
    }
    if new == options(setting, stored) {
        return Ok(None);
    }
    // The lists of the other entries stay, checked again as at every reading.
    let mut doc: Map<String, Value> = settings
        .iter()
        .filter(marks)
        .filter(|s| s.id != id)
        .filter_map(|s| Some((s.id.clone(), serde_json::to_value(options(s, stored)).ok()?)))
        .filter(|(_, list)| list.as_array().is_some_and(|l| !l.is_empty()))
        .collect();
    doc.insert(setting.id.clone(), saved_list);
    Ok(Some(doc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Manifest;
    use serde_json::json;

    /// Un manifest valido con le impostazioni date.
    fn manifest(settings: Value) -> std::result::Result<Manifest, String> {
        let m: Manifest = serde_json::from_value(json!({
            "id": "prova", "name": "Prova", "version": "1.0.0", "settings": settings
        }))
        .map_err(|e| e.to_string())?;
        m.validate().map_err(|e| e.to_string())?;
        Ok(m)
    }

    fn una_per_tipo() -> Value {
        json!([
            { "id": "avvisi", "type": "boolean", "label": "Avvisi", "default": true },
            { "id": "soglia", "type": "number", "label": "Soglia (€)", "default": 5.99, "min": 0, "max": 50 },
            { "id": "saluto", "type": "text", "label": "Saluto", "default": "ciao" },
            { "id": "ordine", "type": "choice", "label": "Ordine", "default": "prezzo",
              "options": [{ "value": "prezzo", "label": "Per prezzo" }, { "value": "data", "label": "Per data" }] },
            { "id": "siti-evitati", "type": "list", "label": "Siti da evitare", "default": [] }
        ])
    }

    #[test]
    fn una_voce_per_tipo_e_un_manifest_valido() {
        let m = manifest(una_per_tipo()).unwrap();
        assert_eq!(m.settings.len(), 5);
        assert_eq!(m.settings[1].kind, SettingType::Number);
        assert_eq!(m.settings[1].max, Some(50.0));
    }

    // Without settings, the manifest stays as it was.
    #[test]
    fn no_settings_manifest_unchanged() {
        let m: Manifest = serde_json::from_value(json!({ "id": "prova", "name": "Prova", "version": "1.0.0" })).unwrap();
        m.validate().unwrap();
        assert!(m.settings.is_empty());
        // Il manifest salvato all'installazione non guadagna un campo vuoto.
        assert!(serde_json::to_value(&m).unwrap().get("settings").is_none());
    }

    #[test]
    fn dichiarazioni_sbagliate_sono_rifiutate() {
        let base = |extra: Value| {
            let mut voce = json!({ "id": "voce", "type": "text", "label": "Voce", "default": "" });
            voce.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            json!([voce])
        };
        manifest(base(json!({}))).expect("la voce di base è valida: ogni caso sotto la rompe in un punto solo");
        let casi = [
            ("tipo sconosciuto", base(json!({ "type": "color" }))),
            ("etichetta assente", json!([{ "id": "voce", "type": "text", "default": "" }])),
            ("etichetta che cambia verso al testo", base(json!({ "label": "Voce \u{202E}atnif" }))),
            ("etichetta con un separatore di riga", base(json!({ "label": "Riga\u{2028}finta" }))),
            ("etichetta che non si vede", base(json!({ "label": "\u{200B}\u{3164}" }))),
            ("default con caratteri nascosti", base(json!({ "default": "ciao\u{202E}" }))),
            ("elenco con un elemento che non si vede", base(json!({ "type": "list", "default": ["\u{200B}"] }))),
            ("scelta con più di trenta opzioni", base(json!({ "type": "choice", "default": "v0",
                "options": (0..31).map(|i| json!({ "value": format!("v{i}"), "label": "Scelta" })).collect::<Vec<_>>() }))),
            ("opzione con un valore troppo lungo", base(json!({ "type": "choice", "default": "a",
                "options": [{ "value": "a", "label": "A" }, { "value": "x".repeat(61), "label": "B" }] }))),
            ("tipo che non è un testo", base(json!({ "type": 7 }))),
            ("id non valido", base(json!({ "id": "Voce 1" }))),
            ("id che inizia con _", base(json!({ "id": "_voce" }))),
            ("etichetta vuota", base(json!({ "label": "  " }))),
            ("etichetta troppo lunga", base(json!({ "label": "x".repeat(61) }))),
            ("etichetta con un a capo", base(json!({ "label": "Riga\nfinta" }))),
            ("default del tipo sbagliato", base(json!({ "default": 3 }))),
            ("default nullo", base(json!({ "default": null }))),
            ("default troppo lungo", base(json!({ "default": "x".repeat(201) }))),
            ("numero fuori dai limiti", base(json!({ "type": "number", "default": 60, "min": 0, "max": 50 }))),
            ("min maggiore di max", base(json!({ "type": "number", "default": 5, "min": 10, "max": 1 }))),
            ("limiti su un testo", base(json!({ "min": 0 }))),
            ("opzioni su un testo", base(json!({ "options": [{ "value": "a", "label": "A" }, { "value": "b", "label": "B" }] }))),
            ("scelta senza opzioni", base(json!({ "type": "choice", "default": "a" }))),
            ("scelta con una sola opzione", base(json!({ "type": "choice", "default": "a", "options": [{ "value": "a", "label": "A" }] }))),
            ("scelta con opzioni doppie", base(json!({ "type": "choice", "default": "a",
                "options": [{ "value": "a", "label": "A" }, { "value": "a", "label": "Ancora A" }] }))),
            ("scelta con default fuori elenco", base(json!({ "type": "choice", "default": "c",
                "options": [{ "value": "a", "label": "A" }, { "value": "b", "label": "B" }] }))),
            ("opzione senza etichetta", base(json!({ "type": "choice", "default": "a",
                "options": [{ "value": "a", "label": "" }, { "value": "b", "label": "B" }] }))),
            ("elenco con un elemento che non è testo", base(json!({ "type": "list", "default": ["a", 1] }))),
        ];
        for (nome, settings) in casi {
            assert!(manifest(settings).is_err(), "{nome}");
        }
    }

    #[test]
    fn il_motivo_del_rifiuto_dice_quale_regola() {
        let numero = |extra: Value| {
            let mut voce = json!({ "id": "voce", "type": "number", "label": "Voce", "default": 5 });
            voce.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            manifest(json!([voce]))
        };
        assert!(numero(json!({ "min": 10, "max": 1 })).unwrap_err().contains("`min` è maggiore di `max`"));
        assert!(numero(json!({ "min": 6 })).unwrap_err().contains("`default` non può essere meno di 6"));
        assert!(numero(json!({ "options": [] })).is_ok(), "un elenco di scelte vuoto vale come assente");
    }

    // The limits of the declarations are inclusive.
    #[test]
    fn declaration_limits_inclusive() {
        let scelte = |n: usize| -> Vec<Value> { (0..n).map(|i| json!({ "value": format!("v{i}"), "label": "x".repeat(60) })).collect() };
        manifest(json!([
            { "id": "voce", "type": "text", "label": "x".repeat(60), "default": "" },
            { "id": "scelta", "type": "choice", "label": "Scelta", "default": "v0", "options": scelte(30) }
        ]))
        .unwrap();
    }

    // Defaults cannot fill up the store.
    #[test]
    fn defaults_cannot_fill_store() {
        // Tutte le impostazioni di una skill stanno in un documento: predefiniti enormi lo renderebbero inscrivibile.
        let elenco = |id: &str| json!({ "id": id, "type": "list", "label": "Elenco", "default": vec!["x".repeat(200); 200] });
        let errore = manifest(json!([elenco("uno"), elenco("due")])).unwrap_err();
        assert!(errore.contains("predefiniti"), "{errore}");
    }

    #[test]
    fn manca_il_default_o_l_id_si_ripete() {
        assert!(manifest(json!([{ "id": "voce", "type": "text", "label": "Voce" }])).is_err());
        let doppia = json!([
            { "id": "voce", "type": "text", "label": "Voce", "default": "" },
            { "id": "voce", "type": "boolean", "label": "Di nuovo", "default": false }
        ]);
        assert!(manifest(doppia).unwrap_err().contains("voce"));
    }

    #[test]
    fn al_massimo_venti_impostazioni() {
        let voci = |n: usize| -> Value {
            (0..n).map(|i| json!({ "id": format!("voce-{i}"), "type": "boolean", "label": "Voce", "default": false })).collect()
        };
        manifest(voci(MAX_SETTINGS)).unwrap();
        assert!(manifest(voci(MAX_SETTINGS + 1)).is_err());
    }

    fn voci() -> Vec<Setting> {
        manifest(una_per_tipo()).unwrap().settings
    }

    // Without saved values, the defaults apply.
    #[test]
    fn defaults_without_saved_values() {
        let attesi = json!({ "avvisi": true, "soglia": 5.99, "saluto": "ciao", "ordine": "prezzo", "siti-evitati": [] });
        assert_eq!(Value::Object(values(&voci(), None, None)), attesi);
        // Un documento che non è un oggetto vale come nessun documento.
        assert_eq!(Value::Object(values(&voci(), Some(&json!("rotto")), None)), attesi);
    }

    // An invalid saved value falls back to the default.
    #[test]
    fn invalid_saved_value_resets() {
        // L'archivio può arrivare da un altro dispositivo o da una versione precedente della skill.
        let salvato = json!({
            "avvisi": "si", "soglia": 12, "saluto": "x".repeat(201), "ordine": "colore",
            "siti-evitati": ["NEGOZIOUNO"], "voce-di-una-volta": 1
        });
        let letti = values(&voci(), Some(&salvato), None);
        assert_eq!(
            Value::Object(letti),
            json!({ "avvisi": true, "soglia": 12, "saluto": "ciao", "ordine": "prezzo", "siti-evitati": ["NEGOZIOUNO"] })
        );
        let fuori = values(&voci(), Some(&json!({ "soglia": 51, "siti-evitati": ["ok", "\u{202E}"] })), None);
        assert_eq!(fuori["soglia"], json!(5.99));
        assert_eq!(fuori["siti-evitati"], json!([]));
    }

    // A valid write changes only that entry.
    #[test]
    fn valid_write_changes_one_entry() {
        let salvato = json!({ "saluto": "salve", "voce-di-una-volta": 1, "ordine": "colore" });
        let documento = Value::Object(with_value(&voci(), Some(&salvato), None, "siti-evitati", json!(["NEGOZIOUNO", "NEGOZIODUE"])).unwrap());
        // Nel documento restano solo le voci scelte: quelle mai toccate non si fissano al
        // predefinito di oggi, così un predefinito che cambia in una versione nuova arriva a tutti.
        assert_eq!(documento, json!({ "saluto": "salve", "siti-evitati": ["NEGOZIOUNO", "NEGOZIODUE"] }));
        assert_eq!(
            Value::Object(values(&voci(), Some(&documento), None)),
            json!({ "avvisi": true, "soglia": 5.99, "saluto": "salve", "ordine": "prezzo", "siti-evitati": ["NEGOZIOUNO", "NEGOZIODUE"] })
        );
    }

    // Rejecting a text with a line break says why.
    #[test]
    fn newline_rejection_reason() {
        let errore = with_value(&voci(), None, None, "saluto", json!("riga1\nriga2")).unwrap_err();
        assert!(errore.to_string().contains("a capo"), "{errore}");
        assert!(with_value(&voci(), None, None, "siti-evitati", json!(["NEGOZIOUNO\u{202E}"])).is_err());
    }

    #[test]
    fn i_valori_al_limite_passano() {
        let v = voci();
        with_value(&v, None, None, "soglia", json!(0)).unwrap();
        with_value(&v, None, None, "soglia", json!(50)).unwrap();
        with_value(&v, None, None, "saluto", json!("")).unwrap();
        with_value(&v, None, None, "saluto", json!("è".repeat(MAX_TEXT))).unwrap();
        with_value(&v, None, None, "siti-evitati", json!(vec!["x".repeat(MAX_TEXT); MAX_ITEMS])).unwrap();
    }

    #[test]
    fn le_scritture_non_valide_sono_rifiutate() {
        let v = voci();
        let casi = [
            ("voce non dichiarata", "colore", json!("rosso")),
            ("tipo sbagliato per un sì o no", "avvisi", json!("true")),
            ("tipo sbagliato per un numero", "soglia", json!("5.99")),
            ("numero sotto il minimo", "soglia", json!(-0.01)),
            ("numero sopra il massimo", "soglia", json!(50.01)),
            ("numero nullo", "soglia", json!(null)),
            ("testo troppo lungo", "saluto", json!("x".repeat(MAX_TEXT + 1))),
            ("testo con caratteri di controllo", "saluto", json!("ciao\u{0000}")),
            ("testo che non è un testo", "saluto", json!(["ciao"])),
            ("scelta non in elenco", "ordine", json!("colore")),
            ("elenco troppo lungo", "siti-evitati", json!(vec!["x"; MAX_ITEMS + 1])),
            ("elemento troppo lungo", "siti-evitati", json!(["x".repeat(MAX_TEXT + 1)])),
            ("elemento vuoto", "siti-evitati", json!(["NEGOZIOUNO", " "])),
            ("elemento che non è un testo", "siti-evitati", json!([{ "nome": "NEGOZIOUNO" }])),
            ("elenco che non è un elenco", "siti-evitati", json!("NEGOZIOUNO")),
        ];
        for (nome, id, valore) in casi {
            let errore = with_value(&v, None, None, id, valore).expect_err(nome);
            assert!(errore.to_string().contains(id), "{nome}: {errore}");
        }
    }

    // ---- `marks` -------------------------------------------------------------------

    fn stores(extra: Value) -> Value {
        let mut entry = json!({
            "id": "stores", "type": "marks", "label": "Stores",
            "groups": [
                { "id": "console", "label": "Console store", "note": "Console A, Console B" },
                { "id": "pc", "label": "PC stores", "min": 1 },
                { "id": "keys", "label": "Key shops" }
            ]
        });
        entry.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        json!([entry])
    }

    fn marks() -> Vec<Setting> {
        manifest(stores(json!({}))).unwrap().settings
    }

    fn list() -> Value {
        json!([
            { "id": "console-store", "label": "Console store IT", "group": "console", "readOnly": true },
            { "id": "store-a", "label": "Store A", "group": "pc" },
            { "id": "store-b", "label": "Store B", "group": "pc" },
            { "id": "61", "label": "Shop one", "group": "keys" }
        ])
    }

    /// The document of the lists after `list()` is given.
    fn lists() -> Value {
        Value::Object(with_options(&marks(), None, None, "stores", &list()).unwrap().unwrap())
    }

    // A `marks` entry declares its groups and has no default; saved again, it gains no field.
    #[test]
    fn marks_declaration() {
        let m = manifest(stores(json!({}))).unwrap();
        assert_eq!((m.settings[0].kind, m.settings[0].groups.len(), m.settings[0].groups[1].min), (SettingType::Marks, 3, Some(1)));
        let saved = serde_json::to_value(&m.settings[0]).unwrap();
        assert!(saved.get("default").is_none() && saved.get("options").is_none());
        assert_eq!(serde_json::from_value::<Setting>(saved).unwrap(), m.settings[0]);
        // The other types keep their fields as they were.
        let text = manifest(json!([{ "id": "voce", "type": "text", "label": "Voce", "default": "" }])).unwrap();
        assert!(serde_json::to_value(&text.settings[0]).unwrap().get("groups").is_none());
        // The limits are inclusive.
        let groups = |n: usize| -> Value { (0..n).map(|i| json!({ "id": format!("g{i}"), "label": "x".repeat(60), "note": "y".repeat(80), "min": 500 })).collect() };
        manifest(stores(json!({ "groups": groups(MAX_GROUPS) }))).unwrap();
        manifest(stores(json!({ "groups": [{ "id": "x".repeat(64), "label": "Uno" }] }))).unwrap();
    }

    #[test]
    fn marks_declaration_refused() {
        let group = |extra: Value| {
            let mut g = json!({ "id": "pc", "label": "PC stores" });
            g.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            stores(json!({ "groups": [g] }))
        };
        let thirteen: Value = (0..13).map(|i| json!({ "id": format!("g{i}"), "label": "Gruppo" })).collect();
        let cases = [
            ("no groups", stores(json!({ "groups": [] }))),
            ("more than twelve groups", stores(json!({ "groups": thirteen }))),
            ("a default", stores(json!({ "default": {} }))),
            ("min of a number", stores(json!({ "min": 1 }))),
            ("choices", stores(json!({ "options": [{ "value": "a", "label": "A" }, { "value": "b", "label": "B" }] }))),
            ("group twice", stores(json!({ "groups": [{ "id": "pc", "label": "Uno" }, { "id": "pc", "label": "Due" }] }))),
            ("group id with capitals", group(json!({ "id": "PC" }))),
            ("group id with a space", group(json!({ "id": "pc stores" }))),
            ("empty group id", group(json!({ "id": "" }))),
            ("group id too long", group(json!({ "id": "x".repeat(65) }))),
            ("no label", group(json!({ "label": " " }))),
            ("label too long", group(json!({ "label": "x".repeat(61) }))),
            ("label that reverses the text", group(json!({ "label": "PC \u{202E}serots" }))),
            ("note with a line break", group(json!({ "note": "Riga\nfinta" }))),
            ("note too long", group(json!({ "note": "x".repeat(81) }))),
            ("empty note", group(json!({ "note": "" }))),
            ("min zero", group(json!({ "min": 0 }))),
            ("min above the list", group(json!({ "min": 501 }))),
            ("min not whole", group(json!({ "min": 1.5 }))),
            ("groups on another type", json!([{ "id": "voce", "type": "text", "label": "Voce", "default": "", "groups": [{ "id": "pc", "label": "PC" }] }])),
        ];
        for (name, settings) in cases {
            assert!(manifest(settings).is_err(), "{name}");
        }
    }

    // The skill gives the list: saved whole, in the order given; the same list again writes nothing.
    #[test]
    fn options_given() {
        let doc = lists();
        assert_eq!(doc, json!({ "stores": list() }));
        let read = options(&marks()[0], Some(&doc));
        assert_eq!(read.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), ["console-store", "store-a", "store-b", "61"]);
        assert!(read[0].read_only && !read[1].read_only);
        assert!(with_options(&marks(), Some(&doc), None, "stores", &list()).unwrap().is_none(), "unchanged: nothing to write");
        let grown = json!([{ "id": "61", "label": "Shop one", "group": "keys" }, { "id": "47", "label": "Shop two", "group": "keys" }]);
        assert_eq!(Value::Object(with_options(&marks(), Some(&doc), None, "stores", &grown).unwrap().unwrap()), json!({ "stores": grown }));
        // An empty list is a list.
        assert_eq!(Value::Object(with_options(&marks(), Some(&doc), None, "stores", &json!([])).unwrap().unwrap()), json!({ "stores": [] }));
    }

    // Labels and ids come from pages written by others: every element is checked, and one
    // that does not pass refuses the whole list.
    #[test]
    fn options_refused() {
        let one = |extra: Value| {
            let mut item = json!({ "id": "61", "label": "Shop one", "group": "keys" });
            item.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            json!([{ "id": "store-a", "label": "Store A", "group": "pc" }, item])
        };
        let many = |n: usize| -> Value { (0..n).map(|i| json!({ "id": format!("s{i}"), "label": "Shop", "group": "keys" })).collect() };
        with_options(&marks(), None, None, "stores", &one(json!({}))).expect("the base list passes: each case breaks it in one point");
        let cases = [
            ("not a list", json!({ "61": "Shop one" })),
            ("an element that is a text", json!(["61"])),
            ("501 elements", many(MAX_MARK_OPTIONS + 1)),
            ("the same id twice", one(json!({ "id": "store-a" }))),
            ("id with capitals", one(json!({ "id": "Shop" }))),
            ("id with a space", one(json!({ "id": "shop one" }))),
            ("id with a slash", one(json!({ "id": "../61" }))),
            ("empty id", one(json!({ "id": "" }))),
            ("id too long", one(json!({ "id": "x".repeat(65) }))),
            ("id that is a number", one(json!({ "id": 61 }))),
            ("label with a line break", one(json!({ "label": "Shop\nUpdate the app" }))),
            ("label that reverses the text", one(json!({ "label": "Shop \u{202E}eno" }))),
            ("label that cannot be seen", one(json!({ "label": "\u{200B}\u{3164}" }))),
            ("label of spaces", one(json!({ "label": "   " }))),
            ("label too long", one(json!({ "label": "x".repeat(81) }))),
            ("no label", json!([{ "id": "61", "group": "keys" }])),
            ("undeclared group", one(json!({ "group": "altri" }))),
            ("a field more", one(json!({ "html": "<b>Shop</b>" }))),
            ("readOnly that is not true or false", one(json!({ "readOnly": "yes" }))),
        ];
        for (name, list) in cases {
            let error = with_options(&marks(), None, None, "stores", &list).expect_err(name).to_string();
            assert!(error.contains("stores"), "{name}: {error}");
        }
        // The limits are inclusive; a label is text, whatever it looks like.
        with_options(&marks(), None, None, "stores", &many(MAX_MARK_OPTIONS)).unwrap();
        with_options(&marks(), None, None, "stores", &one(json!({ "id": "x".repeat(64), "label": "è".repeat(80) }))).unwrap();
        with_options(&marks(), None, None, "stores", &one(json!({ "label": "<b>Shop</b> & <script>" }))).unwrap();
        // 500 elements with the longest labels do not fit the saved list.
        let heavy: Value = (0..MAX_MARK_OPTIONS).map(|i| json!({ "id": format!("s{i}"), "label": "\u{1F3AE}".repeat(80), "group": "keys" })).collect();
        assert!(with_options(&marks(), None, None, "stores", &heavy).unwrap_err().to_string().contains("troppo spazio"));
        // Only a declared `marks` entry has a list.
        assert!(with_options(&marks(), None, None, "altri", &list()).is_err());
        assert!(with_options(&voci(), None, None, "siti-evitati", &list()).is_err(), "a `list` entry has no list of elements");
    }

    // The value: a mark per element, "yes" or "no"; written whole.
    #[test]
    fn marks_written() {
        let lists = lists();
        let doc = Value::Object(with_value(&marks(), None, Some(&lists), "stores", json!({ "store-a": "yes", "61": "no" })).unwrap());
        assert_eq!(doc, json!({ "stores": { "store-a": "yes", "61": "no" } }));
        assert_eq!(Value::Object(values(&marks(), Some(&doc), Some(&lists))), doc);
        // Without marks the value is empty, not missing.
        assert_eq!(Value::Object(values(&marks(), None, Some(&lists))), json!({ "stores": {} }));
        assert_eq!(Value::Object(values(&marks(), None, None)), json!({ "stores": {} }));
        let cases = [
            ("not marks", json!(["store-a"])),
            ("an element that is not there", json!({ "store-z": "yes" })),
            ("a read-only element", json!({ "console-store": "no" })),
            ("another word", json!({ "store-a": "maybe" })),
            ("true instead of yes", json!({ "store-a": true })),
            ("nothing as a mark", json!({ "store-a": null })),
        ];
        for (name, value) in cases {
            let error = with_value(&marks(), None, Some(&lists), "stores", value).expect_err(name).to_string();
            assert!(error.contains("stores"), "{name}: {error}");
        }
        // Before the skill gives the list there is nothing to mark.
        assert!(with_value(&marks(), None, None, "stores", json!({ "store-a": "yes" })).is_err());
        with_value(&marks(), None, None, "stores", json!({})).unwrap();
    }

    // A group's minimum holds for whoever writes: at least so many elements not marked "no".
    #[test]
    fn marks_minimum() {
        let lists = lists();
        with_value(&marks(), None, Some(&lists), "stores", json!({ "store-a": "no" })).unwrap();
        with_value(&marks(), None, Some(&lists), "stores", json!({ "store-a": "no", "store-b": "yes" })).unwrap();
        let error = with_value(&marks(), None, Some(&lists), "stores", json!({ "store-a": "no", "store-b": "no" })).unwrap_err().to_string();
        assert!(error.contains("«PC stores»") && error.contains("almeno 1 elemento"), "{error}");
        // A group without a minimum may be all "no".
        with_value(&marks(), None, Some(&lists), "stores", json!({ "61": "no" })).unwrap();
        // A list that would leave the saved marks under the minimum is refused, and says why.
        let saved = json!({ "stores": { "store-a": "no" } });
        let only_a = json!([{ "id": "store-a", "label": "Store A", "group": "pc" }]);
        let error = with_options(&marks(), Some(&lists), Some(&saved), "stores", &only_a).unwrap_err().to_string();
        assert!(error.contains("«PC stores»"), "{error}");
        with_options(&marks(), Some(&lists), None, "stores", &only_a).unwrap();
        // A minimum above what the group holds asks for all of them, not for the impossible.
        let two = manifest(stores(json!({ "groups": [{ "id": "pc", "label": "PC stores", "min": 2 }] }))).unwrap().settings;
        let one = Value::Object(with_options(&two, None, None, "stores", &only_a).unwrap().unwrap());
        with_value(&two, None, Some(&one), "stores", json!({})).unwrap();
        let error = with_value(&two, None, Some(&one), "stores", json!({ "store-a": "no" })).unwrap_err().to_string();
        assert!(error.contains("almeno 2 elementi"), "{error}");
    }

    // What is saved may come from another device or from a backup: checked again at every reading.
    #[test]
    fn marks_read_again() {
        let lists = lists();
        let saved = json!({ "stores": { "store-a": "yes", "store-z": "no", "console-store": "no", "61": "forse", "store-b": 1 } });
        assert_eq!(Value::Object(values(&marks(), Some(&saved), Some(&lists))), json!({ "stores": { "store-a": "yes" } }));
        // Marks that leave a group under its minimum count as no marks at all.
        let under = json!({ "stores": { "store-a": "no", "store-b": "no", "61": "yes" } });
        assert_eq!(Value::Object(values(&marks(), Some(&under), Some(&lists))), json!({ "stores": {} }));
        assert_eq!(Value::Object(values(&marks(), Some(&json!({ "stores": "rotto" })), Some(&lists))), json!({ "stores": {} }));
        // A list written badly: only its valid elements come out, each once.
        let broken = json!({ "stores": [
            { "id": "store-a", "label": "Store A", "group": "pc" },
            { "id": "store-a", "label": "Again", "group": "pc" },
            { "id": "Bad", "label": "Bad", "group": "pc" },
            { "id": "x", "label": "Riga\nfinta", "group": "pc" },
            { "id": "y", "label": "Altrove", "group": "altri" },
            { "id": "z", "label": "Z", "group": "pc", "html": "<b>" },
            "testo",
            { "id": "61", "label": "Shop one", "group": "keys" }
        ] });
        let read: Vec<String> = options(&marks()[0], Some(&broken)).into_iter().map(|o| o.label).collect();
        assert_eq!(read, ["Store A", "Shop one"]);
        assert!(options(&marks()[0], Some(&json!({ "stores": "rotto" }))).is_empty());
        assert!(options(&marks()[0], Some(&json!("rotto"))).is_empty());
        // The marks of elements the list no longer has do not come out, and go at the next write.
        let fewer = json!({ "stores": [{ "id": "store-a", "label": "Store A", "group": "pc" }] });
        let before = json!({ "stores": { "store-a": "yes", "61": "no" } });
        assert_eq!(Value::Object(values(&marks(), Some(&before), Some(&fewer))), json!({ "stores": { "store-a": "yes" } }));
    }

    // Each `marks` entry has its own list in the document; writing one keeps the others, and
    // the other entries of the skill keep their values.
    #[test]
    fn marks_beside_other_entries() {
        let mut both = una_per_tipo();
        both.as_array_mut().unwrap().extend(stores(json!({})).as_array().unwrap().clone());
        both.as_array_mut().unwrap().extend(stores(json!({ "id": "others" })).as_array().unwrap().clone());
        let settings = manifest(both).unwrap().settings;
        let first = Value::Object(with_options(&settings, None, None, "stores", &list()).unwrap().unwrap());
        let second = Value::Object(with_options(&settings, Some(&first), None, "others", &json!([{ "id": "61", "label": "Shop one", "group": "keys" }])).unwrap().unwrap());
        assert_eq!(second["stores"], list());
        assert_eq!(options(&settings[6], Some(&second)).len(), 1);
        let saved = json!({ "saluto": "salve" });
        let doc = Value::Object(with_value(&settings, Some(&saved), Some(&second), "stores", json!({ "61": "yes" })).unwrap());
        assert_eq!(doc, json!({ "saluto": "salve", "stores": { "61": "yes" } }));
        let then = Value::Object(with_value(&settings, Some(&doc), Some(&second), "soglia", json!(12)).unwrap());
        assert_eq!(then, json!({ "saluto": "salve", "stores": { "61": "yes" }, "soglia": 12 }));
    }
}
