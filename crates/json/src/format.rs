//! The `format` keyword: an example of each format that is known, and whether a text is one. A schema of a recent draft only
//! annotates with `format`, so a text that does not fit is warned about and never makes a document invalid. What cannot be told
//! reliably (`regex`, whose dialect is not this crate's; `idn-email` and `uri-template`; names of other vocabularies) is not judged.

use std::net::{Ipv4Addr, Ipv6Addr};

use chrono::NaiveDate;

/// A text of the format `name`: what a sample writes and what a warning shows.
pub(crate) fn example(name: &str) -> Option<&'static str> {
    Some(match name {
        "date-time" => "2000-01-01T00:00:00Z",
        "date" => "2000-01-01",
        "time" => "00:00:00Z",
        "duration" => "P1D",
        "email" | "idn-email" => "user@example.com",
        "hostname" | "idn-hostname" => "example.com",
        "ipv4" => "192.0.2.1",
        "ipv6" => "2001:db8::1",
        "uri" | "uri-reference" | "iri" | "iri-reference" => "https://example.com/",
        "uri-template" => "https://example.com/{id}",
        "uuid" => "00000000-0000-0000-0000-000000000000",
        "json-pointer" => "/a",
        "relative-json-pointer" => "0",
        "regex" => ".*",
        _ => return None,
    })
}

/// Whether `text` is of the format `name`; `None` when the format is not judged.
pub(crate) fn fits(name: &str, text: &str) -> Option<bool> {
    let bytes = text.as_bytes();
    Some(match name {
        "date-time" => match bytes.get(10) {
            Some(b'T' | b't') => text.get(..10).is_some_and(date) && text.get(11..).is_some_and(time),
            _ => false,
        },
        "date" => date(text),
        "time" => time(text),
        "duration" => duration(text),
        "email" => email(text),
        "hostname" => hostname(text),
        "ipv4" => text.parse::<Ipv4Addr>().is_ok(),
        "ipv6" => text.parse::<Ipv6Addr>().is_ok(),
        "uri" => reference(text, false) && has_scheme(text),
        "uri-reference" => reference(text, false),
        "iri" => reference(text, true) && has_scheme(text),
        "iri-reference" => reference(text, true),
        "uuid" => {
            bytes.len() == 36 && bytes.iter().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { *b == b'-' } else { b.is_ascii_hexdigit() })
        }
        "json-pointer" => pointer(text),
        "relative-json-pointer" => {
            let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
            let rest = text.get(digits..).unwrap_or_default();
            digits > 0 && (digits == 1 || bytes.first() != Some(&b'0')) && (rest == "#" || pointer(rest))
        }
        _ => return None,
    })
}

/// `text` as a number when it is exactly `width` digits.
fn digits(text: &str, width: usize) -> Option<u32> {
    (text.len() == width && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok()).flatten()
}

/// `YYYY-MM-DD`, a day there is.
fn date(text: &str) -> bool {
    let part = |from: usize, to: usize| text.get(from..to).and_then(|p| digits(p, to - from));
    let dashes = text.as_bytes().get(4) == Some(&b'-') && text.as_bytes().get(7) == Some(&b'-');
    match (text.len(), dashes, part(0, 4), part(5, 7), part(8, 10)) {
        (10, true, Some(year), Some(month), Some(day)) => i32::try_from(year).ok().and_then(|y| NaiveDate::from_ymd_opt(y, month, day)).is_some(),
        _ => false,
    }
}

/// `HH:MM:SS`, a fraction if wanted, and the offset (`Z` or `±HH:MM`) that RFC 3339 requires.
fn time(text: &str) -> bool {
    let two = |from: usize, most: u32| text.get(from..from + 2).and_then(|p| digits(p, 2)).is_some_and(|n| n <= most);
    let bytes = text.as_bytes();
    // (60 is a leap second.)
    if !(two(0, 23) && bytes.get(2) == Some(&b':') && two(3, 59) && bytes.get(5) == Some(&b':') && two(6, 60)) {
        return false;
    }
    let mut rest = text.get(8..).unwrap_or_default();
    if let Some(fraction) = rest.strip_prefix('.') {
        let count = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if count == 0 {
            return false;
        }
        rest = fraction.get(count..).unwrap_or_default();
    }
    match rest.as_bytes() {
        [b'Z' | b'z'] => true,
        [b'+' | b'-', _, _, b':', _, _] => {
            rest.get(1..3).and_then(|p| digits(p, 2)).is_some_and(|h| h <= 23) && rest.get(4..6).and_then(|p| digits(p, 2)).is_some_and(|m| m <= 59)
        }
        _ => false,
    }
}

/// An ISO 8601 duration as RFC 3339 writes it: `P1Y2M3DT4H5M6S` with any parts left out, but not all, or `P2W`.
fn duration(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('P') else { return false };
    if let Some(weeks) = rest.strip_suffix('W') {
        return !weeks.is_empty() && weeks.bytes().all(|b| b.is_ascii_digit());
    }
    let (days, times) = match rest.split_once('T') {
        Some((days, times)) => (days, Some(times)),
        None => (rest, None),
    };
    // Each unit at most once, in this order, after its number.
    let parts = |text: &str, units: &str| {
        let mut units = units.chars();
        let mut number = false;
        for c in text.chars() {
            if c.is_ascii_digit() {
                number = true;
            } else if number && units.any(|u| u == c) {
                number = false;
            } else {
                return false;
            }
        }
        !number
    };
    match times {
        Some(times) => parts(days, "YMD") && !times.is_empty() && parts(times, "HMS"),
        None => !days.is_empty() && parts(days, "YMD"),
    }
}

/// An address: something, an `@`, a domain, and no space outside a quoted local part. (Not the whole of RFC 5321: a warning about
/// an address that works would be worse than none about one that does not.)
fn email(text: &str) -> bool {
    let Some((local, domain)) = text.rsplit_once('@') else { return false };
    let quoted = local.len() >= 2 && local.starts_with('"') && local.ends_with('"');
    !local.is_empty()
        && !domain.is_empty()
        && (quoted || !local.contains(|c: char| c.is_whitespace() || c == '@'))
        && !domain.contains(char::is_whitespace)
}

/// A host name (RFC 1123): labels of letters, digits and inner hyphens, at most 63 each and 253 together.
fn hostname(text: &str) -> bool {
    let name = text.strip_suffix('.').unwrap_or(text);
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

/// Whether `text` could be a URI reference (RFC 3986), or with `international` an IRI reference (RFC 3987): no space, control or
/// delimiter that has to be percent-encoded, and every `%` followed by two hex digits.
fn reference(text: &str, international: bool) -> bool {
    let bytes = text.as_bytes();
    text.chars().all(|c| !c.is_whitespace() && !c.is_control() && !"<>\"{}|\\^`".contains(c) && (international || c.is_ascii()))
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| *b != b'%' || bytes.get(i.saturating_add(1)..i.saturating_add(3)).is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit)))
}

/// Whether it starts with a scheme and a colon.
fn has_scheme(text: &str) -> bool {
    text.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    })
}

/// A JSON Pointer (RFC 6901): empty, or `/` and tokens in which `~` is followed by 0 or 1.
fn pointer(text: &str) -> bool {
    (text.is_empty() || text.starts_with('/')) && text.split('~').skip(1).all(|after| after.starts_with('0') || after.starts_with('1'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_format_takes_what_it_names_and_not_what_it_does_not() {
        let cases: &[(&str, &[&str], &[&str])] = &[
            (
                "date-time",
                &["2024-02-29T23:59:60Z", "2000-01-01t10:20:30.5+01:00"],
                &["2023-02-29T00:00:00Z", "2000-01-01 00:00:00Z", "2000-01-01T00:00:00", "2000-01-01", "é000-01-01T00:00:00Z"],
            ),
            ("date", &["2024-02-29", "0000-01-01"], &["2023-02-29", "2024-13-01", "24-01-01", "2024/01/01", "2024-1-1", "２０２４-01-01"]),
            ("time", &["00:00:00Z", "23:59:59.999-23:59"], &["24:00:00Z", "10:20Z", "10:20:30", "10:20:30.Z", "10:20:30+1:00", "1é:20:30Z"]),
            ("duration", &["P1D", "P1Y2M3DT4H5M6S", "PT0S", "P2W"], &["P", "PT", "1D", "P1S", "PT1D", "P1D1Y", "P1", "P1.5D", "PW"]),
            ("email", &["a@b", "first.last+x@example.com", "\"a b\"@example.com"], &["a", "@b", "a@", "a b@c.de", "a@b c"]),
            ("hostname", &["localhost", "a-b.example.com."], &["", "-a.com", "a-.com", "a..b", "a_b", "a b"]),
            ("ipv4", &["0.0.0.0", "255.255.255.255"], &["256.0.0.1", "01.2.3.4", "1.2.3"]),
            ("ipv6", &["::1", "2001:db8::192.0.2.1"], &["1.2.3.4", "2001:db8::g", "fe80::1%eth0"]),
            ("uri", &["urn:x", "https://e.de/a%20b?q=1#f", "mailto:a@b"], &["/a", "a b:c", "http://e.de/%2", "http://é.de", "1:a"]),
            ("uri-reference", &["", "../a", "#f"], &["a b", "a\\b", "%zz"]),
            ("iri", &["http://é.de/ä"], &["é"]),
            ("uuid", &["12345678-9abc-DEF0-1234-567890abcdef"], &["12345678-9abc-def0-1234-567890abcde", "123456789abcdef01234567890abcdef"]),
            ("json-pointer", &["", "/a/0", "/~0~1"], &["a", "/~", "/~2"]),
            ("relative-json-pointer", &["0", "1/a", "12#"], &["", "/a", "01", "1a"]),
        ];
        for (name, good, bad) in cases {
            for text in *good {
                assert_eq!(fits(name, text), Some(true), "{name} {text:?}");
            }
            for text in *bad {
                assert_eq!(fits(name, text), Some(false), "{name} {text:?}");
            }
        }
        for name in ["regex", "idn-email", "uri-template", "int32", ""] {
            assert_eq!(fits(name, "("), None, "{name} is not judged");
        }
    }

    #[test]
    fn every_example_is_of_its_format() {
        for name in
            ["date-time", "date", "time", "duration", "email", "hostname", "ipv4", "ipv6", "uri", "uuid", "json-pointer", "relative-json-pointer"]
        {
            let example = example(name).unwrap_or_default();
            assert_eq!(fits(name, example), Some(true), "{name} {example:?}");
        }
    }
}
