//! Le impostazioni che una skill dichiara nel manifest (`settings`) e i loro valori.
//!
//! La skill dichiara le voci, l'app le disegna nelle Impostazioni con i suoi componenti e
//! ne custodisce i valori: lì non gira codice della skill. Ogni valore, da qualunque parte
//! arrivi (il predefinito del manifest, una scrittura della skill o dell'utente, l'archivio
//! sincronizzato), passa dagli stessi controlli, fatti qui sul manifest approvato.

use crate::error::{Error, Result};
use crate::manifest::{has_visible_text, is_shown_as_written, is_valid_id, KNOWN_PLATFORMS};
use crate::store::MAX_DOC_BYTES;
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
    /// `"device"`: the value stays on the device (`local/deviceSettings`), where device
    /// entries hold (Linux and Android); elsewhere the entry is a normal one. Since 0.1.6.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Only with `scope`: platform → default, in place of `default` on that platform.
    #[serde(default, rename = "platformDefault", skip_serializing_if = "Option::is_none")]
    pub platform_default: Option<Value>,
    /// The page of the settings this entry is shown in (`settingsPages`); none: the main page.
    /// Only for the app's interface: the skill does not see it. Since 0.1.6.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
}

/// A page inside a skill's settings, declared in `settingsPages`: its entries say `page`. No
/// nesting; unknown fields are ignored, as for an entry. Since 0.1.6.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingsPage {
    pub id: String,
    pub label: String,
}

/// At most this many pages inside a skill's settings.
pub const MAX_PAGES: usize = 6;

/// The value of `scope` that keeps an entry on the device.
pub const DEVICE_SCOPE: &str = "device";
/// The first app version that knows `scope`: a manifest that uses it asks for this one.
pub const DEVICE_SCOPE_SINCE: &str = "0.1.6";

/// Characters that cannot be seen and that `is_shown_as_written` lets through: they are
/// refused only in the labels a skill gives while it runs, which may come from a web page
/// (the rule of the manifest stays as it is: an installed skill must keep reading).
fn is_unseen(c: char) -> bool {
    matches!(c, '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180F}' | '\u{206A}'..='\u{206F}' | '\u{FFF9}'..='\u{FFFB}'
        | '\u{1D173}'..='\u{1D17A}' | '\u{E0100}'..='\u{E01EF}')
}

/// The most signs in a row that are neither letters nor digits (nor spaces) in such a label:
/// a pile of combining marks would spill out of its row.
const MAX_SIGNS_IN_A_ROW: usize = 4;

/// The label of an element given by a skill while it runs: text to read, with a letter or a
/// digit in it, single plain spaces only (wide spaces can fake a second line), no unseen
/// characters, no long runs of signs.
fn is_option_label(s: &str) -> bool {
    let plain_spaces = s.chars().all(|c| !c.is_whitespace() || c == ' ') && !s.contains("  ") && s.trim() == s;
    let mut run = 0;
    let short_runs = s.chars().all(|c| {
        run = if c.is_alphanumeric() || c == ' ' { 0 } else { run + 1 };
        run <= MAX_SIGNS_IN_A_ROW
    });
    is_plain_text(s, MAX_OPTION_LABEL) && s.chars().any(char::is_alphanumeric) && !s.chars().any(is_unseen) && plain_spaces && short_runs
}

/// The id of a group or of an element of a `marks` entry: 1–64 of `[a-z0-9-]`.
fn is_mark_id(s: &str) -> bool {
    (1..=MAX_MARK_ID).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// A well written mark: "yes" or "no" on a valid id. One rule for the hidden marks a write keeps
/// and for `kept_value`, which drops the whole entry for one mark that is not.
fn is_mark(id: &str, mark: &Value) -> bool {
    is_mark_id(id) && matches!(mark.as_str(), Some("yes" | "no"))
}

/// The ids of the elements that can be marked: in the list, not read-only.
fn markable(options: &[MarkOption]) -> HashSet<&str> {
    options.iter().filter(|o| !o.read_only).map(|o| o.id.as_str()).collect()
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
    /// Whether the entry keeps its value on the device on `platform` (`None` where device
    /// entries do not hold).
    pub fn on_device(&self, platform: Option<&str>) -> bool {
        platform.is_some() && self.is_device()
    }

    /// Whether the entry is declared `"scope": "device"`, wherever device entries hold.
    fn is_device(&self) -> bool {
        self.scope.as_deref() == Some(DEVICE_SCOPE)
    }

    /// The default on `platform`: the platform's own for a device entry that has one.
    fn default_on(&self, platform: Option<&str>) -> &Value {
        let own = || self.platform_default.as_ref()?.get(platform?);
        if self.on_device(platform) { own().unwrap_or(&self.default) } else { &self.default }
    }

    /// Why `scope` and `platformDefault` cannot stand as they are.
    fn check_scope(&self) -> std::result::Result<(), String> {
        match self.scope.as_deref() {
            None => {
                return match self.platform_default {
                    Some(_) => Err("`platformDefault` vale solo con \"scope\": \"device\"".into()),
                    None => Ok(()),
                }
            }
            Some(DEVICE_SCOPE) => {}
            Some(_) => return Err("`scope` può essere solo \"device\"".into()),
        }
        if self.kind == SettingType::Marks {
            return Err("`scope` non vale per il tipo `marks`".into());
        }
        let Some(by_platform) = &self.platform_default else { return Ok(()) };
        let by_platform = by_platform
            .as_object()
            .filter(|m| !m.is_empty())
            .ok_or("`platformDefault` deve essere un oggetto da piattaforma a valore, con almeno una piattaforma")?;
        for (platform, value) in by_platform {
            if !KNOWN_PLATFORMS.contains(&platform.as_str()) {
                return Err(format!("`platformDefault` ha una piattaforma sconosciuta «{platform}» (valgono {})", KNOWN_PLATFORMS.join(", ")));
            }
            self.check_value(value, &[]).map_err(|e| format!("`platformDefault` di «{platform}» {e}"))?;
        }
        Ok(())
    }

    /// Why `option` cannot be an element of this `marks` entry.
    fn check_option(&self, option: &MarkOption) -> std::result::Result<(), String> {
        if !is_mark_id(&option.id) {
            return Err(format!("l'id di un elemento ha da 1 a {MAX_MARK_ID} caratteri tra minuscole, cifre e trattini"));
        }
        if !is_option_label(&option.label) {
            return Err(format!(
                "l'elemento «{}» vuole un'etichetta di massimo {MAX_OPTION_LABEL} caratteri, con una lettera o una cifra, spazi singoli, senza a capo né caratteri nascosti",
                option.id
            ));
        }
        if !self.groups.iter().any(|g| g.id == option.group) {
            return Err(format!("l'elemento «{}» è in un gruppo non dichiarato", option.id));
        }
        Ok(())
    }

    /// The saved marks of this entry that still hold with the list `options`: "yes" or "no",
    /// on an element of the list that is not read-only.
    fn marks_kept(&self, saved: Option<&Value>, options: &[MarkOption]) -> Map<String, Value> {
        let markable = markable(options);
        saved
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter(|(id, mark)| matches!(mark.as_str(), Some("yes" | "no")) && markable.contains(id.as_str()))
            .map(|(id, mark)| (id.clone(), mark.clone()))
            .collect()
    }

    /// The saved marks a write of this entry leaves as they are: those of the elements that
    /// cannot be marked now (not in the list, read-only, of a group no longer declared), which
    /// whoever writes was never given. Only the well written ones; at most `room`, the first by
    /// id (the order of a JSON map).
    fn marks_hidden(&self, saved: Option<&Value>, options: &[MarkOption], room: usize) -> Map<String, Value> {
        let markable = markable(options);
        saved
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter(|(id, mark)| is_mark(id, mark) && !markable.contains(id.as_str()))
            .take(room)
            .map(|(id, mark)| (id.clone(), mark.clone()))
            .collect()
    }

    /// The marks of this entry as they are read: those that still hold with the list, and
    /// none at all if they leave a group under its minimum.
    fn marks_read(&self, saved: Option<&Value>, list: &[MarkOption]) -> Map<String, Value> {
        let marks = self.marks_kept(saved, list);
        if self.under_minimum(list, &marks).is_some() { Map::new() } else { marks }
    }

    /// The first group that `marks` would leave under its minimum: fewer elements not marked
    /// "no" than `min`, or than the group has when it has fewer. A read-only element is never
    /// marked, so it counts among those left.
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
        self.check_scope()?;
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
    // Measured on every platform, each with its own defaults.
    let platforms = std::iter::once(None).chain(KNOWN_PLATFORMS.iter().map(|p| Some(*p)));
    let defaults = platforms
        .map(|p| serde_json::to_vec(&values_on(settings, None, None, None, p)).map(|bytes| bytes.len()).unwrap_or(usize::MAX))
        .max()
        .unwrap_or(0);
    if defaults > MAX_DEFAULTS_BYTES {
        return Err(format!("i valori predefiniti delle impostazioni occupano troppo spazio (max {} KB in tutto)", MAX_DEFAULTS_BYTES / 1024));
    }
    Ok(())
}

/// The pages of a skill's settings: 1 to `MAX_PAGES`, each with a valid id, said once, a short
/// label and at least one entry; every `page` of an entry names one of them.
pub fn check_pages(pages: Option<&[SettingsPage]>, settings: &[Setting]) -> std::result::Result<(), String> {
    if pages.is_some_and(<[SettingsPage]>::is_empty) {
        return Err(format!("`settingsPages` deve avere da 1 a {MAX_PAGES} pagine"));
    }
    let pages = pages.unwrap_or_default();
    if pages.len() > MAX_PAGES {
        return Err(format!("troppe pagine delle impostazioni (max {MAX_PAGES})"));
    }
    for (i, p) in pages.iter().enumerate() {
        if !is_valid_id(&p.id) {
            return Err(format!("id di una pagina delle impostazioni non valido: «{}»", p.id));
        }
        if pages[..i].iter().any(|other| other.id == p.id) {
            return Err(format!("la pagina «{}» è dichiarata due volte", p.id));
        }
        if !is_plain_text(&p.label, MAX_LABEL) {
            return Err(format!("la pagina «{}» vuole un'etichetta di massimo {MAX_LABEL} caratteri", p.id));
        }
    }
    for s in settings {
        if let Some(page) = &s.page {
            if !pages.iter().any(|p| &p.id == page) {
                return Err(format!("impostazione «{}»: la pagina «{page}» non è dichiarata in `settingsPages`", s.id));
            }
        }
    }
    if let Some(empty) = pages.iter().find(|p| !settings.iter().any(|s| s.page.as_ref() == Some(&p.id))) {
        return Err(format!("la pagina «{}» non ha nessuna impostazione", empty.id));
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
fn read_value(setting: &Setting, saved: Option<&Value>, lists: Option<&Value>, platform: Option<&str>) -> Value {
    if setting.kind != SettingType::Marks {
        return saved.filter(|v| setting.check_value(v, &[]).is_ok()).unwrap_or(setting.default_on(platform)).clone();
    }
    Value::Object(setting.marks_read(saved, &options(setting, lists)))
}

/// What does not fit one document of the store is refused here, with the entry's name, and
/// not by the store with a message that says nothing of the settings.
fn fits_document(doc: &Map<String, Value>) -> bool {
    fits_documents(doc, &Map::new())
}

/// The same, for the two documents of the values (`main` and the device's) counted together.
fn fits_documents(main: &Map<String, Value>, device: &Map<String, Value>) -> bool {
    let size = |doc: &Map<String, Value>| if doc.is_empty() { Ok(0) } else { serde_json::to_vec(doc).map(|b| b.len()) };
    matches!((size(main), size(device)), (Ok(a), Ok(b)) if a + b <= MAX_DOC_BYTES)
}

/// The saved value of an entry as it stays in the document when another entry is written:
/// as it is if it still passes the checks, otherwise gone. The saved marks stay even when the
/// list does not have their elements now (it may be on its way from another device, or cut
/// short by a page that did not load): they are pruned when read, never by a write elsewhere.
fn kept_value(setting: &Setting, saved: &Value) -> Option<Value> {
    let keeps = match setting.kind {
        SettingType::Marks => saved.as_object().is_some_and(|marks| {
            marks.len() <= MAX_MARK_OPTIONS && marks.iter().all(|(id, mark)| is_mark(id, mark))
        }),
        _ => setting.check_value(saved, &[]).is_ok(),
    };
    keeps.then(|| saved.clone())
}

/// I valori di tutte le voci dichiarate: quello salvato se supera i controlli, altrimenti
/// il predefinito. Ciò che è salvato ma non è dichiarato non esce. `lists`: the document of
/// the lists of the `marks` entries.
pub fn values(settings: &[Setting], stored: Option<&Value>, lists: Option<&Value>) -> Map<String, Value> {
    values_on(settings, stored, None, lists, None)
}

/// The values of all the entries on `platform` (`None` where device entries do not hold, as
/// `values`): a device entry is read only from `device` (its document in `local`), every other
/// entry only from `stored` (`_impostazioni/main`). What the other place holds does not count.
pub fn values_on(settings: &[Setting], stored: Option<&Value>, device: Option<&Value>, lists: Option<&Value>, platform: Option<&str>) -> Map<String, Value> {
    let (stored, device) = (stored.and_then(Value::as_object), device.and_then(Value::as_object));
    settings
        .iter()
        .map(|s| {
            let place = if s.on_device(platform) { device } else { stored };
            (s.id.clone(), read_value(s, place.and_then(|doc| doc.get(&s.id)), lists, platform))
        })
        .collect()
}

/// The document a write changes: `main`, or the device's.
#[derive(Debug, PartialEq)]
pub enum Written {
    Main(Map<String, Value>),
    Device(Map<String, Value>),
}

/// The entries of one place as they stay when another entry is written: declared there, and
/// still valid.
fn kept_in(settings: &[Setting], stored: Option<&Value>, device_place: bool, platform: Option<&str>) -> Map<String, Value> {
    let Some(saved) = stored.and_then(Value::as_object) else { return Map::new() };
    settings
        .iter()
        .filter(|s| s.on_device(platform) == device_place)
        .filter_map(|s| Some((s.id.clone(), kept_value(s, saved.get(&s.id)?)?)))
        .collect()
}

/// Il documento da salvare dopo aver scritto `value` nella voce `id`: le voci già scelte
/// (dichiarate e ancora valide) più questa. Le voci mai toccate non ci entrano: per loro
/// continua a valere il predefinito del manifest, anche se una versione nuova lo cambia.
/// Rifiuta una voce non dichiarata e un valore che non supera i controlli.
pub fn with_value(settings: &[Setting], stored: Option<&Value>, lists: Option<&Value>, id: &str, value: Value) -> Result<Map<String, Value>> {
    match with_value_on(settings, stored, None, lists, None, id, value)? {
        Written::Main(doc) | Written::Device(doc) => Ok(doc),
    }
}

/// As `with_value`, on `platform`: a device entry gives its document in `local` (the device
/// entries already chosen, plus this one) and leaves `main` alone; a normal entry gives
/// `main`, where a key left by a device entry stays as it was (that document travels: on
/// Windows, or after a later version, the entry may be a normal one again). The values of both
/// places together must fit one document, that key counted too. A `marks` entry is saved as
/// `value` plus the saved marks it cannot reach (`marks_hidden`), `MAX_MARK_OPTIONS` in all.
pub fn with_value_on(
    settings: &[Setting],
    stored: Option<&Value>,
    device: Option<&Value>,
    lists: Option<&Value>,
    platform: Option<&str>,
    id: &str,
    mut value: Value,
) -> Result<Written> {
    let setting = settings
        .iter()
        .find(|s| s.id == id)
        .ok_or_else(|| Error::Invalid(format!("La skill non ha dichiarato l'impostazione «{id}»")))?;
    let list = options(setting, lists);
    setting.check_value(&value, &list).map_err(|e| Error::Invalid(format!("Impostazione «{id}»: {e}")))?;
    if let (SettingType::Marks, Value::Object(marks)) = (setting.kind, &mut value) {
        let room = MAX_MARK_OPTIONS - marks.len();
        marks.extend(setting.marks_hidden(stored.and_then(|doc| doc.get(id)), &list, room));
    }
    let on_device = setting.on_device(platform);
    // Every declared entry still valid, the keys device entries left in `main` included.
    let mut main: Map<String, Value> = match stored.and_then(Value::as_object) {
        Some(saved) => settings.iter().filter_map(|s| Some((s.id.clone(), kept_value(s, saved.get(&s.id)?)?))).collect(),
        None => Map::new(),
    };
    let mut mine = kept_in(settings, device, true, platform);
    if on_device { &mut mine } else { &mut main }.insert(setting.id.clone(), value);
    if !fits_documents(&main, &mine) {
        return Err(Error::Invalid(format!("Impostazione «{id}»: i valori di questa skill occupano troppo spazio in tutto (max {} KB)", MAX_DOC_BYTES / 1024)));
    }
    Ok(if on_device { Written::Device(mine) } else { Written::Main(main) })
}

/// What a change of `scope` left in the device document, to take away when a version is
/// installed: the document without the keys that are not device entries now, `Some(None)`
/// when nothing is left in it, `None` when there is nothing to take away. Only `local` is
/// cleaned: a key left in `main` by an entry that moved to the device is never written from
/// here (that document travels), is ignored when reading, and counts again if a later version
/// makes the entry a normal one.
pub fn misplaced(settings: &[Setting], device: Option<&Value>) -> Option<Option<Map<String, Value>>> {
    let is_device = |id: &str| settings.iter().any(|s| s.id == id && s.is_device());
    device.and_then(Value::as_object).filter(|doc| doc.keys().any(|k| !is_device(k))).map(|doc| {
        let kept: Map<_, _> = doc.iter().filter(|(k, _)| is_device(k)).map(|(k, v)| (k.clone(), v.clone())).collect();
        (!kept.is_empty()).then_some(kept)
    })
}

/// The document of the lists to save after `list` becomes the list of the `marks` entry `id`;
/// `None` when it is the saved one already, so nothing is written. All or nothing: one
/// element that does not pass refuses the whole list. `stored`: the saved values, whose marks
/// must not be left under a group's minimum; `lists`: the saved lists.
pub fn with_options(settings: &[Setting], stored: Option<&Value>, lists: Option<&Value>, id: &str, list: &Value) -> Result<Option<Map<String, Value>>> {
    let is_marks = |s: &&Setting| s.kind == SettingType::Marks;
    let setting = settings
        .iter()
        .filter(is_marks)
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
        // Two rows that read the same in one group cannot be told apart.
        if new.iter().any(|other: &MarkOption| other.group == option.group && other.label == option.label) {
            return Err(bad(format!("nel gruppo «{}» due elementi hanno la stessa etichetta, «{}»", option.group, option.label)));
        }
        new.push(option);
    }
    let saved_list = serde_json::to_value(&new)?;
    if serde_json::to_vec(&saved_list)?.len() > MAX_OPTIONS_BYTES {
        return Err(bad(format!("l'elenco occupa troppo spazio (max {} KB)", MAX_OPTIONS_BYTES / 1024)));
    }
    let old = options(setting, lists);
    if new == old {
        return Ok(None);
    }
    // The marks as they are read today (none, if they are already under a minimum: then
    // there is nothing the new list could spoil) must not be left under a minimum by it.
    let marks = Value::Object(setting.marks_read(stored.and_then(|doc| doc.get(id)), &old));
    if let Some(group) = setting.under_minimum(&new, &setting.marks_kept(Some(&marks), &new)) {
        return Err(bad(minimum_message(group)));
    }
    // The lists of the other entries stay, checked again as at every reading.
    let mut doc: Map<String, Value> = settings
        .iter()
        .filter(is_marks)
        .filter(|s| s.id != id)
        .filter_map(|s| Some((s.id.clone(), serde_json::to_value(options(s, lists)).ok()?)))
        .filter(|(_, list)| list.as_array().is_some_and(|l| !l.is_empty()))
        .collect();
    doc.insert(setting.id.clone(), saved_list);
    if !fits_document(&doc) {
        return Err(bad(format!("gli elenchi di questa skill occupano troppo spazio in tutto (max {} KB)", MAX_DOC_BYTES / 1024)));
    }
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

    // Every wrong declaration of a `marks` entry makes the manifest invalid.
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
        assert!(with_options(&marks(), None, Some(&doc), "stores", &list()).unwrap().is_none(), "unchanged: nothing to write");
        let grown = json!([{ "id": "61", "label": "Shop one", "group": "keys" }, { "id": "47", "label": "Shop two", "group": "keys" }]);
        assert_eq!(Value::Object(with_options(&marks(), None, Some(&doc), "stores", &grown).unwrap().unwrap()), json!({ "stores": grown }));
        // An empty list is a list.
        assert_eq!(Value::Object(with_options(&marks(), None, Some(&doc), "stores", &json!([])).unwrap().unwrap()), json!({ "stores": [] }));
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
        let many = |n: usize| -> Value { (0..n).map(|i| json!({ "id": format!("s{i}"), "label": format!("Shop {i}"), "group": "keys" })).collect() };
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
            ("label of signs only", one(json!({ "label": "—·—" }))),
            ("label that only looks empty", one(json!({ "label": "\u{E0100}\u{180B}" }))),
            ("label with a character that cannot be seen", one(json!({ "label": "Store\u{E0100}" }))),
            ("label with wide spaces that fake a line", one(json!({ "label": format!("Shop{}Update the app", "\u{3000}".repeat(40)) }))),
            ("label with two spaces in a row", one(json!({ "label": "Shop  one" }))),
            ("label that starts with a space", one(json!({ "label": " Shop one" }))),
            ("label with a pile of combining marks", one(json!({ "label": format!("S{}", "\u{0301}".repeat(79)) }))),
            ("the label of another element of the group", one(json!({ "label": "Store A", "group": "pc" }))),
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
        // Names as shops write them, and the same label in another group.
        for label in ["K4G", "eww.gg", "2game.com", "Gamers-Outlet.net", "Xbox Series X|S", "Città & caffè", "PS Store IT", "Store A"] {
            with_options(&marks(), None, None, "stores", &one(json!({ "label": label }))).unwrap_or_else(|e| panic!("{label}: {e}"));
        }
        // 500 elements with the longest labels do not fit the saved list.
        let heavy: Value = (0..MAX_MARK_OPTIONS).map(|i| json!({ "id": format!("s{i}"), "label": format!("{}{i:03}", "漢".repeat(77)), "group": "keys" })).collect();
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
        let error = with_options(&marks(), Some(&saved), Some(&lists), "stores", &only_a).unwrap_err().to_string();
        assert!(error.contains("«PC stores»"), "{error}");
        with_options(&marks(), None, Some(&lists), "stores", &only_a).unwrap();
        // Marks already under a minimum (the skill added `min` in a new version, or two
        // devices wrote one document each) read as none: the skill can still give its list.
        let under = json!({ "stores": { "store-a": "no", "store-b": "no" } });
        assert_eq!(Value::Object(values(&marks(), Some(&under), Some(&lists))), json!({ "stores": {} }));
        assert!(with_options(&marks(), Some(&under), Some(&lists), "stores", &list()).unwrap().is_none(), "the same list: nothing to write");
        with_options(&marks(), Some(&under), Some(&lists), "stores", &only_a).unwrap();
        // A read-only element is never marked "no", so it counts among those left.
        let fixed = json!([{ "id": "store-a", "label": "Store A", "group": "pc", "readOnly": true }, { "id": "store-b", "label": "Store B", "group": "pc" }]);
        let with_fixed = Value::Object(with_options(&marks(), None, None, "stores", &fixed).unwrap().unwrap());
        with_value(&marks(), None, Some(&with_fixed), "stores", json!({ "store-b": "no" })).unwrap();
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
        // The marks of elements the list no longer has do not come out.
        let fewer = json!({ "stores": [{ "id": "store-a", "label": "Store A", "group": "pc" }] });
        let before = json!({ "stores": { "store-a": "yes", "61": "no" } });
        assert_eq!(Value::Object(values(&marks(), Some(&before), Some(&fewer))), json!({ "stores": { "store-a": "yes" } }));
    }

    /// Writes `value` in the marks over `before` with the list `lists`: the saved marks after,
    /// and the marks as they are read back, which must be what was written.
    fn write_marks(settings: &[Setting], before: Value, lists: &Value, value: Value) -> Value {
        let doc = Value::Object(with_value(settings, Some(&json!({ "stores": before })), Some(lists), "stores", value.clone()).unwrap());
        assert_eq!(values(settings, Some(&doc), Some(lists))["stores"], value, "read back as written");
        doc["stores"].clone()
    }

    // After an import on a new device the list may not have yet all the elements of the marks:
    // a write leaves the marks of the missing ones, and they come out again with the whole list.
    #[test]
    fn marks_hidden_not_in_list() {
        let before = json!({ "store-a": "yes", "61": "no", "77": "yes" });
        let after = write_marks(&marks(), before, &lists(), json!({ "store-a": "yes", "store-b": "no", "61": "no" }));
        assert_eq!(after, json!({ "store-a": "yes", "store-b": "no", "61": "no", "77": "yes" }));
        let mut whole = list();
        whole.as_array_mut().unwrap().push(json!({ "id": "77", "label": "Shop two", "group": "keys" }));
        let whole = Value::Object(with_options(&marks(), Some(&json!({ "stores": after })), Some(&lists()), "stores", &whole).unwrap().unwrap());
        assert_eq!(values(&marks(), Some(&json!({ "stores": after })), Some(&whole))["stores"], after);
    }

    // A new version of the skill makes an element read-only: its mark waits, whatever is written.
    #[test]
    fn marks_hidden_read_only() {
        let after = write_marks(&marks(), json!({ "console-store": "no", "61": "no" }), &lists(), json!({ "61": "yes" }));
        assert_eq!(after, json!({ "console-store": "no", "61": "yes" }));
    }

    // A new version of the skill takes a group away, or changes its id: the saved list still has
    // the elements of the old one, which do not count, and their marks wait.
    #[test]
    fn marks_hidden_group_gone() {
        let settings = manifest(stores(json!({ "groups": [{ "id": "pc", "label": "PC stores", "min": 1 }] }))).unwrap().settings;
        let after = write_marks(&settings, json!({ "store-a": "no", "61": "no" }), &lists(), json!({ "store-b": "no" }));
        assert_eq!(after, json!({ "store-b": "no", "61": "no" }));
    }

    // A skill that reads the marks and writes them back with one more, as the guide teaches.
    #[test]
    fn marks_hidden_get_then_set() {
        let saved = json!({ "stores": { "61": "no", "77": "yes", "console-store": "yes" } });
        let mut read = values(&marks(), Some(&saved), Some(&lists()))["stores"].clone();
        assert_eq!(read, json!({ "61": "no" }));
        read["store-a"] = json!("yes");
        let after = write_marks(&marks(), saved["stores"].clone(), &lists(), read);
        assert_eq!(after, json!({ "61": "no", "store-a": "yes", "77": "yes", "console-store": "yes" }));
    }

    // Writing no marks takes away those of the elements in the list, not the others.
    #[test]
    fn marks_hidden_empty_write() {
        let after = write_marks(&marks(), json!({ "store-a": "yes", "61": "no", "77": "yes" }), &lists(), json!({}));
        assert_eq!(after, json!({ "77": "yes" }));
        assert_eq!(write_marks(&marks(), json!({ "store-a": "yes" }), &lists(), json!({})), json!({}));
    }

    // Writing what was just read changes nothing.
    #[test]
    fn marks_hidden_same_write() {
        let before = json!({ "store-a": "yes", "61": "no", "77": "yes", "console-store": "no" });
        let read = values(&marks(), Some(&json!({ "stores": before })), Some(&lists()))["stores"].clone();
        assert_eq!(write_marks(&marks(), before.clone(), &lists(), read), before);
    }

    // What is saved may come from a backup: a hidden mark written badly goes, the good one next
    // to it stays. Marks that are not a map at all count as none.
    #[test]
    fn marks_hidden_broken() {
        let before = json!({ "77": "yes", "78": "maybe", "79": true, "Bad id": "no", "": "no", "x".repeat(65): "yes" });
        assert_eq!(write_marks(&marks(), before, &lists(), json!({ "61": "no" })), json!({ "61": "no", "77": "yes" }));
        assert_eq!(write_marks(&marks(), json!("broken"), &lists(), json!({ "61": "no" })), json!({ "61": "no" }));
    }

    // At most 500 marks are saved for an entry, the hidden ones counted: over that the whole
    // entry would be dropped by the next write of another one (`kept_value`). A mark just
    // written never goes; of the hidden ones the first by id stay, however they were saved.
    #[test]
    fn marks_hidden_limit() {
        let hidden = |n: usize| -> Vec<String> { (0..n).map(|i| format!("h{i:03}")).collect() };
        let saved = |ids: &[String]| Value::Object(ids.iter().map(|id| (id.clone(), json!("no"))).collect());
        let written = json!({ "store-a": "yes", "61": "no" });
        // 498 hidden and 2 written: 500, and all stay, also when another entry is written.
        let full = write_marks(&marks(), saved(&hidden(MAX_MARK_OPTIONS - 2)), &lists(), written.clone());
        assert_eq!(full.as_object().unwrap().len(), MAX_MARK_OPTIONS);
        assert_eq!(kept_value(&marks()[0], &full), Some(full.clone()));
        // Two too many: the last two by id go, in whatever order they were saved.
        let mut ids = hidden(MAX_MARK_OPTIONS);
        let over = write_marks(&marks(), saved(&ids), &lists(), written.clone());
        assert_eq!(over, full);
        ids.reverse();
        assert_eq!(write_marks(&marks(), saved(&ids), &lists(), written), full);
        // 500 written leave no room for the hidden ones.
        let elements: Value = (0..MAX_MARK_OPTIONS).map(|i| json!({ "id": format!("s{i}"), "label": format!("S{i}"), "group": "keys" })).collect();
        let many = Value::Object(with_options(&marks(), None, None, "stores", &elements).unwrap().unwrap());
        let all = Value::Object((0..MAX_MARK_OPTIONS).map(|i| (format!("s{i}"), json!("yes"))).collect());
        assert_eq!(write_marks(&marks(), json!({ "h000": "no" }), &many, all.clone()), all);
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
        let second = Value::Object(with_options(&settings, None, Some(&first), "others", &json!([{ "id": "61", "label": "Shop one", "group": "keys" }])).unwrap().unwrap());
        assert_eq!(second["stores"], list());
        assert_eq!(options(&settings[6], Some(&second)).len(), 1);
        let saved = json!({ "saluto": "salve" });
        let doc = Value::Object(with_value(&settings, Some(&saved), Some(&second), "stores", json!({ "61": "yes" })).unwrap());
        assert_eq!(doc, json!({ "saluto": "salve", "stores": { "61": "yes" } }));
        let then = Value::Object(with_value(&settings, Some(&doc), Some(&second), "soglia", json!(12)).unwrap());
        assert_eq!(then, json!({ "saluto": "salve", "stores": { "61": "yes" }, "soglia": 12 }));
        // Writing another entry leaves the saved marks as they are, also those of elements
        // the list does not have now (it may be cut short, or still on its way from another
        // device): they are pruned when read. What is not marks at all goes.
        let stale = json!({ "stores": { "61": "yes", "gone": "no" }, "others": { "gone": "forse" } });
        let written = Value::Object(with_value(&settings, Some(&stale), Some(&second), "saluto", json!("ciao")).unwrap());
        assert_eq!(written, json!({ "stores": { "61": "yes", "gone": "no" }, "saluto": "ciao" }));
        assert_eq!(values(&settings, Some(&written), Some(&second))["stores"], json!({ "61": "yes" }));
        let none = Value::Object(with_value(&settings, Some(&stale), None, "saluto", json!("ciao")).unwrap());
        assert_eq!(none["stores"], json!({ "61": "yes", "gone": "no" }), "without the list the marks wait");
    }

    // The lists of a skill share one document, and so do its values: what would not fit is
    // refused with the entry's name, not by the store.
    #[test]
    fn marks_fit_one_document() {
        let three: Value = (0..3).flat_map(|i| stores(json!({ "id": format!("stores{i}") })).as_array().unwrap().clone()).collect();
        let settings = manifest(three).unwrap().settings;
        let heavy: Value = (0..450).map(|i| json!({ "id": format!("s{i}"), "label": format!("{}{i:03}", "è".repeat(77)), "group": "keys" })).collect();
        let one = Value::Object(with_options(&settings, None, None, "stores0", &heavy).unwrap().unwrap());
        let two = Value::Object(with_options(&settings, None, Some(&one), "stores1", &heavy).unwrap().unwrap());
        let error = with_options(&settings, None, Some(&two), "stores2", &heavy).unwrap_err().to_string();
        assert!(error.contains("stores2") && error.contains("in tutto"), "{error}");
        // The values: entries of 500 marks with the longest ids, one after the other, until
        // one more would not fit.
        let twenty: Value = (0..MAX_SETTINGS).flat_map(|i| stores(json!({ "id": format!("stores{i}") })).as_array().unwrap().clone()).collect();
        let settings = manifest(twenty).unwrap().settings;
        let ids: Vec<String> = (0..MAX_MARK_OPTIONS).map(|i| format!("{i:0>64}")).collect();
        let list: Value = ids.iter().enumerate().map(|(i, id)| json!({ "id": id, "label": format!("S{i}"), "group": "keys" })).collect();
        let lists = Value::Object((0..MAX_SETTINGS).map(|i| (format!("stores{i}"), list.clone())).collect());
        let all = Value::Object(ids.iter().map(|id| (id.clone(), json!("no"))).collect());
        let mut saved = Value::Object(with_value(&settings, None, Some(&lists), "stores0", all.clone()).unwrap());
        let refused = (1..MAX_SETTINGS).find_map(|i| match with_value(&settings, Some(&saved), Some(&lists), &format!("stores{i}"), all.clone()) {
            Ok(doc) => {
                saved = Value::Object(doc);
                None
            }
            Err(e) => Some(e.to_string()),
        });
        let error = refused.expect("twenty entries of 500 marks do not fit one document");
        assert!(error.contains("in tutto"), "{error}");
    }

    /// A manifest that may use `scope`: it declares the app version that knows it.
    fn device_manifest(settings: Value) -> std::result::Result<Manifest, String> {
        let m: Manifest = serde_json::from_value(json!({
            "id": "prova", "name": "Prova", "version": "1.0.0", "minAppVersion": "0.1.6", "settings": settings
        }))
        .map_err(|e| e.to_string())?;
        m.validate().map_err(|e| e.to_string())?;
        Ok(m)
    }

    fn swipe() -> Value {
        json!({ "id": "swipe", "type": "boolean", "label": "Swipe", "default": false, "scope": "device", "platformDefault": { "android": true } })
    }

    fn with_soglia() -> Vec<Setting> {
        device_manifest(json!([swipe(), { "id": "soglia", "type": "number", "label": "Soglia", "default": 5, "min": 0, "max": 50 }])).unwrap().settings
    }

    // A device entry with a default per platform is a valid declaration.
    #[test]
    fn device_declaration() {
        let m = device_manifest(json!([swipe()])).unwrap();
        assert_eq!(m.settings[0].scope.as_deref(), Some("device"));
        // Written back as it came: the manifest saved at install keeps both fields.
        let saved = serde_json::to_value(&m.settings[0]).unwrap();
        assert_eq!(saved["scope"], "device");
        assert_eq!(saved["platformDefault"], json!({ "android": true }));
        // And an entry without them gains nothing.
        let plain = serde_json::to_value(&manifest(una_per_tipo()).unwrap().settings[0]).unwrap();
        assert!(plain.get("scope").is_none() && plain.get("platformDefault").is_none());
    }

    // Each wrong use of `scope` and `platformDefault` is refused, saying what to fix.
    #[test]
    fn device_declarations_refused() {
        let entry = |extra: Value| {
            let mut e = json!({ "id": "voce", "type": "boolean", "label": "Voce", "default": false });
            e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            device_manifest(json!([e])).unwrap_err()
        };
        let cases = [
            (json!({ "scope": "boh" }), "`scope` può essere solo \"device\""),
            (json!({ "scope": "Device" }), "`scope` può essere solo \"device\""),
            (json!({ "platformDefault": { "android": true } }), "`platformDefault` vale solo con \"scope\": \"device\""),
            (json!({ "scope": "device", "platformDefault": { "ios": true } }), "piattaforma sconosciuta «ios»"),
            (json!({ "scope": "device", "platformDefault": { "Android": true } }), "piattaforma sconosciuta «Android»"),
            (json!({ "scope": "device", "platformDefault": {} }), "almeno una piattaforma"),
            (json!({ "scope": "device", "platformDefault": [true] }), "almeno una piattaforma"),
            (json!({ "scope": "device", "platformDefault": { "android": "sì" } }), "`platformDefault` di «android» deve essere vero o falso"),
        ];
        for (extra, expected) in cases {
            let error = entry(extra.clone());
            assert!(error.contains(expected), "{extra}: {error}");
            assert!(error.contains("impostazione «voce»"), "{error}");
        }
        let marks = json!({ "id": "negozi", "type": "marks", "label": "Negozi", "scope": "device", "groups": [{ "id": "g", "label": "G" }] });
        let error = device_manifest(json!([marks])).unwrap_err();
        assert!(error.contains("`scope` non vale per il tipo `marks`"), "{error}");
    }

    // `scope` asks for an app that knows it: older apps would make the entry travel.
    #[test]
    fn device_needs_app_version() {
        let with = |min: Option<&str>, extra: Value| {
            let mut m = json!({ "id": "prova", "name": "Prova", "version": "1.0.0", "settings": [extra] });
            if let Some(min) = min {
                m["minAppVersion"] = json!(min);
            }
            serde_json::from_value::<Manifest>(m).unwrap().validate().map_err(|e| e.to_string())
        };
        for min in [None, Some("0.1.5"), Some("0.1")] {
            let error = with(min, swipe()).unwrap_err();
            assert!(error.contains("`scope` vuole \"minAppVersion\" almeno \"0.1.6\""), "{min:?}: {error}");
        }
        for min in ["0.1.6", "0.2", "1.0.0"] {
            with(Some(min), swipe()).unwrap();
        }
        // `platformDefault` alone is refused for the scope, before the version.
        let alone = json!({ "id": "vv", "type": "boolean", "label": "V", "default": false, "platformDefault": { "linux": true } });
        assert!(with(None, alone).unwrap_err().contains("`platformDefault`"));
    }

    // The default of a device entry is the platform's when the manifest gives one.
    #[test]
    fn device_default_per_platform() {
        let settings = with_soglia();
        assert_eq!(values_on(&settings, None, None, None, Some("android"))["swipe"], json!(true));
        assert_eq!(values_on(&settings, None, None, None, Some("linux"))["swipe"], json!(false));
        // Where device entries do not hold (Windows) only `default` counts.
        assert_eq!(values_on(&settings, None, None, None, None)["swipe"], json!(false));
        assert_eq!(values(&settings, None, None)["swipe"], json!(false));
    }

    // A device entry is read only from the device document, a normal one only from `main`:
    // what the other place holds, from another device or an older version, does not count.
    #[test]
    fn device_read_one_place() {
        let settings = with_soglia();
        let main = json!({ "swipe": true, "soglia": 7 });
        let device = json!({ "swipe": false, "soglia": 9 });
        let read = values_on(&settings, Some(&main), Some(&device), None, Some("android"));
        assert_eq!(read["swipe"], json!(false));
        assert_eq!(read["soglia"], json!(7));
        let without = values_on(&settings, Some(&main), None, None, Some("android"));
        assert_eq!(without["swipe"], json!(true), "the platform default, not main's value");
        // Not valid: the platform default.
        let bad = json!({ "swipe": "sì" });
        assert_eq!(values_on(&settings, None, Some(&bad), None, Some("android"))["swipe"], json!(true));
        // Where device entries do not hold, the entry is normal and lives in `main`.
        let windows = values_on(&settings, Some(&main), Some(&device), None, None);
        assert_eq!((windows["swipe"].clone(), windows["soglia"].clone()), (json!(true), json!(7)));
    }

    // Writing a device entry gives the device document alone; a normal entry gives `main`,
    // with the keys device entries left there untouched.
    #[test]
    fn device_written_one_place() {
        let settings = with_soglia();
        let main = json!({ "swipe": true, "soglia": 7, "vecchia": 1 });
        let device = json!({ "swipe": true, "soglia": 9 });
        let Written::Device(doc) = with_value_on(&settings, Some(&main), Some(&device), None, Some("linux"), "swipe", json!(false)).unwrap() else {
            panic!("a device entry writes the device document")
        };
        assert_eq!(Value::Object(doc), json!({ "swipe": false }));
        let Written::Main(doc) = with_value_on(&settings, Some(&main), Some(&device), None, Some("linux"), "soglia", json!(8)).unwrap() else {
            panic!("a normal entry writes main")
        };
        // The key a device entry left in `main` stays as it was: that document travels, and the
        // key is ignored here but counts where the entry is a normal one (Windows, a later version).
        assert_eq!(Value::Object(doc), json!({ "swipe": true, "soglia": 8 }));
        // The same checks as any entry.
        assert!(with_value_on(&settings, None, None, None, Some("linux"), "swipe", json!(1)).is_err());
        assert!(with_value_on(&settings, None, None, None, Some("linux"), "altra", json!(true)).is_err());
        // Where device entries do not hold: `main`, as today.
        let Written::Main(doc) = with_value_on(&settings, Some(&main), None, None, None, "swipe", json!(false)).unwrap() else {
            panic!("main on Windows")
        };
        assert_eq!(Value::Object(doc), json!({ "swipe": false, "soglia": 7 }));
    }

    // The values of a skill fit one document counting both places together.
    #[test]
    fn device_size_both_places() {
        let long = |n: usize| (0..MAX_ITEMS).map(|i| json!(format!("{n}-{i}-{}", "è".repeat(190)))).collect::<Vec<_>>();
        let lista = |id: &str, device: bool| {
            let mut e = json!({ "id": id, "type": "list", "label": id, "default": [] });
            if device {
                e["scope"] = json!("device");
            }
            e
        };
        let settings = device_manifest(json!([lista("aa", false), lista("bb", false), lista("cc", true), lista("dd", true)])).unwrap().settings;
        let main = json!({ "aa": long(1), "bb": long(2) });
        let device = json!({ "cc": long(3) });
        let refused = with_value_on(&settings, Some(&main), Some(&device), None, Some("linux"), "dd", json!(long(4)));
        let error = refused.expect_err("four long lists do not fit one document").to_string();
        assert!(error.contains("in tutto"), "{error}");
    }

    // The defaults are measured on every platform, each with its own.
    #[test]
    fn device_defaults_size() {
        let big: Vec<Value> = (0..MAX_ITEMS).map(|i| json!(format!("{i}{}", "x".repeat(150)))).collect();
        let entry = json!({ "id": "ll", "type": "list", "label": "L", "default": [], "scope": "device", "platformDefault": { "android": big } });
        let error = device_manifest(json!([entry])).unwrap_err();
        assert!(error.contains("occupano troppo spazio"), "{error}");
    }

    // What a change of `scope` left in the other place goes; nothing is written when nothing
    // was left.
    #[test]
    fn device_misplaced() {
        let settings = with_soglia();
        assert_eq!(misplaced(&settings, Some(&json!({ "swipe": true }))), None, "nothing to take away");
        assert_eq!(misplaced(&settings, None), None);
        let left = misplaced(&settings, Some(&json!({ "swipe": false, "soglia": 9, "via": 1 })));
        assert_eq!(left.map(|d| d.map(Value::Object)), Some(Some(json!({ "swipe": false }))));
        assert_eq!(misplaced(&settings, Some(&json!({ "soglia": 9 }))), Some(None), "an empty device document goes");
    }

    fn pages_manifest(pages: Value, settings: Value) -> std::result::Result<Manifest, String> {
        let mut raw = json!({ "id": "prova", "name": "Prova", "version": "1.0.0", "settings": settings });
        if !pages.is_null() {
            raw["settingsPages"] = pages;
        }
        let m: Manifest = serde_json::from_value(raw).map_err(|e| e.to_string())?;
        m.validate().map_err(|e| e.to_string())?;
        Ok(m)
    }

    fn entry(id: &str, page: Option<&str>) -> Value {
        let mut e = json!({ "id": id, "type": "boolean", "label": id, "default": false });
        if let Some(page) = page {
            e["page"] = json!(page);
        }
        e
    }

    // Pages with their entries are a valid declaration, written back as they came; a manifest
    // without pages is written back without the two fields.
    #[test]
    fn pages_declaration() {
        let m = pages_manifest(
            json!([{ "id": "negozi", "label": "Negozi" }, { "id": "altro", "label": "Altro", "futuro": 1 }]),
            json!([entry("aa", None), entry("bb", Some("negozi")), entry("cc", Some("altro"))]),
        )
        .unwrap();
        let saved = serde_json::to_value(&m).unwrap();
        assert_eq!(saved["settingsPages"], json!([{ "id": "negozi", "label": "Negozi" }, { "id": "altro", "label": "Altro" }]));
        assert_eq!(saved["settings"][1]["page"], "negozi");
        assert!(saved["settings"][0].get("page").is_none());
        let plain = serde_json::to_value(pages_manifest(Value::Null, json!([entry("aa", None)])).unwrap()).unwrap();
        assert!(plain.get("settingsPages").is_none());
        // Six pages are allowed.
        let six: Vec<Value> = (0..6).map(|i| json!({ "id": format!("p{i}"), "label": "Pagina" })).collect();
        let entries: Vec<Value> = (0..6).map(|i| entry(&format!("e{i}"), Some(&format!("p{i}")))).collect();
        pages_manifest(json!(six), json!(entries)).unwrap();
    }

    // Each wrong declaration of pages is refused, with its reason.
    #[test]
    fn pages_refused() {
        let seven: Vec<Value> = (0..7).map(|i| json!({ "id": format!("p{i}"), "label": "Pagina" })).collect();
        let entries: Vec<Value> = (0..7).map(|i| entry(&format!("e{i}"), Some(&format!("p{i}")))).collect();
        let page = |id: &str, label: &str| json!([{ "id": id, "label": label }]);
        for (pages, settings, why) in [
            (json!(seven), json!(entries), "troppe pagine delle impostazioni (max 6)"),
            (json!([]), json!([entry("aa", None)]), "`settingsPages` deve avere da 1 a 6 pagine"),
            (page("N", "Negozi"), json!([entry("aa", Some("N"))]), "id di una pagina delle impostazioni non valido: «N»"),
            (json!([{ "id": "negozi", "label": "A" }, { "id": "negozi", "label": "B" }]), json!([entry("aa", Some("negozi"))]), "la pagina «negozi» è dichiarata due volte"),
            (page("negozi", ""), json!([entry("aa", Some("negozi"))]), "la pagina «negozi» vuole un'etichetta di massimo 60 caratteri"),
            (page("negozi", &"x".repeat(61)), json!([entry("aa", Some("negozi"))]), "la pagina «negozi» vuole un'etichetta di massimo 60 caratteri"),
            (page("negozi", "Negozi"), json!([entry("aa", Some("negozi")), entry("bb", Some("altro"))]), "impostazione «bb»: la pagina «altro» non è dichiarata in `settingsPages`"),
            (Value::Null, json!([entry("aa", Some("negozi"))]), "impostazione «aa»: la pagina «negozi» non è dichiarata in `settingsPages`"),
            (json!([{ "id": "negozi", "label": "Negozi" }, { "id": "vuota", "label": "Vuota" }]), json!([entry("aa", Some("negozi"))]), "la pagina «vuota» non ha nessuna impostazione"),
        ] {
            let error = pages_manifest(pages, settings).expect_err(why);
            assert!(error.contains(why), "{error} / {why}");
        }
    }
}
