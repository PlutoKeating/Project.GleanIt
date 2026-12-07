//! Object-only entry into serde's derived field visitor. No Value buffering or
//! JSON reimplementation: MapAccess retains duplicate/unknown-field detection.

// Use with #[derive(Deserialize)] #[serde(remote = "Self", deny_unknown_fields)].
// The remote derive produces an inherent deserialize method; the trait below
// admits only maps before handing fields to that method.
macro_rules! object_deserialize {
    ($name:ident) => {
        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> std::result::Result<Self, D::Error> {
                struct ObjectVisitor;
                impl<'de> serde::de::Visitor<'de> for ObjectVisitor {
                    type Value = $name;

                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("a registry JSON object")
                    }

                    fn visit_map<M: serde::de::MapAccess<'de>>(
                        self,
                        map: M,
                    ) -> std::result::Result<Self::Value, M::Error> {
                        $name::deserialize(serde::de::value::MapAccessDeserializer::new(map))
                    }
                }
                deserializer.deserialize_map(ObjectVisitor)
            }
        }
    };
}

pub(super) use object_deserialize;
