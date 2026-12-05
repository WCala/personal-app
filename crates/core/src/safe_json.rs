//! JSON arrivato da fuori (un altro dispositivo, un file di backup) letto in un `Value`
//! senza il trucco della chiave riservata di `serde_json`.
//!
//! Con la feature `raw_value` (che serve ai backup), un oggetto con la chiave
//! `$serde_json::private::RawValue` diventa, letto come `Value`, il JSON scritto nel suo
//! valore: anche se la chiave è scritta con gli escape (`$…`), e a ogni livello di
//! reinterpretazione il limite di profondità riparte. Cercare la chiave nel testo grezzo non
//! basta. Qui le chiavi arrivano già decodificate: quella riservata si rifiuta, e la
//! profondità si conta.

use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};

/// La chiave con cui `serde_json` riconosce un valore da prendere «così com'è».
pub const RAW_VALUE_KEY: &str = "$serde_json::private::RawValue";
/// Oltre questa profondità (oggetti ed elenchi annidati) un valore si rifiuta.
/// Sotto il limite di `serde_json` (128), così a decidere è questo.
pub const MAX_DEPTH: usize = 100;

#[derive(Clone, Copy)]
struct Seed {
    /// The depth reached so far.
    depth: usize,
    /// The most allowed.
    max: usize,
}

impl Seed {
    fn inner(self) -> Seed {
        Seed { depth: self.depth + 1, ..self }
    }
}

impl<'de> DeserializeSeed<'de> for Seed {
    type Value = Value;

    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Seed {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("un valore JSON")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }
    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Value, E> {
        Number::from_f64(v).map(Value::Number).ok_or_else(|| E::custom("numero non valido"))
    }
    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_string()))
    }
    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_some<D: de::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        self.deserialize(d)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        if self.depth >= self.max {
            return Err(de::Error::custom(TOO_DEEP));
        }
        let mut out = Vec::new();
        while let Some(v) = seq.next_element_seed(self.inner())? {
            out.push(v);
        }
        Ok(Value::Array(out))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        if self.depth >= self.max {
            return Err(de::Error::custom(TOO_DEEP));
        }
        let mut out = Map::new();
        while let Some(k) = map.next_key::<String>()? {
            if k == RAW_VALUE_KEY {
                return Err(de::Error::custom(RESERVED_KEY));
            }
            let v = map.next_value_seed(self.inner())?;
            out.insert(k, v);
        }
        Ok(Value::Object(out))
    }
}

/// The messages of the two refusals, which the callers recognise (`problem`).
pub const RESERVED_KEY: &str = "chiave riservata";
pub const TOO_DEEP: &str = "valore troppo annidato";

/// Legge un testo JSON intero.
pub fn from_str(text: &str) -> Result<Value, serde_json::Error> {
    from_str_depth(text, MAX_DEPTH)
}

/// Like `from_str`, with at most `max` nested objects and arrays (the outermost counts). Above
/// 127 `serde_json` refuses first, with its own message.
pub fn from_str_depth(text: &str, max: usize) -> Result<Value, serde_json::Error> {
    let mut d = serde_json::Deserializer::from_str(text);
    let v = Seed { depth: 0, max }.deserialize(&mut d)?;
    d.end()?;
    Ok(v)
}

/// Which of the two refusals an error is, without the position that `serde_json` adds to the
/// message: `None` for any other error.
pub fn problem(e: &serde_json::Error) -> Option<&'static str> {
    let text = e.to_string();
    [RESERVED_KEY, TOO_DEEP].into_iter().find(|p| text.starts_with(p))
}

/// Per `#[serde(deserialize_with)]`: un valore che può essere `null`.
pub fn deserialize_opt<'de, D: de::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Ok(match (Seed { depth: 0, max: MAX_DEPTH }).deserialize(d)? {
        Value::Null => None,
        v => Some(v),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i_valori_normali_passano_uguali() {
        let t = r#"{"a":[1,-2,3.5,"x",null,true,{"b":{}}],"c":"€"}"#;
        assert_eq!(from_str(t).unwrap(), serde_json::from_str::<Value>(t).unwrap());
    }

    // The reserved key is rejected even when written with escapes.
    #[test]
    fn escaped_reserved_key() {
        for t in [
            r#"{"a":{"$serde_json::private::RawValue":"[1,2,3]"}}"#,
            r#"{"a":{"$serde_json::private::RawValue":"[1,2,3]"}}"#,
            r#"[{"$serde_json::private::RawValue":"1"}]"#,
        ] {
            assert!(from_str(t).is_err(), "{t}");
        }
        // Come stringa (un valore, non una chiave) non fa nulla di speciale.
        assert!(from_str(r#"{"a":"$serde_json::private::RawValue"}"#).is_ok());
    }

    // A chosen depth: `max` nested containers pass, one more is refused; the refusal is told
    // apart from other errors without the position.
    #[test]
    fn chosen_depth() {
        let nested = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
        assert!(from_str_depth(&nested(126), 126).is_ok());
        let e = from_str_depth(&nested(127), 126).unwrap_err();
        assert_eq!(problem(&e), Some(TOO_DEEP));
        let e = from_str_depth(r#"[{"$serde_json::private::RawValue":"1"}]"#, 126).unwrap_err();
        assert_eq!(problem(&e), Some(RESERVED_KEY));
        assert_eq!(problem(&from_str_depth("[1,", 126).unwrap_err()), None);
    }

    #[test]
    fn troppo_annidato_e_rifiutato() {
        let ok = format!("{}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert!(from_str(&ok).is_ok());
        let troppo = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert!(from_str(&troppo).is_err());
    }
}
