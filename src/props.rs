//! Message properties as the editor holds them: a name, a type and the value as text.
//! Conversion to and from MQ's typed values is in `mq::session`.

use crate::model::hex;
use crate::mqmd::parse_hex_id;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PropKind {
    #[default]
    String,
    Boolean,
    Int8,
    Int16,
    Int32,
    Int64,
    Float32,
    Float64,
    Bytes,
    Null,
}

pub const PROP_KINDS: [(PropKind, &str); 10] = [
    (PropKind::String, "String"),
    (PropKind::Boolean, "Boolean"),
    (PropKind::Int8, "Int8"),
    (PropKind::Int16, "Int16"),
    (PropKind::Int32, "Int32"),
    (PropKind::Int64, "Int64"),
    (PropKind::Float32, "Float32"),
    (PropKind::Float64, "Float64"),
    (PropKind::Bytes, "Bytes (hex)"),
    (PropKind::Null, "Null"),
];

/// A property value with its type, ready for MQ.
#[derive(Debug, Clone, PartialEq)]
pub enum PropValue {
    String(String),
    Boolean(bool),
    Int8(i8),
    Int16(i16),
    Int32(i32),
    Int64(i64),
    Float32(f32),
    Float64(f64),
    Bytes(Vec<u8>),
    Null,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Property {
    pub name: String,
    pub kind: PropKind,
    pub value: String,
}

/// Where properties go on get and browse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum PropsOnGet {
    /// In a message handle; shown in the Properties tab (MQGMO_PROPERTIES_IN_HANDLE).
    #[default]
    Handle,
    /// As RFH2 folders in the data; shown in the RFH2 tab (MQGMO_PROPERTIES_FORCE_MQRFH2).
    Rfh2,
}

pub const PROPS_ON_GET: [(PropsOnGet, &str); 2] = [
    (PropsOnGet::Handle, "As message properties"),
    (PropsOnGet::Rfh2, "As RFH2 folders in the data"),
];

impl Property {
    pub fn from_value(name: String, value: &PropValue) -> Self {
        let (kind, text) = match value {
            PropValue::String(s) => (PropKind::String, s.clone()),
            PropValue::Boolean(b) => (PropKind::Boolean, b.to_string()),
            PropValue::Int8(v) => (PropKind::Int8, v.to_string()),
            PropValue::Int16(v) => (PropKind::Int16, v.to_string()),
            PropValue::Int32(v) => (PropKind::Int32, v.to_string()),
            PropValue::Int64(v) => (PropKind::Int64, v.to_string()),
            PropValue::Float32(v) => (PropKind::Float32, v.to_string()),
            PropValue::Float64(v) => (PropKind::Float64, v.to_string()),
            PropValue::Bytes(b) => (PropKind::Bytes, hex(b)),
            PropValue::Null => (PropKind::Null, String::new()),
        };
        Property {
            name,
            kind,
            value: text,
        }
    }

    /// Parses the text as the chosen type, with a message naming the property if it does not fit.
    pub fn to_value(&self) -> Result<PropValue, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("A property has no name.".into());
        }
        if name.chars().any(char::is_whitespace) {
            return Err(format!("Property name '{name}' contains a space."));
        }
        let text = self.value.trim();
        let bad = |what: &str| format!("Property '{name}': '{text}' is not {what}.");
        Ok(match self.kind {
            PropKind::String => PropValue::String(self.value.clone()),
            PropKind::Boolean => match text.to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" => PropValue::Boolean(true),
                "false" | "0" | "no" => PropValue::Boolean(false),
                _ => return Err(bad("true or false")),
            },
            PropKind::Int8 => {
                PropValue::Int8(text.parse().map_err(|_| bad("an Int8 (-128 to 127)"))?)
            }
            PropKind::Int16 => PropValue::Int16(text.parse().map_err(|_| bad("an Int16"))?),
            PropKind::Int32 => PropValue::Int32(text.parse().map_err(|_| bad("an Int32"))?),
            PropKind::Int64 => PropValue::Int64(text.parse().map_err(|_| bad("an Int64"))?),
            PropKind::Float32 => PropValue::Float32(text.parse().map_err(|_| bad("a number"))?),
            PropKind::Float64 => PropValue::Float64(text.parse().map_err(|_| bad("a number"))?),
            PropKind::Bytes => {
                let digits: String = text.chars().filter(|c| !c.is_whitespace()).collect();
                let mut bytes = Vec::with_capacity(digits.len() / 2);
                for pair in digits.as_bytes().chunks(2) {
                    let pair = std::str::from_utf8(pair).unwrap_or("");
                    let [b] = parse_hex_id::<1>(&format!("Property '{name}'"), pair)?;
                    bytes.push(b);
                }
                if digits.len() % 2 == 1 {
                    return Err(format!(
                        "Property '{name}' needs an even number of hex digits."
                    ));
                }
                PropValue::Bytes(bytes)
            }
            PropKind::Null => PropValue::Null,
        })
    }
}

/// Converts every property, stopping at the first one that does not parse.
pub fn to_values(props: &[Property]) -> Result<Vec<(String, PropValue)>, String> {
    props
        .iter()
        .map(|p| Ok((p.name.trim().to_string(), p.to_value()?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prop(name: &str, kind: PropKind, value: &str) -> Property {
        Property {
            name: name.into(),
            kind,
            value: value.into(),
        }
    }

    #[test]
    fn every_type_round_trips() {
        let values = [
            PropValue::String("héllo".into()),
            PropValue::Boolean(true),
            PropValue::Int8(-5),
            PropValue::Int16(300),
            PropValue::Int32(-70000),
            PropValue::Int64(1 << 40),
            PropValue::Float32(1.5),
            PropValue::Float64(-2.25),
            PropValue::Bytes(vec![0, 0xAB, 0xFF]),
            PropValue::Null,
        ];
        for v in values {
            let p = Property::from_value("p".into(), &v);
            assert_eq!(p.to_value().unwrap(), v, "{p:?}");
        }
    }

    #[test]
    fn bad_values_name_the_property() {
        assert!(
            prop("n", PropKind::Int8, "200")
                .to_value()
                .unwrap_err()
                .contains("'n'")
        );
        assert!(prop("n", PropKind::Boolean, "maybe").to_value().is_err());
        assert!(
            prop("n", PropKind::Bytes, "ABC")
                .to_value()
                .unwrap_err()
                .contains("even")
        );
        assert!(prop("n", PropKind::Bytes, "ZZ").to_value().is_err());
        assert!(
            prop("", PropKind::String, "x")
                .to_value()
                .unwrap_err()
                .contains("no name")
        );
        assert!(
            prop("a b", PropKind::String, "x")
                .to_value()
                .unwrap_err()
                .contains("space")
        );
    }

    #[test]
    fn booleans_and_trimming() {
        assert_eq!(
            prop("b", PropKind::Boolean, " Yes ").to_value().unwrap(),
            PropValue::Boolean(true)
        );
        assert_eq!(
            prop("i", PropKind::Int32, " 42 ").to_value().unwrap(),
            PropValue::Int32(42)
        );
        // Strings keep their spaces.
        assert_eq!(
            prop("s", PropKind::String, " a ").to_value().unwrap(),
            PropValue::String(" a ".into())
        );
    }

    #[test]
    fn list_conversion_stops_at_the_first_error() {
        let ok = [
            prop("a", PropKind::Int32, "1"),
            prop(" b ", PropKind::String, "x"),
        ];
        assert_eq!(to_values(&ok).unwrap()[1].0, "b");
        let bad = [
            prop("a", PropKind::Int32, "1"),
            prop("b", PropKind::Int32, "x"),
        ];
        assert!(to_values(&bad).unwrap_err().contains("'b'"));
    }
}
