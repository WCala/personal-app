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

struct Seed(usize);

impl<'de> DeserializeSeed<'de> for Seed {
    type Value = Value;

    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(Seed(self.0))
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
        Seed(self.0).deserialize(d)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        if self.0 >= MAX_DEPTH {
            return Err(de::Error::custom("valore troppo annidato"));
        }
        let mut out = Vec::new();
        while let Some(v) = seq.next_element_seed(Seed(self.0 + 1))? {
            out.push(v);
        }
        Ok(Value::Array(out))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        if self.0 >= MAX_DEPTH {
            return Err(de::Error::custom("valore troppo annidato"));
        }
        let mut out = Map::new();
        while let Some(k) = map.next_key::<String>()? {
            if k == RAW_VALUE_KEY {
                return Err(de::Error::custom("chiave riservata"));
            }
            let v = map.next_value_seed(Seed(self.0 + 1))?;
            out.insert(k, v);
        }
        Ok(Value::Object(out))
    }
}

/// Legge un testo JSON intero.
pub fn from_str(text: &str) -> Result<Value, serde_json::Error> {
    let mut d = serde_json::Deserializer::from_str(text);
    let v = Seed(0).deserialize(&mut d)?;
    d.end()?;
    Ok(v)
}

/// Per `#[serde(deserialize_with)]`: un valore che può essere `null`.
pub fn deserialize_opt<'de, D: de::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Ok(match Seed(0).deserialize(d)? {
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

    #[test]
    fn troppo_annidato_e_rifiutato() {
        let ok = format!("{}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert!(from_str(&ok).is_ok());
        let troppo = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert!(from_str(&troppo).is_err());
    }
}
