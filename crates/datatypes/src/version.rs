//! The version of XML Schema a schema is read by and values are checked against.

/// A version of XML Schema. 1.0 is the default: a schema is read as 1.1 only when it asks for it (`vc:minVersion="1.1"` on its `schema`
/// element) or the person does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum XsdVersion {
    /// XML Schema 1.0 (second edition).
    #[default]
    V1_0,
    /// XML Schema Definition Language (XSD) 1.1.
    V1_1,
}

impl XsdVersion {
    /// The version as it is written (`1.0`, `1.1`).
    pub fn name(self) -> &'static str {
        match self {
            Self::V1_0 => "1.0",
            Self::V1_1 => "1.1",
        }
    }

    /// The version written as `1.0` or `1.1`; `None` for anything else.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim() {
            "1.0" => Some(Self::V1_0),
            "1.1" => Some(Self::V1_1),
            _ => None,
        }
    }

    pub fn is_1_1(self) -> bool {
        self == Self::V1_1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_read_back_from_its_name_and_nothing_else_is_one() {
        for v in [XsdVersion::V1_0, XsdVersion::V1_1] {
            assert_eq!(XsdVersion::from_name(v.name()), Some(v));
        }
        assert_eq!(XsdVersion::default(), XsdVersion::V1_0);
        for other in ["", "1", "1.2", "auto", "1.10"] {
            assert_eq!(XsdVersion::from_name(other), None, "{other}");
        }
    }
}
