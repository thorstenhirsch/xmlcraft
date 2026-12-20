//! XmlCraft patch: decimal formats in the static context (F&O 3.1 §4.7.1), for `fn:format-number`. XQuery declares them with
//! `declare decimal-format`, XSLT with `xsl:decimal-format`; the embedder checks the declarations with
//! [`DecimalFormat::from_properties`] and adds them with `StaticContext::add_decimal_format`.

/// The characters and strings `fn:format-number` reads a picture and writes a number with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecimalFormat {
    pub decimal_separator: char,
    pub grouping_separator: char,
    pub exponent_separator: char,
    pub infinity: String,
    pub minus_sign: char,
    pub nan: String,
    pub percent: char,
    pub per_mille: char,
    pub zero_digit: char,
    pub digit: char,
    pub pattern_separator: char,
}

impl Default for DecimalFormat {
    fn default() -> Self {
        DecimalFormat {
            decimal_separator: '.',
            grouping_separator: ',',
            exponent_separator: 'e',
            infinity: "Infinity".to_owned(),
            minus_sign: '-',
            nan: "NaN".to_owned(),
            percent: '%',
            per_mille: '\u{2030}',
            zero_digit: '0',
            digit: '#',
            pattern_separator: ';',
        }
    }
}

/// Why a decimal format declaration is wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecimalFormatError {
    /// The property is not one a decimal format has.
    Unknown(String),
    /// The property's value is not allowed (not one character, or a zero-digit that is not a digit zero).
    Invalid(String),
    /// Two of the properties that must differ have the same character, or one is a digit of the zero-digit's family.
    Conflict(String),
}

/// The zero digits of Unicode's decimal digit families (category Nd), each the first of ten consecutive digits.
const ZEROS: &[u32] = &[
    0x30, 0x660, 0x6F0, 0x7C0, 0x966, 0x9E6, 0xA66, 0xAE6, 0xB66, 0xBE6, 0xC66, 0xCE6, 0xD66,
    0xDE6, 0xE50, 0xED0, 0xF20, 0x1040, 0x1090, 0x17E0, 0x1810, 0x1946, 0x19D0, 0x1A80, 0x1A90,
    0x1B50, 0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0, 0xA900, 0xA9D0, 0xA9F0, 0xAA50, 0xABF0, 0xFF10,
    0x104A0, 0x10D30, 0x11066, 0x110F0, 0x11136, 0x111D0, 0x112F0, 0x11450, 0x114D0, 0x11650,
    0x116C0, 0x11730, 0x118E0, 0x11950, 0x11C50, 0x11D50, 0x11DA0, 0x16A60, 0x16AC0, 0x16B50,
    0x1D7CE, 0x1D7D8, 0x1D7E2, 0x1D7EC, 0x1D7F6, 0x1E140, 0x1E2F0, 0x1E950, 0x1FBF0,
];

/// The zero of the decimal digit family `c` belongs to, if it is a decimal digit.
pub fn digit_family_zero(c: char) -> Option<char> {
    let c = c as u32;
    ZEROS
        .iter()
        .find(|z| (**z..=z.saturating_add(9)).contains(&c))
        .and_then(|z| char::from_u32(*z))
}

/// The digit `d` (0 to 9) of the family that starts at `zero`.
pub fn family_digit(zero: char, d: u32) -> char {
    char::from_u32((zero as u32).saturating_add(d.min(9))).unwrap_or('0')
}

impl DecimalFormat {
    /// A decimal format from its declared properties (by their XQuery/XSLT names), the others at their defaults; checked as
    /// F&O 3.1 §4.7.1 says.
    pub fn from_properties(
        properties: &[(String, String)],
    ) -> Result<DecimalFormat, DecimalFormatError> {
        let mut f = DecimalFormat::default();
        f.merge(properties)?;
        Ok(f)
    }

    /// Set the declared properties, then check the format.
    pub fn merge(&mut self, properties: &[(String, String)]) -> Result<(), DecimalFormatError> {
        for (name, value) in properties {
            let one = || {
                let mut cs = value.chars();
                match (cs.next(), cs.next()) {
                    (Some(c), None) => Ok(c),
                    _ => Err(DecimalFormatError::Invalid(name.clone())),
                }
            };
            match name.as_str() {
                "decimal-separator" => self.decimal_separator = one()?,
                "grouping-separator" => self.grouping_separator = one()?,
                "exponent-separator" => self.exponent_separator = one()?,
                "infinity" => self.infinity = value.clone(),
                "minus-sign" => self.minus_sign = one()?,
                "NaN" => self.nan = value.clone(),
                "percent" => self.percent = one()?,
                "per-mille" => self.per_mille = one()?,
                "zero-digit" => {
                    let c = one()?;
                    if digit_family_zero(c) != Some(c) {
                        return Err(DecimalFormatError::Invalid(name.clone()));
                    }
                    self.zero_digit = c;
                }
                "digit" => self.digit = one()?,
                "pattern-separator" => self.pattern_separator = one()?,
                _ => return Err(DecimalFormatError::Unknown(name.clone())),
            }
        }
        let distinct = [
            ("decimal-separator", self.decimal_separator),
            ("grouping-separator", self.grouping_separator),
            ("exponent-separator", self.exponent_separator),
            ("percent", self.percent),
            ("per-mille", self.per_mille),
            ("digit", self.digit),
            ("pattern-separator", self.pattern_separator),
        ];
        for (i, (name, c)) in distinct.iter().enumerate() {
            let same = distinct.iter().skip(i + 1).any(|(_, d)| d == c);
            if same || digit_family_zero(*c) == Some(self.zero_digit) {
                return Err(DecimalFormatError::Conflict((*name).to_owned()));
            }
        }
        Ok(())
    }

    /// The value of a digit of this format's family, if `c` is one.
    pub fn digit_value(&self, c: char) -> Option<u32> {
        let d = (c as u32).checked_sub(self.zero_digit as u32)?;
        (d <= 9).then_some(d)
    }
}
