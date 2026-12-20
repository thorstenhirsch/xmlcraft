//! XmlCraft patch: `fn:format-integer` (F&O 3.1 §4.6.1) and `fn:format-date`, `fn:format-dateTime`, `fn:format-time` (§9.8),
//! written from the specification. English only: another language falls back to English and says so with a `[Language: en]`
//! prefix, another calendar to the Gregorian one with `[Calendar: AD]`, as §9.8.4.8 allows.
//!
//! Pictures are untrusted: widths are capped at [`MAX_WIDTH`] (more is XPDY0130, an implementation limit), nothing is indexed, and
//! dates come from chrono.

use chrono::{Datelike, FixedOffset, NaiveDate, NaiveTime, Timelike};
use ibig::IBig;
use xee_xpath_macros::xpath_fn;

use crate::atomic::{NaiveDateTimeWithOffset, NaiveDateWithOffset, NaiveTimeWithOffset};
use crate::context::{digit_family_zero, family_digit};
use crate::error;
use crate::function::StaticFunctionDescription;
use crate::wrap_xpath_fn;

/// The widest output one component may ask for.
const MAX_WIDTH: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Lower,
    Upper,
    Title,
}

/// A primary format token.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Primary {
    /// A decimal digit pattern: its digit family, mandatory and optional digits, and grouping separators (position from the
    /// right in digits, character); `regular` when they repeat.
    Digits {
        zero: char,
        mandatory: usize,
        optional: usize,
        groups: Vec<(usize, char)>,
        regular: Option<(usize, char)>,
    },
    Alpha(Case),
    Roman(Case),
    Words(Case),
    Names(Case),
}

/// Read a decimal digit pattern, or `None` when `token` has no decimal digit (it is another kind of token).
fn digit_pattern(token: &str) -> Option<Result<Primary, ()>> {
    let zero = token.chars().find_map(digit_family_zero)?;
    let mut mandatory = 0usize;
    let mut optional = 0usize;
    let mut separators: Vec<(usize, char)> = Vec::new(); // (digit signs to the left, character)
    let mut previous_separator = true; // at the start, a separator is not allowed
    for c in token.chars() {
        if c == '#' {
            if mandatory > 0 {
                return Some(Err(()));
            }
            optional += 1;
            previous_separator = false;
        } else if let Some(z) = digit_family_zero(c) {
            if z != zero {
                return Some(Err(()));
            }
            mandatory += 1;
            previous_separator = false;
        } else if c.is_alphanumeric() {
            return Some(Err(()));
        } else {
            if previous_separator {
                return Some(Err(()));
            }
            separators.push((mandatory + optional, c));
            previous_separator = true;
        }
    }
    if previous_separator {
        return Some(Err(()));
    }
    let total = mandatory + optional;
    let mut groups: Vec<(usize, char)> = separators
        .iter()
        .map(|(left, c)| (total.saturating_sub(*left), *c))
        .collect();
    groups.sort_unstable();
    let regular = match groups.first() {
        Some((g, c)) if *g > 0 => {
            let same = groups.iter().all(|(_, d)| d == c);
            let multiples = groups
                .iter()
                .enumerate()
                .all(|(i, (p, _))| *p == g.saturating_mul(i + 1))
                && groups.len().saturating_add(1).saturating_mul(*g) >= total;
            (same && multiples).then_some((*g, *c))
        }
        _ => None,
    };
    Some(Ok(Primary::Digits {
        zero,
        mandatory,
        optional,
        groups,
        regular,
    }))
}

/// Read a primary format token; a token for a numbering this processor does not have is `1` (F&O 3.1 §4.6.1).
fn primary(token: &str, names: bool) -> Result<Primary, ()> {
    if let Some(p) = digit_pattern(token) {
        return p;
    }
    Ok(match token {
        "A" => Primary::Alpha(Case::Upper),
        "a" => Primary::Alpha(Case::Lower),
        "I" => Primary::Roman(Case::Upper),
        "i" => Primary::Roman(Case::Lower),
        "W" => Primary::Words(Case::Upper),
        "w" => Primary::Words(Case::Lower),
        "Ww" => Primary::Words(Case::Title),
        "N" if names => Primary::Names(Case::Upper),
        "n" if names => Primary::Names(Case::Lower),
        "Nn" if names => Primary::Names(Case::Title),
        _ => one(),
    })
}

fn one() -> Primary {
    Primary::Digits {
        zero: '0',
        mandatory: 1,
        optional: 0,
        groups: Vec::new(),
        regular: None,
    }
}

fn cased(s: &str, case: Case) -> String {
    match case {
        Case::Lower => s.to_lowercase(),
        Case::Upper => s.to_uppercase(),
        Case::Title => {
            let mut out = String::with_capacity(s.len());
            let mut start = true;
            for c in s.chars() {
                if start {
                    out.extend(c.to_uppercase());
                } else {
                    out.push(c);
                }
                start = c == ' ' || c == '-';
            }
            out
        }
    }
}

const ONES: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];
const TENS: [&str; 10] = [
    "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];
const SCALES: [(u128, &str); 6] = [
    (1_000_000_000_000_000_000, "quintillion"),
    (1_000_000_000_000_000, "quadrillion"),
    (1_000_000_000_000, "trillion"),
    (1_000_000_000, "billion"),
    (1_000_000, "million"),
    (1_000, "thousand"),
];

/// A number below a thousand in English words.
fn words_below_thousand(n: u128, out: &mut Vec<String>) {
    let hundreds = n / 100;
    let rest = n % 100;
    if hundreds > 0 {
        out.push(
            ONES.get(hundreds as usize)
                .copied()
                .unwrap_or("")
                .to_owned(),
        );
        out.push("hundred".to_owned());
        if rest > 0 {
            out.push("and".to_owned());
        }
    }
    if rest == 0 {
        return;
    }
    if rest < 20 {
        out.push(ONES.get(rest as usize).copied().unwrap_or("").to_owned());
    } else {
        let t = TENS.get((rest / 10) as usize).copied().unwrap_or("");
        if rest % 10 == 0 {
            out.push(t.to_owned());
        } else {
            out.push(format!(
                "{t}-{}",
                ONES.get((rest % 10) as usize).copied().unwrap_or("")
            ));
        }
    }
}

/// A number in English words (`one thousand two hundred and thirty-four`), or `None` past the largest scale.
fn words(n: u128) -> Option<String> {
    if n == 0 {
        return Some("zero".to_owned());
    }
    if n >= 1_000_000_000_000_000_000_000 {
        return None;
    }
    let mut out = Vec::new();
    let mut rest = n;
    for (scale, name) in SCALES {
        let part = rest / scale;
        if part > 0 {
            words_below_thousand(part, &mut out);
            out.push(name.to_owned());
            rest %= scale;
        }
    }
    if rest > 0 {
        if !out.is_empty() && rest < 100 {
            out.push("and".to_owned());
        }
        words_below_thousand(rest, &mut out);
    }
    Some(out.join(" "))
}

/// The ordinal of an English number in words (`twenty-first`).
fn ordinal_words(cardinal: &str) -> String {
    let (head, last) = match cardinal.rfind([' ', '-']) {
        Some(i) => cardinal.split_at(i.saturating_add(1)),
        None => ("", cardinal),
    };
    let last = match last {
        "one" => "first".to_owned(),
        "two" => "second".to_owned(),
        "three" => "third".to_owned(),
        "five" => "fifth".to_owned(),
        "eight" => "eighth".to_owned(),
        "nine" => "ninth".to_owned(),
        "twelve" => "twelfth".to_owned(),
        w if w.ends_with('y') => format!("{}ieth", w.trim_end_matches('y')),
        w => format!("{w}th"),
    };
    format!("{head}{last}")
}

fn ordinal_suffix(n: &IBig) -> &'static str {
    let last_two = (n % IBig::from(100u8)).to_string();
    let v: u32 = last_two.parse().unwrap_or(0);
    if (11..=13).contains(&v) {
        return "th";
    }
    match v % 10 {
        1 => "st",
        2 => "nd",
        3 => "rd",
        _ => "th",
    }
}

fn roman(mut n: u128) -> String {
    const R: [(u128, &str); 13] = [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut out = String::new();
    for (v, s) in R {
        while n >= v {
            out.push_str(s);
            n -= v;
        }
    }
    out
}

fn alpha(mut n: u128) -> String {
    let mut out = Vec::new();
    while n > 0 {
        n -= 1;
        out.push(char::from(b'a' + (n % 26) as u8));
        n /= 26;
    }
    out.iter().rev().collect()
}

/// Write the decimal digits `digits` (ASCII) with a digit pattern: padded to `min` (at least the mandatory digits), grouped.
fn with_digit_pattern(
    digits: &str,
    zero: char,
    mandatory: usize,
    groups: &[(usize, char)],
    regular: Option<(usize, char)>,
    min: usize,
) -> String {
    let width = mandatory.max(min);
    let mut ds: Vec<u32> = digits
        .bytes()
        .map(|b| u32::from(b.saturating_sub(b'0')))
        .collect();
    while ds.len() < width {
        ds.insert(0, 0);
    }
    let n = ds.len();
    let mut out = String::with_capacity(n * 2);
    for (i, d) in ds.iter().enumerate() {
        out.push(family_digit(zero, *d));
        let right = n - i - 1;
        if right == 0 {
            continue;
        }
        let separator = match regular {
            Some((g, c)) if right % g == 0 => Some(c),
            Some(_) => None,
            None => groups.iter().find(|(p, _)| *p == right).map(|(_, c)| *c),
        };
        if let Some(c) = separator {
            out.push(c);
        }
    }
    out
}

/// Format a non-negative integer with a primary token. `min`/`max` are a width modifier's (dates); `None` from a numbering that
/// cannot show the number (then the caller falls back to decimal).
fn format_natural(n: &IBig, p: &Primary, ordinal: bool, min: usize) -> Option<String> {
    let small: Option<u128> = n.to_string().parse().ok();
    Some(match p {
        Primary::Digits {
            zero,
            mandatory,
            groups,
            regular,
            ..
        } => {
            let mut s =
                with_digit_pattern(&n.to_string(), *zero, *mandatory, groups, *regular, min);
            if ordinal {
                s.push_str(ordinal_suffix(n));
            }
            s
        }
        Primary::Alpha(case) => {
            let v = small.filter(|v| *v > 0)?;
            cased(&alpha(v), *case)
        }
        Primary::Roman(case) => {
            let v = small.filter(|v| (1..=4999).contains(v))?;
            cased(
                &roman(v),
                if *case == Case::Upper {
                    Case::Upper
                } else {
                    Case::Lower
                },
            )
        }
        Primary::Words(case) | Primary::Names(case) => {
            let w = words(small?)?;
            let w = if ordinal { ordinal_words(&w) } else { w };
            cased(&w, *case)
        }
    })
}

fn integer_picture_error() -> error::Error {
    error::Error::FODF1310
}

/// `fn:format-integer`.
pub(crate) fn format_integer_with(value: &IBig, picture: &str) -> error::Result<String> {
    // The format modifier follows the last semicolon.
    let (token, modifier) = match picture.rfind(';') {
        Some(i) => (
            picture.get(..i).unwrap_or(""),
            picture.get(i + 1..).unwrap_or(""),
        ),
        None => (picture, ""),
    };
    if token.is_empty() {
        return Err(integer_picture_error());
    }
    let ordinal = check_modifier(modifier).ok_or_else(integer_picture_error)?;
    let p = primary(token, false).map_err(|_| integer_picture_error())?;
    let negative = *value < IBig::from(0);
    let magnitude = if negative {
        -value.clone()
    } else {
        value.clone()
    };
    let body = match format_natural(&magnitude, &p, ordinal, 0) {
        Some(s) => s,
        None => format_natural(&magnitude, &one(), ordinal, 0).unwrap_or_default(),
    };
    crate::limits::string(body.len())?;
    Ok(if negative { format!("-{body}") } else { body })
}

/// Whether a format modifier (`^([co](\(.+\))?)?[at]?$`) asks for an ordinal; `None` when it is not one.
fn check_modifier(m: &str) -> Option<bool> {
    let mut rest = m;
    let mut ordinal = false;
    if let Some(r) = rest.strip_prefix('o') {
        ordinal = true;
        rest = r;
    } else if let Some(r) = rest.strip_prefix('c') {
        rest = r;
    }
    if rest.starts_with('(') {
        let close = rest.find(')')?;
        if close < 2 {
            return None;
        }
        rest = rest.get(close + 1..)?;
    }
    match rest {
        "" | "a" | "t" => Some(ordinal),
        _ => None,
    }
}

#[xpath_fn("fn:format-integer($value as xs:integer?, $picture as xs:string) as xs:string")]
fn format_integer2(value: Option<IBig>, picture: &str) -> error::Result<String> {
    match value {
        Some(v) => format_integer_with(&v, picture),
        None => Ok(String::new()),
    }
}

#[xpath_fn("fn:format-integer($value as xs:integer?, $picture as xs:string, $lang as xs:string?) as xs:string")]
fn format_integer3(
    value: Option<IBig>,
    picture: &str,
    _lang: Option<&str>,
) -> error::Result<String> {
    format_integer2(value, picture)
}

// ---- dates and times ----

/// What a date/time value has.
struct When {
    date: Option<NaiveDate>,
    time: Option<NaiveTime>,
    offset: Option<FixedOffset>,
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

fn date_error() -> error::Error {
    error::Error::FOFD1340
}

/// A width modifier: `(min, max)`.
fn width(spec: &str) -> error::Result<(Option<usize>, Option<usize>)> {
    let (min, max) = match spec.split_once('-') {
        Some((a, b)) => (a, Some(b)),
        None => (spec, None),
    };
    let number = |s: &str| -> error::Result<Option<usize>> {
        if s == "*" {
            return Ok(None);
        }
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(date_error());
        }
        let v: usize = s.parse().map_err(|_| error::Error::XPDY0130)?;
        if v == 0 {
            return Err(date_error());
        }
        if v > MAX_WIDTH {
            return Err(error::Error::XPDY0130);
        }
        Ok(Some(v))
    };
    let min = number(min)?;
    let max = match max {
        Some(m) => number(m)?,
        None => None,
    };
    if let (Some(a), Some(b)) = (min, max) {
        if b < a {
            return Err(date_error());
        }
    }
    Ok((min, max))
}

fn pad_to(mut s: String, min: Option<usize>) -> String {
    let n = s.chars().count();
    if let Some(m) = min {
        for _ in n..m {
            s.push(' ');
        }
    }
    s
}

/// A name cut to the maximum width (an abbreviation) and padded to the minimum.
fn name_with_width(name: &str, case: Case, min: Option<usize>, max: Option<usize>) -> String {
    let cut: String = match max {
        Some(m) => name.chars().take(m).collect(),
        None => name.to_owned(),
    };
    pad_to(cased(&cut, case), min)
}

/// The timezone as `[Z]` with a digit pattern writes it (`+01:00`, `+1`, `+0100`), or the military letter (`[ZZ]`).
fn timezone(
    offset: Option<FixedOffset>,
    modifier: &str,
    second: Option<char>,
    gmt: bool,
) -> String {
    let Some(offset) = offset else {
        return String::new();
    };
    let secs = offset.local_minus_utc();
    if second == Some('t') && secs == 0 {
        return "Z".to_owned();
    }
    let sign = if secs < 0 { '-' } else { '+' };
    let total = secs.unsigned_abs() / 60;
    let (h, m) = (total / 60, total % 60);
    if modifier == "Z" {
        if m != 0 {
            return format!("{sign}{h:02}:{m:02}");
        }
        let letters = "ZABCDEFGHIKLM";
        let west = "NOPQRSTUVWXY";
        let c = if secs == 0 {
            Some('Z')
        } else if secs > 0 {
            letters.chars().nth(h as usize)
        } else {
            west.chars().nth((h as usize).saturating_sub(1))
        };
        return c
            .map(String::from)
            .unwrap_or_else(|| format!("{sign}{h:02}:{m:02}"));
    }
    let pattern = if modifier.is_empty() || modifier == "N" || modifier == "n" || modifier == "Nn" {
        "01:01"
    } else {
        modifier
    };
    let digits: Vec<char> = pattern.chars().filter(|c| c.is_ascii_digit()).collect();
    let separator = pattern.chars().find(|c| !c.is_ascii_digit());
    let body = match (separator, digits.len()) {
        (Some(sep), _) => {
            let hour_digits = pattern.split(sep).next().map(|s| s.len()).unwrap_or(1);
            format!("{sign}{:0w$}{sep}{m:02}", h, w = hour_digits)
        }
        (None, n) if n <= 2 => {
            if m == 0 {
                format!("{sign}{:0w$}", h, w = n.max(1))
            } else {
                format!("{sign}{:0w$}:{m:02}", h, w = n.max(1))
            }
        }
        (None, n) => format!("{sign}{:0w$}{m:02}", h, w = n.saturating_sub(2).max(1)),
    };
    if gmt {
        format!("GMT{body}")
    } else {
        body
    }
}

/// The ISO 8601 week of the month: weeks start on Monday, and the first week of a month is the one with its first Thursday.
fn week_of_month(date: NaiveDate) -> u32 {
    let thursday_week = |d: NaiveDate| d.iso_week();
    let first = date.with_day(1).unwrap_or(date);
    let first_thursday = (0..7)
        .filter_map(|i| first.checked_add_days(chrono::Days::new(i)))
        .find(|d| d.weekday() == chrono::Weekday::Thu);
    let Some(first_thursday) = first_thursday else {
        return 1;
    };
    if date < first_thursday && thursday_week(date) != thursday_week(first_thursday) {
        // Before the month's first week: the last week of the previous month.
        return match first.pred_opt() {
            Some(prev) => week_of_month(prev),
            None => 1,
        };
    }
    let monday_of = |d: NaiveDate| {
        d.checked_sub_days(chrono::Days::new(u64::from(
            d.weekday().num_days_from_monday(),
        )))
        .unwrap_or(d)
    };
    let weeks = (monday_of(date) - monday_of(first_thursday)).num_days() / 7;
    u32::try_from(weeks).unwrap_or(0).saturating_add(1)
}

/// Format one `[...]` marker.
fn marker(content: &str, w: &When, is_date_type: (bool, bool)) -> error::Result<String> {
    let content: String = content.chars().filter(|c| !c.is_whitespace()).collect();
    let mut chars = content.chars();
    let component = chars.next().ok_or_else(date_error)?;
    let rest = chars.as_str();
    let (presentation, width_spec) = match rest.rfind(',') {
        Some(i) => (
            rest.get(..i).unwrap_or(""),
            Some(rest.get(i + 1..).unwrap_or("")),
        ),
        None => (rest, None),
    };
    let (min, max) = match width_spec {
        Some(s) => width(s)?,
        None => (None, None),
    };
    // A second presentation modifier is the last character when it is one of `a`, `t`, `c`, `o`.
    let (first, second) = {
        let mut cs: Vec<char> = presentation.chars().collect();
        match cs.last() {
            Some(c)
                if cs.len() > 1
                    && matches!(c, 'a' | 't' | 'c' | 'o')
                    && !(presentation == "Nn") =>
            {
                let s = *c;
                cs.pop();
                (cs.into_iter().collect::<String>(), Some(s))
            }
            _ => (presentation.to_owned(), None),
        }
    };
    let (has_date, has_time) = is_date_type;
    let needs = |date: bool| -> error::Result<()> {
        if (date && !has_date) || (!date && !has_time) {
            Err(error::Error::FOFD1350)
        } else {
            Ok(())
        }
    };
    let date = w.date;
    let time = w.time;
    // (value, default presentation, names)
    let numeric = |v: i64, default: &str, first: &str| -> error::Result<String> {
        let token = if first.is_empty() { default } else { first };
        let p = primary(token, true).map_err(|_| date_error())?;
        let p = match p {
            Primary::Names(_) => primary(default, false).map_err(|_| date_error())?,
            p => p,
        };
        let negative = v < 0;
        let n = IBig::from(v.unsigned_abs());
        let s = format_natural(&n, &p, second == Some('o'), min.unwrap_or(0))
            .or_else(|| format_natural(&n, &one(), false, min.unwrap_or(0)))
            .unwrap_or_default();
        Ok(if negative { format!("-{s}") } else { s })
    };
    let named = |name: &str, first: &str| -> Option<String> {
        let case = match first {
            "N" => Case::Upper,
            "n" => Case::Lower,
            "Nn" => Case::Title,
            _ => return None,
        };
        Some(name_with_width(name, case, min, max))
    };
    let out = match component {
        'Y' => {
            needs(true)?;
            let year = i64::from(date.map(|d| d.year()).unwrap_or(0));
            let token = if first.is_empty() {
                "1"
            } else {
                first.as_str()
            };
            // A year is cut to its last digits: to the maximum width, or to a pattern's digits when there are two or more.
            let digits_max = match (max, primary(token, false)) {
                (Some(m), _) => Some(m),
                (
                    None,
                    Ok(Primary::Digits {
                        mandatory,
                        optional,
                        ..
                    }),
                ) if width_spec.is_none() && mandatory + optional >= 2 => {
                    Some(mandatory + optional)
                }
                _ => None,
            };
            let shown = match digits_max {
                Some(m) if m < 19 => year.abs() % 10i64.pow(m as u32),
                _ => year.abs(),
            };
            let s = numeric(shown, "1", &first)?;
            if year < 0 {
                format!("-{s}")
            } else {
                s
            }
        }
        'M' => {
            needs(true)?;
            let m = date.map(|d| d.month()).unwrap_or(1);
            match named(
                MONTHS
                    .get(m.saturating_sub(1) as usize)
                    .copied()
                    .unwrap_or(""),
                &first,
            ) {
                Some(s) => s,
                None => numeric(i64::from(m), "1", &first)?,
            }
        }
        'D' => {
            needs(true)?;
            numeric(i64::from(date.map(|d| d.day()).unwrap_or(1)), "1", &first)?
        }
        'd' => {
            needs(true)?;
            numeric(
                i64::from(date.map(|d| d.ordinal()).unwrap_or(1)),
                "1",
                &first,
            )?
        }
        'F' => {
            needs(true)?;
            let wd = date
                .map(|d| d.weekday().num_days_from_monday())
                .unwrap_or(0);
            let f = if first.is_empty() {
                "n".to_owned()
            } else {
                first.clone()
            };
            match named(DAYS.get(wd as usize).copied().unwrap_or(""), &f) {
                Some(s) => s,
                None => numeric(i64::from(wd) + 1, "1", &f)?,
            }
        }
        'W' => {
            needs(true)?;
            numeric(
                i64::from(date.map(|d| d.iso_week().week()).unwrap_or(1)),
                "1",
                &first,
            )?
        }
        'w' => {
            needs(true)?;
            numeric(i64::from(date.map(week_of_month).unwrap_or(1)), "1", &first)?
        }
        'H' => {
            needs(false)?;
            numeric(i64::from(time.map(|t| t.hour()).unwrap_or(0)), "1", &first)?
        }
        'h' => {
            needs(false)?;
            let h = time.map(|t| t.hour()).unwrap_or(0) % 12;
            numeric(i64::from(if h == 0 { 12 } else { h }), "1", &first)?
        }
        'P' => {
            needs(false)?;
            let pm = time.map(|t| t.hour() >= 12).unwrap_or(false);
            let f = if first.is_empty() {
                "n".to_owned()
            } else {
                first.clone()
            };
            named(if pm { "pm" } else { "am" }, &f).unwrap_or_else(|| {
                if pm {
                    "pm".to_owned()
                } else {
                    "am".to_owned()
                }
            })
        }
        'm' => {
            needs(false)?;
            numeric(
                i64::from(time.map(|t| t.minute()).unwrap_or(0)),
                "01",
                &first,
            )?
        }
        's' => {
            needs(false)?;
            numeric(
                i64::from(time.map(|t| t.second()).unwrap_or(0)),
                "01",
                &first,
            )?
        }
        'f' => {
            needs(false)?;
            let nanos = time.map(|t| t.nanosecond() % 1_000_000_000).unwrap_or(0);
            let all = format!("{nanos:09}");
            let token = if first.is_empty() {
                "1"
            } else {
                first.as_str()
            };
            // The digits of fractional seconds are read from the left: the pattern is a digit pattern reversed (optional
            // digits after mandatory ones; a grouping separator counts the digits to its left).
            let reversed: String = token.chars().rev().collect();
            let (zero, mandatory, optional, groups) = match digit_pattern(&reversed) {
                Some(Ok(Primary::Digits {
                    zero,
                    mandatory,
                    optional,
                    groups,
                    ..
                })) => (zero, mandatory, optional, groups),
                Some(_) => return Err(date_error()),
                None => ('0', 1, 0, Vec::new()),
            };
            let min_digits = min.unwrap_or(mandatory).max(1);
            let max_digits = match (max, width_spec) {
                (Some(m), _) => m.max(min_digits),
                (None, Some(_)) => 9.max(min_digits),
                (None, None) if optional > 0 || mandatory > 1 => mandatory + optional,
                (None, None) => 9.max(min_digits),
            };
            let mut s: String = all.chars().take(max_digits).collect();
            while s.len() > min_digits && s.ends_with('0') {
                s.pop();
            }
            while s.len() < min_digits {
                s.push('0');
            }
            let mut out = String::with_capacity(s.len() * 2);
            for (i, b) in s.bytes().enumerate() {
                if i > 0 {
                    if let Some((_, c)) = groups.iter().find(|(p, _)| *p == i) {
                        out.push(*c);
                    }
                }
                out.push(family_digit(zero, u32::from(b.saturating_sub(b'0'))));
            }
            out
        }
        'Z' => timezone(w.offset, &first, second, false),
        'z' => timezone(w.offset, &first, second, true),
        'C' => name_with_width("Gregorian", Case::Title, min, max),
        'E' => {
            needs(true)?;
            let ad = date.map(|d| d.year() > 0).unwrap_or(true);
            name_with_width(if ad { "AD" } else { "BC" }, Case::Upper, min, max)
        }
        _ => return Err(date_error()),
    };
    Ok(out)
}

/// The calendars F&O 3.1 §9.8.4.3 names.
const CALENDARS: &[&str] = &[
    "AD", "AH", "AME", "AM", "AP", "AS", "BE", "CB", "CE", "CL", "CS", "EE", "FE", "ISO", "JE",
    "KE", "KY", "ME", "MS", "NS", "OS", "RS", "SE", "SH", "SS", "TE", "VE", "VS",
];

fn format_when(
    w: &When,
    picture: &str,
    types: (bool, bool),
    language: Option<&str>,
    calendar: Option<&str>,
) -> error::Result<String> {
    let mut out = String::new();
    if let Some(c) = calendar.map(str::trim).filter(|c| !c.is_empty()) {
        if let Some(rest) = c.strip_prefix("Q{") {
            if !rest.contains('}') {
                return Err(date_error());
            }
            out.push_str("[Calendar: AD]");
        } else if c.contains(':') {
            // A prefixed calendar name is one the processor would have to know.
            out.push_str("[Calendar: AD]");
        } else if !CALENDARS.contains(&c) {
            return Err(date_error());
        } else if c != "AD" && c != "ISO" && c != "CE" {
            out.push_str("[Calendar: AD]");
        }
    }
    if let Some(l) = language.map(str::trim).filter(|l| !l.is_empty()) {
        let lower = l.to_ascii_lowercase();
        if lower != "en" && !lower.starts_with("en-") {
            out.push_str("[Language: en]");
        }
    }
    let mut rest = picture;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("[[") {
            out.push('[');
            rest = r;
        } else if let Some(r) = rest.strip_prefix("]]") {
            out.push(']');
            rest = r;
        } else if let Some(r) = rest.strip_prefix('[') {
            let close = r.find(']').ok_or_else(date_error)?;
            let content = r.get(..close).unwrap_or("");
            if content.contains('[') {
                return Err(date_error());
            }
            out.push_str(&marker(content, w, types)?);
            crate::limits::string(out.len())?;
            rest = r.get(close + 1..).unwrap_or("");
        } else if rest.starts_with(']') {
            return Err(date_error());
        } else {
            let mut cs = rest.chars();
            if let Some(c) = cs.next() {
                out.push(c);
            }
            rest = cs.as_str();
        }
    }
    Ok(out)
}

#[xpath_fn("fn:format-dateTime($value as xs:dateTime?, $picture as xs:string) as xs:string?")]
fn format_date_time2(
    value: Option<NaiveDateTimeWithOffset>,
    picture: &str,
) -> error::Result<Option<String>> {
    format_date_time5(value, picture, None, None, None)
}

#[xpath_fn("fn:format-dateTime($value as xs:dateTime?, $picture as xs:string, $language as xs:string?, $calendar as xs:string?, $place as xs:string?) as xs:string?")]
fn format_date_time5(
    value: Option<NaiveDateTimeWithOffset>,
    picture: &str,
    language: Option<&str>,
    calendar: Option<&str>,
    _place: Option<&str>,
) -> error::Result<Option<String>> {
    let Some(v) = value else { return Ok(None) };
    let w = When {
        date: Some(v.date_time.date()),
        time: Some(v.date_time.time()),
        offset: v.offset,
    };
    format_when(&w, picture, (true, true), language, calendar).map(Some)
}

#[xpath_fn("fn:format-date($value as xs:date?, $picture as xs:string) as xs:string?")]
fn format_date2(
    value: Option<NaiveDateWithOffset>,
    picture: &str,
) -> error::Result<Option<String>> {
    format_date5(value, picture, None, None, None)
}

#[xpath_fn("fn:format-date($value as xs:date?, $picture as xs:string, $language as xs:string?, $calendar as xs:string?, $place as xs:string?) as xs:string?")]
fn format_date5(
    value: Option<NaiveDateWithOffset>,
    picture: &str,
    language: Option<&str>,
    calendar: Option<&str>,
    _place: Option<&str>,
) -> error::Result<Option<String>> {
    let Some(v) = value else { return Ok(None) };
    let w = When {
        date: Some(v.date),
        time: None,
        offset: v.offset,
    };
    format_when(&w, picture, (true, false), language, calendar).map(Some)
}

#[xpath_fn("fn:format-time($value as xs:time?, $picture as xs:string) as xs:string?")]
fn format_time2(
    value: Option<NaiveTimeWithOffset>,
    picture: &str,
) -> error::Result<Option<String>> {
    format_time5(value, picture, None, None, None)
}

#[xpath_fn("fn:format-time($value as xs:time?, $picture as xs:string, $language as xs:string?, $calendar as xs:string?, $place as xs:string?) as xs:string?")]
fn format_time5(
    value: Option<NaiveTimeWithOffset>,
    picture: &str,
    language: Option<&str>,
    calendar: Option<&str>,
    _place: Option<&str>,
) -> error::Result<Option<String>> {
    let Some(v) = value else { return Ok(None) };
    let w = When {
        date: None,
        time: Some(v.time),
        offset: v.offset,
    };
    format_when(&w, picture, (false, true), language, calendar).map(Some)
}

pub(crate) fn static_function_descriptions() -> Vec<StaticFunctionDescription> {
    vec![
        wrap_xpath_fn!(format_integer2),
        wrap_xpath_fn!(format_integer3),
        wrap_xpath_fn!(format_date_time2),
        wrap_xpath_fn!(format_date_time5),
        wrap_xpath_fn!(format_date2),
        wrap_xpath_fn!(format_date5),
        wrap_xpath_fn!(format_time2),
        wrap_xpath_fn!(format_time5),
    ]
}
