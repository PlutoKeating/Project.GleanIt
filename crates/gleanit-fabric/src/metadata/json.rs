//! Reject ambiguity before creating a Value, including objects inside arrays.
//! This validates bytes; it never replaces the exact persisted HTTP request body.
use std::fmt;

use serde::{
    Deserialize, Deserializer,
    de::{DeserializeOwned, Error, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Number, Value};

pub(super) struct UniqueValue(pub(super) Value);

impl<'de> Deserialize<'de> for UniqueValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(UniqueVisitor)
    }
}

struct UniqueVisitor;
impl<'de> Visitor<'de> for UniqueVisitor {
    type Value = UniqueValue;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("unambiguous metadata JSON")
    }
    fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
        Ok(UniqueValue(Value::Null))
    }
    fn visit_bool<E: Error>(self, v: bool) -> Result<Self::Value, E> {
        Ok(UniqueValue(Value::Bool(v)))
    }
    fn visit_i64<E: Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(UniqueValue(Value::Number(v.into())))
    }
    fn visit_u64<E: Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(UniqueValue(Value::Number(v.into())))
    }
    fn visit_f64<E: Error>(self, v: f64) -> Result<Self::Value, E> {
        Number::from_f64(v)
            .map(|n| UniqueValue(Value::Number(n)))
            .ok_or_else(|| E::custom("invalid metadata JSON"))
    }
    fn visit_str<E: Error>(self, v: &str) -> Result<Self::Value, E> {
        self.visit_string(v.to_owned())
    }
    fn visit_string<E: Error>(self, v: String) -> Result<Self::Value, E> {
        Ok(UniqueValue(Value::String(v)))
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self::Value, S::Error> {
        let mut items = Vec::new();
        while let Some(UniqueValue(value)) = seq.next_element::<UniqueValue>()? {
            items.push(value);
        }
        Ok(UniqueValue(Value::Array(items)))
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let mut fields = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            // String deserialization has decoded JSON escapes: e.g. "height"
            // and "\u0068eight" name the same key. Never overwrite a prior value.
            if fields.contains_key(&key) {
                return Err(M::Error::custom("duplicate metadata key"));
            }
            let UniqueValue(value) = map.next_value::<UniqueValue>()?;
            fields.insert(key, value);
        }
        Ok(UniqueValue(Value::Object(fields)))
    }
}

pub(super) fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, serde_json::Error> {
    // Checking the entire raw document first also protects serde enum buffering
    // and all fields without a custom DTO field deserializer.
    let UniqueValue(value) = serde_json::from_slice(bytes)?;
    serde_json::from_value(value)
}

#[cfg(test)]
mod tests {
    use super::parse;
    use serde_json::{Value, json};

    #[test]
    fn duplicate_keys_at_every_depth_and_unicode_escape_spelling_fail() {
        for raw in [
            r#"{"private_seed":0,"private_seed":1}"#,
            r#"{"outer":{"private_seed":0,"\u0070rivate_seed":1}}"#,
            r#"[0,[{"outer":[{"private_seed":"synthetic-secret-ignored","private_seed":null}]}]]"#,
            r#"{"é":0,"\u00e9":1}"#,
            r#"{"🦀":0,"\ud83e\udd80":1}"#,
        ] {
            let result = parse::<Value>(raw.as_bytes());
            assert!(result.is_err());
            if let Err(error) = result {
                let text = error.to_string();
                assert!(text.starts_with("duplicate metadata key"));
                assert!(!text.contains("private_seed"));
                assert!(!text.contains("synthetic-secret-ignored"));
                assert!(!text.contains('é'));
                assert!(!text.contains('🦀'));
            }
        }
    }

    #[test]
    fn unique_keys_in_separate_objects_and_all_json_values_still_parse()
    -> Result<(), serde_json::Error> {
        let raw = br#" {"a":[{"a":null},{"a":true},false,-1,2,0.5,"text",[],{}]} "#;
        assert_eq!(
            parse::<Value>(raw)?,
            json!({"a":[{"a":null},{"a":true},false,-1,2,0.5,"text",[],{}]})
        );
        assert!(parse::<Value>(br#"{"a":1} {"a":2}"#).is_err());
        Ok(())
    }
}
