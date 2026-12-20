//! XmlCraft patch: `fn:format-number` (F&O 3.1 §4.7), written from the specification.
//!
//! The picture and the number are untrusted: the output is at most the picture's length plus the number's digits (a double has at
//! most 309 integer digits, an integer is as long as it is), every position is checked, and nothing is indexed.

use ibig::IBig;
use xee_xpath_macros::xpath_fn;
use xot::xmlname::{NameStrInfo, OwnedName};

use crate::atomic::Atomic;
use crate::context::{family_digit, DecimalFormat, DynamicContext, StaticContext};
use crate::error;
use crate::function::StaticFunctionDescription;
use crate::wrap_xpath_fn;

/// A non-negative decimal number: `digits` (most significant first, values 0–9) times ten to the power `exp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Digits {
    pub(crate) digits: Vec<u8>,
    pub(crate) exp: i64,
}

impl Digits {
    fn zero() -> Digits {
        Digits {
            digits: Vec::new(),
            exp: 0,
        }
    }

    /// From the decimal digits of a string such as `12345` (other characters are skipped).
    fn from_str_digits(s: &str, exp: i64) -> Digits {
        let digits = s
            .bytes()
            .filter(u8::is_ascii_digit)
            .map(|b| b - b'0')
            .collect();
        let mut d = Digits { digits, exp };
        d.normalize();
        d
    }

    /// No leading zeros, no trailing zeros (they move into `exp`).
    fn normalize(&mut self) {
        let lead = self.digits.iter().take_while(|d| **d == 0).count();
        self.digits.drain(..lead);
        while self.digits.last() == Some(&0) {
            self.digits.pop();
            self.exp = self.exp.saturating_add(1);
        }
        if self.digits.is_empty() {
            self.exp = 0;
        }
    }

    fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    /// The number of digits before the decimal point (may be negative or zero for a number below one).
    fn magnitude(&self) -> i64 {
        (self.digits.len() as i64).saturating_add(self.exp)
    }

    /// Round half to even to `places` digits after the decimal point.
    fn round(&mut self, places: i64) {
        let keep_from = places.saturating_neg(); // the lowest exponent kept
        if self.is_zero() || self.exp >= keep_from {
            return;
        }
        let drop = keep_from.saturating_sub(self.exp); // digits dropped from the right, > 0
        let len = self.digits.len() as i64;
        if drop > len {
            *self = Digits::zero();
            return;
        }
        let keep = (len - drop) as usize;
        let first = self.digits.get(keep).copied().unwrap_or(0);
        let rest_nonzero = self.digits.iter().skip(keep + 1).any(|d| *d != 0);
        let last_kept = if keep == 0 {
            0
        } else {
            self.digits.get(keep - 1).copied().unwrap_or(0)
        };
        let up = first > 5 || (first == 5 && (rest_nonzero || last_kept % 2 == 1));
        self.digits.truncate(keep);
        self.exp = keep_from;
        if up {
            let mut i = self.digits.len();
            loop {
                if i == 0 {
                    self.digits.insert(0, 1);
                    break;
                }
                i -= 1;
                match self.digits.get_mut(i) {
                    Some(d) if *d == 9 => *d = 0,
                    Some(d) => {
                        *d += 1;
                        break;
                    }
                    None => break,
                }
            }
        }
        self.normalize();
    }

    /// The digits before the point and after it, without leading or trailing zeros.
    fn split(&self) -> (Vec<u8>, Vec<u8>) {
        if self.is_zero() {
            return (Vec::new(), Vec::new());
        }
        let mag = self.magnitude();
        let mut int = Vec::new();
        let mut frac = Vec::new();
        if mag > 0 {
            int.extend(
                self.digits
                    .iter()
                    .take(mag.min(self.digits.len() as i64) as usize),
            );
            for _ in 0..self.exp.max(0) {
                int.push(0);
            }
        }
        if mag < 0 {
            for _ in 0..mag.saturating_neg() {
                frac.push(0);
            }
        }
        frac.extend(self.digits.iter().skip(mag.max(0) as usize));
        while frac.last() == Some(&0) {
            frac.pop();
        }
        (int, frac)
    }
}

/// The absolute value of a finite number as digits, with the fewest significant digits that read back as the same value.
pub(crate) fn digits_of(value: &Atomic) -> Option<Digits> {
    match value {
        Atomic::Integer(_, i) => Some(Digits::from_str_digits(&i.to_string(), 0)),
        Atomic::Decimal(d) => {
            let scale = i64::from(d.scale());
            Some(Digits::from_str_digits(
                &d.mantissa().unsigned_abs().to_string(),
                scale.saturating_neg(),
            ))
        }
        Atomic::Double(d) => float_digits(&format!("{:e}", d.0.abs())),
        Atomic::Float(f) => float_digits(&format!("{:e}", f.0.abs())),
        _ => None,
    }
}

/// `1.2345e-7` (Rust's shortest round-trip form) as digits.
fn float_digits(s: &str) -> Option<Digits> {
    let (mantissa, exp) = s.split_once('e')?;
    let exp: i64 = exp.parse().ok()?;
    let fraction = mantissa
        .split_once('.')
        .map(|(_, f)| f.len() as i64)
        .unwrap_or(0);
    Some(Digits::from_str_digits(
        mantissa,
        exp.saturating_sub(fraction),
    ))
}

/// One analysed sub-picture (F&O 3.1 §4.7.4).
#[derive(Debug, Clone, Default)]
struct SubPicture {
    prefix: String,
    suffix: String,
    integer_grouping: Vec<usize>,
    regular_grouping: Option<usize>,
    min_int: usize,
    scaling: usize,
    fraction_grouping: Vec<usize>,
    min_frac: usize,
    max_frac: usize,
    /// `Some(minimum exponent size)` when the sub-picture has an exponent.
    min_exp: Option<usize>,
    percent: bool,
    per_mille: bool,
}

/// An invalid picture (`why` documents the rule it breaks).
fn bad(_why: &str) -> error::Error {
    error::Error::FODF1310
}

fn analyse(picture: &str, f: &DecimalFormat) -> error::Result<SubPicture> {
    let chars: Vec<char> = picture.chars().collect();
    let is_digit = |c: char| f.digit_value(c).is_some();
    let base_active = |c: char| {
        c == f.decimal_separator
            || c == f.grouping_separator
            || c == f.digit
            || c == f.pattern_separator
            || is_digit(c)
    };
    // Rule 9: an exponent separator is one when active characters come before and after it.
    let active: Vec<bool> = chars
        .iter()
        .enumerate()
        .map(|(i, c)| {
            if base_active(*c) {
                return true;
            }
            *c == f.exponent_separator
                && chars.iter().take(i).any(|c| base_active(*c))
                && chars.iter().skip(i + 1).any(|c| base_active(*c))
        })
        .collect();
    let exponent_positions: Vec<usize> = chars
        .iter()
        .enumerate()
        .filter(|(i, c)| {
            **c == f.exponent_separator && !base_active(**c) && active.get(*i) == Some(&true)
        })
        .map(|(i, _)| i)
        .collect();
    if exponent_positions.len() > 1 {
        return Err(bad("more than one exponent separator"));
    }
    let exponent_at = exponent_positions.first().copied();
    let first_active = active.iter().position(|a| *a);
    let last_active = active.iter().rposition(|a| *a);
    let (Some(first), Some(last)) = (first_active, last_active) else {
        return Err(bad("no digit"));
    };
    // Rule 5: no passive character between active ones.
    if active
        .iter()
        .skip(first)
        .take(last.saturating_sub(first) + 1)
        .any(|a| !*a)
    {
        return Err(bad("a passive character between active ones"));
    }
    let prefix: String = chars.iter().take(first).collect();
    let suffix: String = chars.iter().skip(last + 1).collect();
    let count = |c: char| chars.iter().filter(|x| **x == c).count();
    if count(f.decimal_separator) > 1 {
        return Err(bad("two decimal separators"));
    }
    let percent = count(f.percent) > 0;
    let per_mille = count(f.per_mille) > 0;
    if count(f.percent) + count(f.per_mille) > 1 {
        return Err(bad("more than one percent or per-mille"));
    }
    if (percent || per_mille) && exponent_at.is_some() {
        return Err(bad("percent with an exponent"));
    }
    let body: &[char] = chars.get(first..=last).unwrap_or(&[]);
    let exp_rel = exponent_at.map(|e| e.saturating_sub(first));
    let (mantissa, exponent): (&[char], &[char]) = match exp_rel {
        Some(e) => (
            body.get(..e).unwrap_or(&[]),
            body.get(e + 1..).unwrap_or(&[]),
        ),
        None => (body, &[]),
    };
    if exponent_at.is_some() && (exponent.is_empty() || exponent.iter().any(|c| !is_digit(*c))) {
        return Err(bad("an exponent that is not only digits"));
    }
    let dot = mantissa.iter().position(|c| *c == f.decimal_separator);
    let (int, frac): (&[char], &[char]) = match dot {
        Some(d) => (
            mantissa.get(..d).unwrap_or(&[]),
            mantissa.get(d + 1..).unwrap_or(&[]),
        ),
        None => (mantissa, &[]),
    };
    let digit_sign = |c: char| c == f.digit || is_digit(c);
    if !mantissa.iter().any(|c| digit_sign(*c)) {
        return Err(bad("no digit in the mantissa"));
    }
    // Rules 6 and 7: grouping separators.
    if dot.is_some()
        && (int.last() == Some(&f.grouping_separator)
            || frac.first() == Some(&f.grouping_separator))
    {
        return Err(bad("a grouping separator next to the decimal separator"));
    }
    if dot.is_none() && int.last() == Some(&f.grouping_separator) {
        return Err(bad("a grouping separator at the end of the integer part"));
    }
    if mantissa
        .windows(2)
        .any(|w| w.iter().all(|c| *c == f.grouping_separator))
    {
        return Err(bad("two grouping separators"));
    }
    // Rule 8.
    let mut seen_digit = false;
    for c in int {
        if is_digit(*c) {
            seen_digit = true;
        } else if *c == f.digit && seen_digit {
            return Err(bad("an optional digit after a mandatory one"));
        }
    }
    let mut seen_optional = false;
    for c in frac {
        if *c == f.digit {
            seen_optional = true;
        } else if is_digit(*c) && seen_optional {
            return Err(bad("a mandatory digit after an optional one"));
        }
    }
    let mut p = SubPicture {
        prefix,
        suffix,
        percent,
        per_mille,
        ..SubPicture::default()
    };
    let mut digits_right = 0usize;
    for c in int.iter().rev() {
        if *c == f.grouping_separator {
            p.integer_grouping.push(digits_right);
        } else if digit_sign(*c) {
            digits_right += 1;
        }
    }
    let int_digit_signs = digits_right;
    if let Some(g) = p.integer_grouping.iter().copied().min().filter(|g| *g > 0) {
        let all_multiples = p.integer_grouping.iter().all(|x| x % g == 0);
        let every = (1..)
            .map(|k: usize| k.saturating_mul(g))
            .take_while(|m| *m < int_digit_signs)
            .all(|m| p.integer_grouping.contains(&m));
        if all_multiples && every {
            p.regular_grouping = Some(g);
        }
    }
    p.min_int = int.iter().filter(|c| is_digit(**c)).count();
    p.scaling = p.min_int;
    let mut digits_left = 0usize;
    for c in frac {
        if *c == f.grouping_separator {
            p.fraction_grouping.push(digits_left);
        } else if digit_sign(*c) {
            digits_left += 1;
        }
    }
    p.min_frac = frac.iter().filter(|c| is_digit(**c)).count();
    p.max_frac = digits_left;
    if exponent_at.is_some() {
        p.min_exp = Some(exponent.len().max(1));
    }
    if p.min_int == 0 && p.max_frac == 0 {
        if p.min_exp.is_some() {
            p.min_frac = 1;
            p.max_frac = 1;
        } else {
            p.min_int = 1;
        }
    }
    if p.min_exp.is_some() && p.min_int == 0 && int.iter().any(|c| *c == f.digit) {
        p.min_int = 1;
    }
    if p.min_int == 0 && p.min_frac == 0 {
        p.min_frac = 1;
    }
    Ok(p)
}

/// The decimal format a `format-number` call names (F&O 3.1 §4.7.2 rules 5 and 6).
fn decimal_format_named(sc: &StaticContext, name: Option<&str>) -> error::Result<DecimalFormat> {
    let name = name.map(str::trim).filter(|n| !n.is_empty());
    let Some(name) = name else {
        return sc.decimal_format(None).ok_or(error::Error::FODF1280);
    };
    let owned = if let Some(rest) = name.strip_prefix("Q{") {
        let (uri, local) = rest.split_once('}').ok_or(error::Error::FODF1280)?;
        if !is_ncname(local) || uri.contains('{') {
            return Err(error::Error::FODF1280);
        }
        OwnedName::new(local.to_owned(), uri.to_owned(), String::new())
    } else {
        match name.split_once(':') {
            Some((prefix, local)) => {
                if !is_ncname(prefix) || !is_ncname(local) {
                    return Err(error::Error::FODF1280);
                }
                match sc.namespaces().by_prefix(prefix) {
                    Some(uri) => {
                        OwnedName::new(local.to_owned(), uri.to_owned(), prefix.to_owned())
                    }
                    // The host language's own prefixes (XQuery's prolog and predeclared ones, a stylesheet's namespace
                    // declarations) are not all in the engine's static context: the declaration's name as written then decides.
                    None => {
                        return sc
                            .decimal_formats()
                            .iter()
                            .find(|(n, _)| {
                                n.as_ref().is_some_and(|n| {
                                    n.prefix() == prefix && n.local_name() == local
                                })
                            })
                            .map(|(_, f)| f.clone())
                            .ok_or(error::Error::FODF1280);
                    }
                }
            }
            None if is_ncname(name) => {
                OwnedName::new(name.to_owned(), String::new(), String::new())
            }
            None => return Err(error::Error::FODF1280),
        }
    };
    sc.decimal_format(Some(&owned))
        .ok_or(error::Error::FODF1280)
}

pub(crate) fn is_ncname(s: &str) -> bool {
    let mut cs = s.chars();
    let start = |c: char| c.is_alphabetic() || c == '_';
    match cs.next() {
        Some(c) if start(c) => cs.all(|c| {
            start(c) || c.is_alphanumeric() || matches!(c, '-' | '.' | '\u{B7}') || is_combining(c)
        }),
        _ => false,
    }
}

fn is_combining(c: char) -> bool {
    matches!(c as u32, 0x300..=0x36F | 0x203F..=0x2040)
}

/// Whether a number is negative (negative zero counts for doubles and floats), NaN, infinite.
fn sign_of(value: &Atomic) -> (bool, bool, bool) {
    match value {
        Atomic::Integer(_, i) => (**i < IBig::from(0), false, false),
        Atomic::Decimal(d) => (d.is_sign_negative() && !d.is_zero(), false, false),
        Atomic::Double(d) => (
            d.0.is_sign_negative() && !d.0.is_nan(),
            d.0.is_nan(),
            d.0.is_infinite(),
        ),
        Atomic::Float(f) => (
            f.0.is_sign_negative() && !f.0.is_nan(),
            f.0.is_nan(),
            f.0.is_infinite(),
        ),
        _ => (false, true, false),
    }
}

/// Format `value` (`None`: NaN) with `picture` and the decimal format `f`.
pub fn format_number_with(
    value: Option<&Atomic>,
    picture: &str,
    f: &DecimalFormat,
) -> error::Result<String> {
    let mut parts = picture.split(f.pattern_separator);
    let positive_picture = parts.next().unwrap_or("");
    let negative_picture = parts.next();
    if parts.next().is_some() {
        return Err(bad("more than two sub-pictures"));
    }
    let positive = analyse(positive_picture, f)?;
    let negative = match negative_picture {
        Some(n) => analyse(n, f)?,
        None => {
            let mut n = positive.clone();
            n.prefix = format!("{}{}", f.minus_sign, positive.prefix);
            n
        }
    };
    let Some(value) = value else {
        return Ok(f.nan.clone());
    };
    let (negative_value, nan, infinite) = sign_of(value);
    if nan {
        return Ok(f.nan.clone());
    }
    let p = if negative_value { &negative } else { &positive };
    let multiplier: i64 = if p.percent {
        2
    } else if p.per_mille {
        3
    } else {
        0
    };
    // Rule 3: a double or float multiplied past its range is infinity.
    let overflows = match value {
        Atomic::Double(d) => (d.0 * 10f64.powi(multiplier as i32)).is_infinite(),
        Atomic::Float(x) => (x.0 * 10f32.powi(multiplier as i32)).is_infinite(),
        _ => false,
    };
    if infinite || overflows {
        return Ok(format!("{}{}{}", p.prefix, f.infinity, p.suffix));
    }
    // A double or float is multiplied as one (its rounding is part of the result); a decimal or an integer exactly.
    let scaled = match value {
        Atomic::Double(d) if multiplier > 0 => {
            Atomic::Double((d.0 * 10f64.powi(multiplier as i32)).into())
        }
        Atomic::Float(x) if multiplier > 0 => {
            Atomic::Float((x.0 * 10f32.powi(multiplier as i32)).into())
        }
        _ => value.clone(),
    };
    let mut d = digits_of(&scaled).ok_or(error::Error::XPTY0004)?;
    if !d.is_zero() && matches!(value, Atomic::Integer(..) | Atomic::Decimal(_)) {
        d.exp = d.exp.saturating_add(multiplier);
    }
    let mut exponent: i64 = 0;
    if p.min_exp.is_some() && !d.is_zero() {
        exponent = d.magnitude().saturating_sub(p.scaling as i64);
        d.exp = d.exp.saturating_sub(exponent);
        // (A mantissa that rounding makes one digit longer stays so: `format-number(0.99999999, '0.0e0')` is `10.0e-1`.)
        d.round(p.max_frac as i64);
    } else {
        d.round(p.max_frac as i64);
    }
    let (mut int, mut frac) = d.split();
    while int.len() < p.min_int {
        int.insert(0, 0);
    }
    while frac.len() < p.min_frac {
        frac.push(0);
    }
    crate::limits::string(
        int.len()
            .saturating_add(frac.len())
            .saturating_add(picture.len())
            .saturating_mul(4),
    )?;
    let mut out =
        String::with_capacity(p.prefix.len() + int.len() * 2 + frac.len() * 2 + p.suffix.len() + 8);
    out.push_str(&p.prefix);
    let n = int.len();
    for (i, digit) in int.iter().enumerate() {
        out.push(family_digit(f.zero_digit, u32::from(*digit)));
        let right = n - i - 1; // digits to the right of this one in the integer part
        if right > 0 {
            let group = match p.regular_grouping {
                Some(g) => right % g == 0,
                None => p.integer_grouping.contains(&right),
            };
            if group {
                out.push(f.grouping_separator);
            }
        }
    }
    if !frac.is_empty() {
        out.push(f.decimal_separator);
        for (i, digit) in frac.iter().enumerate() {
            if i > 0 && p.fraction_grouping.contains(&i) {
                out.push(f.grouping_separator);
            }
            out.push(family_digit(f.zero_digit, u32::from(*digit)));
        }
    }
    if let Some(min_exp) = p.min_exp {
        out.push(f.exponent_separator);
        if exponent < 0 {
            out.push(f.minus_sign);
        }
        let e = exponent.unsigned_abs().to_string();
        for _ in e.len()..min_exp {
            out.push(f.zero_digit);
        }
        for b in e.bytes() {
            out.push(family_digit(
                f.zero_digit,
                u32::from(b.saturating_sub(b'0')),
            ));
        }
    }
    out.push_str(&p.suffix);
    Ok(out)
}

#[xpath_fn("fn:format-number($value as xs:numeric?, $picture as xs:string) as xs:string")]
fn format_number2(
    context: &DynamicContext,
    value: Option<Atomic>,
    picture: &str,
) -> error::Result<String> {
    let f = decimal_format_named(context.static_context(), None)?;
    format_number_with(value.as_ref(), picture, &f)
}

#[xpath_fn("fn:format-number($value as xs:numeric?, $picture as xs:string, $decimal_format_name as xs:string?) as xs:string")]
fn format_number3(
    context: &DynamicContext,
    value: Option<Atomic>,
    picture: &str,
    decimal_format_name: Option<&str>,
) -> error::Result<String> {
    let f = decimal_format_named(context.static_context(), decimal_format_name)?;
    format_number_with(value.as_ref(), picture, &f)
}

pub(crate) fn static_function_descriptions() -> Vec<StaticFunctionDescription> {
    vec![
        wrap_xpath_fn!(format_number2),
        wrap_xpath_fn!(format_number3),
    ]
}
