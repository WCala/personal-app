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

pub const MAX_SETTINGS: usize = 20;
/// Caratteri di un testo, e di ogni elemento di un elenco.
pub const MAX_TEXT: usize = 200;
/// Elementi di un elenco.
pub const MAX_ITEMS: usize = 200;
const MAX_LABEL: usize = 60;
const MAX_OPTIONS: usize = 30;
/// Tutti i predefiniti insieme: le impostazioni di una skill stanno in un solo documento.
const MAX_DEFAULTS_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingType {
    Boolean,
    Number,
    Text,
    Choice,
    List,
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
    pub default: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<ChoiceOption>,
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
    /// Dice perché `value` non può essere il valore di questa voce.
    pub fn check_value(&self, value: &Value) -> std::result::Result<(), String> {
        match self.kind {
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
        self.check_value(&self.default).map_err(|e| format!("`default` {e}"))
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
    let defaults = serde_json::to_vec(&values(settings, None)).map(|bytes| bytes.len()).unwrap_or(usize::MAX);
    if defaults > MAX_DEFAULTS_BYTES {
        return Err(format!("i valori predefiniti delle impostazioni occupano troppo spazio (max {} KB in tutto)", MAX_DEFAULTS_BYTES / 1024));
    }
    Ok(())
}

/// I valori di tutte le voci dichiarate: quello salvato se supera i controlli, altrimenti
/// il predefinito. Ciò che è salvato ma non è dichiarato non esce.
pub fn values(settings: &[Setting], stored: Option<&Value>) -> Map<String, Value> {
    let stored = stored.and_then(Value::as_object);
    settings
        .iter()
        .map(|s| {
            let saved = stored.and_then(|doc| doc.get(&s.id)).filter(|v| s.check_value(v).is_ok());
            (s.id.clone(), saved.unwrap_or(&s.default).clone())
        })
        .collect()
}

/// Il documento da salvare dopo aver scritto `value` nella voce `id`: le voci già scelte
/// (dichiarate e ancora valide) più questa. Le voci mai toccate non ci entrano: per loro
/// continua a valere il predefinito del manifest, anche se una versione nuova lo cambia.
/// Rifiuta una voce non dichiarata e un valore che non supera i controlli.
pub fn with_value(settings: &[Setting], stored: Option<&Value>, id: &str, value: Value) -> Result<Map<String, Value>> {
    let setting = settings
        .iter()
        .find(|s| s.id == id)
        .ok_or_else(|| Error::Invalid(format!("La skill non ha dichiarato l'impostazione «{id}»")))?;
    setting.check_value(&value).map_err(|e| Error::Invalid(format!("Impostazione «{id}»: {e}")))?;
    let mut doc: Map<String, Value> = match stored.and_then(Value::as_object) {
        Some(saved) => settings
            .iter()
            .filter_map(|s| saved.get(&s.id).filter(|v| s.check_value(v).is_ok()).map(|v| (s.id.clone(), v.clone())))
            .collect(),
        None => Map::new(),
    };
    doc.insert(setting.id.clone(), value);
    Ok(doc)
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
        assert_eq!(Value::Object(values(&voci(), None)), attesi);
        // Un documento che non è un oggetto vale come nessun documento.
        assert_eq!(Value::Object(values(&voci(), Some(&json!("rotto")))), attesi);
    }

    // An invalid saved value falls back to the default.
    #[test]
    fn invalid_saved_value_resets() {
        // L'archivio può arrivare da un altro dispositivo o da una versione precedente della skill.
        let salvato = json!({
            "avvisi": "si", "soglia": 12, "saluto": "x".repeat(201), "ordine": "colore",
            "siti-evitati": ["NEGOZIOUNO"], "voce-di-una-volta": 1
        });
        let letti = values(&voci(), Some(&salvato));
        assert_eq!(
            Value::Object(letti),
            json!({ "avvisi": true, "soglia": 12, "saluto": "ciao", "ordine": "prezzo", "siti-evitati": ["NEGOZIOUNO"] })
        );
        let fuori = values(&voci(), Some(&json!({ "soglia": 51, "siti-evitati": ["ok", "\u{202E}"] })));
        assert_eq!(fuori["soglia"], json!(5.99));
        assert_eq!(fuori["siti-evitati"], json!([]));
    }

    // A valid write changes only that entry.
    #[test]
    fn valid_write_changes_one_entry() {
        let salvato = json!({ "saluto": "salve", "voce-di-una-volta": 1, "ordine": "colore" });
        let documento = Value::Object(with_value(&voci(), Some(&salvato), "siti-evitati", json!(["NEGOZIOUNO", "NEGOZIODUE"])).unwrap());
        // Nel documento restano solo le voci scelte: quelle mai toccate non si fissano al
        // predefinito di oggi, così un predefinito che cambia in una versione nuova arriva a tutti.
        assert_eq!(documento, json!({ "saluto": "salve", "siti-evitati": ["NEGOZIOUNO", "NEGOZIODUE"] }));
        assert_eq!(
            Value::Object(values(&voci(), Some(&documento))),
            json!({ "avvisi": true, "soglia": 5.99, "saluto": "salve", "ordine": "prezzo", "siti-evitati": ["NEGOZIOUNO", "NEGOZIODUE"] })
        );
    }

    // Rejecting a text with a line break says why.
    #[test]
    fn newline_rejection_reason() {
        let errore = with_value(&voci(), None, "saluto", json!("riga1\nriga2")).unwrap_err();
        assert!(errore.to_string().contains("a capo"), "{errore}");
        assert!(with_value(&voci(), None, "siti-evitati", json!(["NEGOZIOUNO\u{202E}"])).is_err());
    }

    #[test]
    fn i_valori_al_limite_passano() {
        let v = voci();
        with_value(&v, None, "soglia", json!(0)).unwrap();
        with_value(&v, None, "soglia", json!(50)).unwrap();
        with_value(&v, None, "saluto", json!("")).unwrap();
        with_value(&v, None, "saluto", json!("è".repeat(MAX_TEXT))).unwrap();
        with_value(&v, None, "siti-evitati", json!(vec!["x".repeat(MAX_TEXT); MAX_ITEMS])).unwrap();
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
            let errore = with_value(&v, None, id, valore).expect_err(nome);
            assert!(errore.to_string().contains(id), "{nome}: {errore}");
        }
    }
}
