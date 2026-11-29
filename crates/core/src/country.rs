//! Il paese dell'utente: quello scelto nelle Impostazioni, altrimenti quello che si
//! ricava dalla lingua del sistema. Niente posizione, niente permessi: solo un codice
//! di due lettere (ISO 3166-1) che le skill usano per mostrare ciò che vale nel paese.

/// Il paese quando né l'utente né il dispositivo ne indicano uno.
pub const DEFAULT_COUNTRY: &str = "IT";

/// Due lettere maiuscole, come i codici ISO 3166-1. Non controlla che il paese esista:
/// serve a non far passare altro (testo libero, HTML) dove ci si aspetta un codice.
pub fn is_country_code(s: &str) -> bool {
    s.len() == 2 && s.bytes().all(|c| c.is_ascii_uppercase())
}

/// Il paese scritto nella lingua del sistema: `it-IT` e `it_IT.UTF-8` danno `IT`.
/// Una lingua senza paese (`en`, `C`) non ne dà nessuno.
pub fn country_from_locale(locale: &str) -> Option<String> {
    // `it_IT.UTF-8@euro`: codifica e variante non servono.
    let tag = locale.split(['.', '@']).next()?.trim();
    let mut parts = tag.split(['-', '_']);
    // Prima viene la lingua: due o tre lettere. `x-…` è un'etichetta privata, non una lingua.
    if parts.next()?.len() < 2 {
        return None;
    }
    for part in parts {
        match part.len() {
            // Un'estensione (`-x-…`, `-u-…`): da qui in poi non c'è più il paese.
            0 | 1 => return None,
            2 if part.bytes().all(|c| c.is_ascii_alphabetic()) => return Some(part.to_ascii_uppercase()),
            // Tra la lingua e il paese possono stare una seconda sigla della lingua (`yue`)
            // e la scrittura (`Hans`).
            3 | 4 if part.bytes().all(|c| c.is_ascii_alphabetic()) => continue,
            // Aree numeriche (`419`) e varianti: nessun paese.
            _ => return None,
        }
    }
    None
}

/// Il paese del dispositivo dalle sue lingue, in ordine di preferenza: il primo che ne
/// indica uno. Su Linux in testa possono esserci lingue senza paese (`LANGUAGE=de:en`).
pub fn country_from_locales<I>(locales: I) -> Option<String>
where
    I: IntoIterator,
    I::Item: AsRef<str>,
{
    locales.into_iter().find_map(|l| country_from_locale(l.as_ref()))
}

/// Il paese in uso: la scelta dell'utente se è un codice valido, altrimenti quello del
/// dispositivo, altrimenti l'Italia.
pub fn effective_country(choice: Option<&str>, device: Option<&str>) -> String {
    [choice, device]
        .into_iter()
        .flatten()
        .find(|c| is_country_code(c))
        .unwrap_or(DEFAULT_COUNTRY)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    // The country is derived from the system language.
    #[test]
    fn country_from_system_locale() {
        assert_eq!(country_from_locale("it-IT").as_deref(), Some("IT"));
        assert_eq!(country_from_locale("it_IT.UTF-8").as_deref(), Some("IT"));
        assert_eq!(country_from_locale("de_AT.UTF-8@euro").as_deref(), Some("AT"));
        assert_eq!(country_from_locale("en-us").as_deref(), Some("US"));
        // Tra la lingua e il paese può esserci la scrittura.
        assert_eq!(country_from_locale("zh-Hans-CN").as_deref(), Some("CN"));
        assert_eq!(country_from_locale("sr_RS@latin").as_deref(), Some("RS"));
        // E, per alcune lingue, una seconda sigla di tre lettere (il cantonese come `zh-yue`).
        assert_eq!(country_from_locale("zh-yue-HK").as_deref(), Some("HK"));
        assert_eq!(country_from_locale("zh-cmn-Hans-CN").as_deref(), Some("CN"));
    }

    // A language without a country does not invent one.
    #[test]
    fn language_without_country() {
        for locale in ["en", "it", "C", "POSIX", "C.UTF-8", "", "  ", "es-419", "ca-valencia", "de-x-it", "x-it", "zh-Hans", "-IT", "it-I7", "en-001"] {
            assert_eq!(country_from_locale(locale), None, "{locale:?}");
        }
    }

    // Among several languages, the first one that names a country wins.
    #[test]
    fn first_locale_with_country() {
        // Su Linux `LANGUAGE=de:en` viene prima di `LANG=de_DE.UTF-8` e non porta paesi.
        assert_eq!(country_from_locales(["de", "en", "de-DE", "en-US"]).as_deref(), Some("DE"));
        assert_eq!(country_from_locales(["it", "C"]), None);
        assert_eq!(country_from_locales(Vec::<String>::new()), None);
    }

    // The user's choice wins, then the device, then Italy.
    #[test]
    fn user_then_device_then_italy() {
        assert_eq!(effective_country(Some("ES"), Some("IT")), "ES");
        assert_eq!(effective_country(None, Some("FR")), "FR");
        assert_eq!(effective_country(None, None), "IT");
    }

    // A badly saved choice counts as no choice.
    #[test]
    fn malformed_choice_ignored() {
        // Il documento delle impostazioni può arrivare da un altro dispositivo: si ricontrolla.
        for bad in ["", "it", "ITA", "I", "1T", "IT ", "<b>"] {
            assert!(!is_country_code(bad), "{bad:?}");
            assert_eq!(effective_country(Some(bad), Some("FR")), "FR", "{bad:?}");
        }
        assert_eq!(effective_country(Some("es"), None), "IT");
        assert_eq!(effective_country(None, Some("xx!")), "IT");
    }
}
