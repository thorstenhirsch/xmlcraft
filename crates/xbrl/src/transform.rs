//! The Inline XBRL Transformation Rules Registry: what the `format` of an `ix:nonFraction` or `ix:nonNumeric` makes of its text.
//! Written from the specifications of XBRL International (© XBRL International, <https://www.xbrl.org/legal/>), registry versions 2
//! to 5 (the namespaces of 2011, 2015, 2020 and 2022).
//! Version 1 (2010) is not applied: its specification is no longer published.
//!
//! A text a rule does not admit is refused, never guessed at. Where a rule's input pattern limits only what may follow the last part
//! of a date (a few letters after a month name), this reads a little more than the pattern does.

use chrono::{Datelike, NaiveDate};

/// Why a text was not transformed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// No rule of this name in a registry this reads.
    Unknown,
    /// The text is not what the rule takes.
    Invalid,
}

/// Longer texts are no date and no number.
const MAX_INPUT: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Version {
    V2,
    V3,
    V4,
    V5,
}

fn version(namespace: &str) -> Option<Version> {
    match namespace.strip_prefix("http://www.xbrl.org/inlineXBRL/transformation/")? {
        "2011-07-31" => Some(Version::V2),
        "2015-02-26" => Some(Version::V3),
        "2020-02-12" => Some(Version::V4),
        "2022-02-16" => Some(Version::V5),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Order {
    Dm,
    Md,
    Dmy,
    Mdy,
    My,
    Ym,
    Ymd,
    /// Year, day, month (Latvian).
    Ydm,
}

/// The digits a rule takes besides `0` to `9`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Digits {
    Ascii,
    /// The full-width forms too.
    Full,
    /// Devanagari too.
    Devanagari,
}

#[derive(Clone, Copy, Debug)]
enum Month {
    Number(Digits),
    Name(&'static Months),
    Roman,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Number {
    /// A dot before the fraction; commas and spaces anywhere before it (`apos`: apostrophes too).
    Dot {
        apos: bool,
    },
    Comma {
        apos: bool,
    },
    /// Units written among the digits: `12 euro 50 cent`.
    Unit {
        apos: bool,
    },
    /// The older rules, which group by threes.
    Grouped {
        separator: char,
        point: char,
    },
    GroupedUnit,
    /// Grouped as in India: two digits to a group, three in the last.
    Indian,
    IndianUnit,
}

#[derive(Clone, Copy, Debug)]
enum Rule {
    Date(Order, Month),
    /// A Japanese era, its year, 年, the month, 月 and, with `day`, the day and 日.
    Era {
        day: bool,
        reiwa: bool,
    },
    /// The year, 年, the month, 月 and, with `day`, the day and 日.
    Cjk {
        day: bool,
    },
    /// The Indian national calendar.
    Saka,
    /// The Gregorian calendar in Hindi, the month named or in Devanagari digits.
    Hindi,
    Number(Number),
    Fixed(&'static str),
    Dash,
}

/// The names (or beginnings of names) of the twelve months in one language.
type Months = [&'static [&'static str]; 12];

const BG: Months = [&["ян"], &["фев"], &["мар"], &["апр"], &["май", "маи"], &["юни"], &["юли"], &["авг"], &["сеп"], &["окт"], &["ное"], &["дек"]];
const CS: Months = [
    &["led"],
    &["úno", "uno"],
    &["bře", "bre"],
    &["dub"],
    &["kvě", "kve"],
    &["čvn", "cvn", "červen", "cerven", "červn", "cervn"],
    &["čvc", "cvc", "červenec", "cervenec", "července", "cervence", "červenci", "cervenci"],
    &["srp"],
    &["zář", "zar"],
    &["říj", "rij"],
    &["lis"],
    &["pro"],
];
const CY: Months = [
    &["ion"],
    &["chwe"],
    &["maw", "faw"],
    &["ebr"],
    &["mai", "fai"],
    &["meh", "feh"],
    &["gor", "ngor"],
    &["aws"],
    &["med", "fed"],
    &["hyd"],
    &["tach", "dach", "nhach", "thach"],
    &["rhag", "rag"],
];
/// Danish, Swedish.
const DA: Months = [&["jan"], &["feb"], &["mar"], &["apr"], &["maj"], &["jun"], &["jul"], &["aug"], &["sep"], &["okt"], &["nov"], &["dec"]];
const DE: Months = [
    &["jan", "jän", "jaen"],
    &["feb"],
    &["mär", "maer", "mar"],
    &["apr"],
    &["mai"],
    &["jun"],
    &["jul"],
    &["aug"],
    &["sep"],
    &["okt"],
    &["nov"],
    &["dez"],
];
const EL: Months = [
    &["ιαν", "ίαν"],
    &["φεβ"],
    &["μάρ", "μαρ"],
    &["απρ", "άπρ", "αρίλ", "άρίλ", "αριλ", "άριλ"],
    &["μαΐ", "μαι", "μάι", "μαϊ", "μάϊ"],
    &["ιούν", "ίούν", "ίουν", "ιουν"],
    &["ιούλ", "ίούλ", "ίουλ", "ιουλ"],
    &["αύγ", "αυγ"],
    &["σεπ"],
    &["οκτ", "όκτ"],
    &["νοέ", "νοε"],
    &["δεκ"],
];
const EN: Months = [&["jan"], &["feb"], &["mar"], &["apr"], &["may"], &["jun"], &["jul"], &["aug"], &["sep"], &["oct"], &["nov"], &["dec"]];
const ES: Months = [&["ene"], &["feb"], &["mar"], &["abr"], &["may"], &["jun"], &["jul"], &["ago"], &["sep"], &["oct"], &["nov"], &["dic"]];
const ET: Months =
    [&["jaan"], &["veebr"], &["märts", "marts"], &["apr"], &["mai"], &["juuni"], &["juuli"], &["aug"], &["sept"], &["okt"], &["nov"], &["dets"]];
const FI: Months = [&["tam"], &["hel"], &["maa"], &["huh"], &["tou"], &["kes"], &["hei"], &["elo"], &["syy"], &["lok"], &["mar"], &["jou"]];
const FR: Months = [
    &["janv"],
    &["févr", "fevr"],
    &["mars"],
    &["avr"],
    &["mai"],
    &["juin"],
    &["juil"],
    &["août", "aout"],
    &["sept"],
    &["oct"],
    &["nov"],
    &["déc", "dec"],
];
const HI: Months =
    [&["जनवरी"], &["फरवरी"], &["मार्च"], &["अप्रैल"], &["मई"], &["जून"], &["जुलाई"], &["अगस्त"], &["सितंबर"], &["अक्टूबर"], &["नवंबर"], &["दिसंबर"]];
const HR: Months = [&["sij"], &["velj"], &["ožu", "ozu"], &["tra"], &["svi"], &["lip"], &["srp"], &["kol"], &["ruj"], &["lis"], &["stu"], &["pro"]];
const HU: Months = [
    &["jan"],
    &["feb"],
    &["márc", "marc"],
    &["ápr", "apr"],
    &["máj", "maj"],
    &["jún", "jun"],
    &["júl", "jul"],
    &["aug"],
    &["szept"],
    &["okt"],
    &["nov"],
    &["dec"],
];
const IT: Months = [&["gen"], &["feb"], &["mar"], &["apr"], &["mag"], &["giu"], &["lug"], &["ago"], &["set"], &["ott"], &["nov"], &["dic"]];
const LT: Months = [
    &["sau"],
    &["vas"],
    &["kov"],
    &["bal"],
    &["geg"],
    &["bir"],
    &["lie"],
    &["rugp", "rgp"],
    &["rugs", "rgs"],
    &["spa", "spl"],
    &["lap"],
    &["gru", "grd"],
];
const LV: Months =
    [&["janv"], &["febr"], &["marts"], &["apr"], &["maijs"], &["jūn", "jun"], &["jūl", "jul"], &["aug"], &["sept"], &["okt"], &["nov"], &["dec"]];
const NL: Months = [&["jan"], &["feb"], &["maa", "mrt"], &["apr"], &["mei"], &["jun"], &["jul"], &["aug"], &["sep"], &["okt"], &["nov"], &["dec"]];
const NO: Months = [&["jan"], &["feb"], &["mar"], &["apr"], &["mai"], &["jun"], &["jul"], &["aug"], &["sep"], &["okt"], &["nov"], &["des"]];
const PL: Months = [&["sty"], &["lut"], &["mar"], &["kwi"], &["maj"], &["cze"], &["lip"], &["sie"], &["wrz"], &["paź", "paz"], &["lis"], &["gru"]];
const PT: Months = [&["jan"], &["fev"], &["mar"], &["abr"], &["mai"], &["jun"], &["jul"], &["ago"], &["set"], &["out"], &["nov"], &["dez"]];
const RO: Months = [&["ian"], &["feb"], &["mar"], &["apr"], &["mai"], &["iun"], &["iul"], &["aug"], &["sep"], &["oct"], &["noi", "nov"], &["dec"]];
const SK: Months =
    [&["jan"], &["feb"], &["mar"], &["apr"], &["máj", "maj"], &["jún", "jun"], &["júl", "jul"], &["aug"], &["sep"], &["okt"], &["nov"], &["dec"]];
const SL: Months = [&["jan"], &["feb"], &["mar"], &["apr"], &["maj"], &["jun"], &["jul"], &["avg"], &["sep"], &["okt"], &["nov"], &["dec"]];

fn language(code: &str) -> Option<&'static Months> {
    Some(match code {
        "bg" => &BG,
        "cs" => &CS,
        "cy" => &CY,
        "da" | "sv" => &DA,
        "de" => &DE,
        "el" => &EL,
        "en" => &EN,
        "es" => &ES,
        "et" => &ET,
        "fi" => &FI,
        "fr" => &FR,
        "hi" => &HI,
        "hr" => &HR,
        "hu" => &HU,
        "it" => &IT,
        "lt" => &LT,
        "lv" => &LV,
        "nl" => &NL,
        "no" => &NO,
        "pl" => &PL,
        "pt" => &PT,
        "ro" => &RO,
        "sk" => &SK,
        "sl" => &SL,
        _ => return None,
    })
}

/// The rule a name of versions 4 and 5 stands for.
fn rule(version: Version, name: &str) -> Option<Rule> {
    use Order::*;
    let numeric = |order, digits| Some(Rule::Date(order, Month::Number(digits)));
    // A name that ends with a language: those the registry has for the rule.
    let named = |order, prefix: &str, languages: &[&str]| {
        let code = name.strip_prefix(prefix)?;
        // (Welsh came with version 5.)
        let admitted = languages.contains(&code) && (version == Version::V5 || code != "cy");
        admitted.then(|| language(code)).flatten().map(|m| Rule::Date(order, Month::Name(m)))
    };
    const DAY_MONTH: &[&str] =
        &["bg", "cs", "cy", "da", "de", "el", "en", "es", "et", "fi", "fr", "hr", "it", "lv", "nl", "no", "pl", "pt", "ro", "sk", "sl", "sv"];
    const WITH_YEAR: &[&str] =
        &["bg", "cs", "cy", "da", "de", "el", "en", "es", "et", "fi", "fr", "hi", "hr", "it", "nl", "no", "pl", "pt", "ro", "sk", "sl", "sv"];
    let apos = name.ends_with("-apos");
    if apos && version != Version::V5 {
        return None;
    }
    match name.strip_suffix("-apos").unwrap_or(name) {
        "num-dot-decimal" => return Some(Rule::Number(Number::Dot { apos })),
        "num-comma-decimal" => return Some(Rule::Number(Number::Comma { apos })),
        "num-unit-decimal" => return Some(Rule::Number(Number::Unit { apos })),
        _ if apos => return None,
        _ => {}
    }
    match name {
        "date-day-month" => numeric(Dm, Digits::Ascii),
        "date-day-month-year" => numeric(Dmy, Digits::Devanagari),
        "date-month-day" => numeric(Md, Digits::Ascii),
        "date-month-day-year" => numeric(Mdy, Digits::Ascii),
        "date-month-year" => numeric(My, Digits::Devanagari),
        "date-year-month" => numeric(Ym, Digits::Full),
        "date-year-month-day" => numeric(Ymd, Digits::Full),
        "date-day-monthroman" => Some(Rule::Date(Dm, Month::Roman)),
        "date-day-monthroman-year" => Some(Rule::Date(Dmy, Month::Roman)),
        "date-monthroman-year" => Some(Rule::Date(My, Month::Roman)),
        "date-ind-day-monthname-year-hi" => Some(Rule::Saka),
        "date-jpn-era-year-month" => Some(Rule::Era { day: false, reiwa: true }),
        "date-jpn-era-year-month-day" => Some(Rule::Era { day: true, reiwa: true }),
        "date-monthname-day-year-en" => Some(Rule::Date(Mdy, Month::Name(&EN))),
        "date-year-day-monthname-lv" => Some(Rule::Date(Ydm, Month::Name(&LV))),
        "fixed-empty" => Some(Rule::Fixed("")),
        "fixed-false" => Some(Rule::Fixed("false")),
        "fixed-true" => Some(Rule::Fixed("true")),
        "fixed-zero" => Some(Rule::Fixed("0")),
        _ => named(Dmy, "date-day-monthname-year-", WITH_YEAR)
            .or_else(|| named(Dm, "date-day-monthname-", DAY_MONTH))
            .or_else(|| named(Md, "date-monthname-day-", &["en", "hu", "lt"]))
            .or_else(|| named(My, "date-monthname-year-", WITH_YEAR))
            .or_else(|| named(Ymd, "date-year-monthname-day-", &["hu", "lt"]))
            .or_else(|| named(Ym, "date-year-monthname-", &["en", "hu", "lt", "lv"])),
    }
}

/// The rule a name of versions 2 and 3 stands for.
fn older_rule(version: Version, name: &str) -> Option<Rule> {
    use Order::*;
    let numeric = |order| Rule::Date(order, Month::Number(Digits::Ascii));
    let named = |order, months| Rule::Date(order, Month::Name(months));
    let shared = match name {
        "booleanfalse" => Rule::Fixed("false"),
        "booleantrue" => Rule::Fixed("true"),
        "datedaymonth" => numeric(Dm),
        "datedaymonthen" => named(Dm, &EN),
        "datedaymonthyear" => numeric(Dmy),
        "datedaymonthyearen" => named(Dmy, &EN),
        "dateerayearmonthdayjp" => Rule::Era { day: true, reiwa: false },
        "dateerayearmonthjp" => Rule::Era { day: false, reiwa: false },
        "datemonthday" => numeric(Md),
        "datemonthdayen" => named(Md, &EN),
        "datemonthdayyear" => numeric(Mdy),
        "datemonthdayyearen" => named(Mdy, &EN),
        "datemonthyearen" => named(My, &EN),
        "dateyearmonthcjk" => Rule::Cjk { day: false },
        "dateyearmonthdaycjk" => Rule::Cjk { day: true },
        "dateyearmonthen" => named(Ym, &EN),
        "nocontent" => Rule::Fixed(""),
        "numcommadecimal" => Rule::Number(Number::Grouped { separator: '.', point: ',' }),
        "numdotdecimal" => Rule::Number(Number::Grouped { separator: ',', point: '.' }),
        "numunitdecimal" => Rule::Number(Number::GroupedUnit),
        "zerodash" => Rule::Dash,
        _ if version == Version::V2 => return None,
        "calindaymonthyear" => Rule::Saka,
        "datedaymonthdk" => named(Dm, &DA),
        "datedaymonthyeardk" => named(Dmy, &DA),
        "datedaymonthyearin" => Rule::Hindi,
        "datemonthyear" => numeric(My),
        "datemonthyeardk" => named(My, &DA),
        "datemonthyearin" => named(My, &HI),
        "dateyearmonthday" => Rule::Date(Ymd, Month::Number(Digits::Full)),
        "numdotdecimalin" => Rule::Number(Number::Indian),
        "numunitdecimalin" => Rule::Number(Number::IndianUnit),
        _ => return None,
    };
    Some(shared)
}

/// The value the rule `name` of the registry `namespace` makes of `input`, as XBRL writes it (a date as `2025-12-31`, `--12-31` or
/// `2025-12`; a number without grouping or surplus zeros).
pub fn apply(namespace: &str, name: &str, input: &str) -> Result<String, Refused> {
    let version = version(namespace).ok_or(Refused::Unknown)?;
    let rule = match version {
        Version::V2 | Version::V3 => older_rule(version, name),
        Version::V4 | Version::V5 => rule(version, name),
    }
    .ok_or(Refused::Unknown)?;
    if let Rule::Fixed(value) = rule {
        return Ok(value.to_owned());
    }
    if input.len() > MAX_INPUT {
        return Err(Refused::Invalid);
    }
    // XML Schema's whiteSpace="collapse".
    let input = input.split([' ', '\t', '\r', '\n']).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
    let value = match rule {
        Rule::Date(order, month) => date(order, month, &input),
        Rule::Era { day, reiwa } => era(day, reiwa, &input),
        Rule::Cjk { day } => cjk(day, &input),
        Rule::Saka => saka(&input),
        Rule::Hindi => hindi(&input),
        Rule::Number(kind) => number(kind, &input),
        Rule::Fixed(value) => Some(value.to_owned()),
        Rule::Dash => matches!(
            input.as_str(),
            "-" | "\u{58a}"
                | "\u{5be}"
                | "\u{2010}"
                | "\u{2011}"
                | "\u{2012}"
                | "\u{2013}"
                | "\u{2014}"
                | "\u{2015}"
                | "\u{fe58}"
                | "\u{fe63}"
                | "\u{ff0d}"
        )
        .then(|| "0".to_owned()),
    };
    value.ok_or(Refused::Invalid)
}

/// The value of a digit the rule takes.
fn digit(c: char, digits: Digits) -> Option<char> {
    let base = match c {
        '0'..='9' => return Some(c),
        '\u{ff10}'..='\u{ff19}' if digits == Digits::Full => '\u{ff10}',
        '\u{966}'..='\u{96f}' if digits == Digits::Devanagari => '\u{966}',
        _ => return None,
    };
    char::from_digit(u32::from(c).saturating_sub(u32::from(base)), 10)
}

/// A text in runs: its numbers (in `0` to `9`) and what is before, between and after them (`between` is one longer).
struct Runs {
    numbers: Vec<String>,
    between: Vec<String>,
}

/// No date has more numbers.
const MAX_NUMBERS: usize = 3;

fn runs(input: &str, digits: Digits) -> Option<Runs> {
    let mut numbers: Vec<String> = Vec::new();
    let mut between = vec![String::new()];
    let mut in_number = false;
    for c in input.chars() {
        match digit(c, digits) {
            Some(d) => {
                if !in_number {
                    if numbers.len() == MAX_NUMBERS {
                        return None;
                    }
                    numbers.push(String::new());
                    between.push(String::new());
                }
                in_number = true;
                numbers.last_mut()?.push(d);
            }
            None => {
                in_number = false;
                between.last_mut()?.push(c);
            }
        }
    }
    Some(Runs { numbers, between })
}

/// A day or a month: one or two digits.
fn small(text: &str) -> Option<u32> {
    (1..=2).contains(&text.len()).then(|| text.parse().ok()).flatten()
}

/// A year of one, two (in this century) or four digits.
fn year(text: &str) -> Option<i32> {
    let value: i32 = text.parse().ok()?;
    match text.len() {
        1 | 2 => value.checked_add(2000),
        4 => Some(value),
        _ => None,
    }
}

/// The month the last word of `text` that begins with a month's name stands for.
fn month_named(text: &str, months: &Months) -> Option<u32> {
    let english = months == &EN;
    let greek = months == &EL;
    let mut found = None;
    let breaks = |c: char| {
        c.is_whitespace() || c.is_ascii_punctuation() || c.is_ascii_digit() || matches!(c, '\u{2000}'..='\u{206f}' | '、' | '。' | '，' | '．')
    };
    for word in text.split(breaks).filter(|w| !w.is_empty()) {
        // (Greek is often typed with the Latin letters that look like its capitals.)
        let word: String = if greek {
            word.chars()
                .map(|c| match c {
                    'I' => 'Ι',
                    'A' => 'Α',
                    'O' => 'Ο',
                    other => other,
                })
                .collect()
        } else {
            word.to_owned()
        };
        // The longest name the word begins with, as written in lower case, in capitals or capitalised.
        let best = months
            .iter()
            .zip(1u32..)
            .flat_map(|(names, n)| names.iter().map(move |name| (name, n)))
            .filter(|(name, _)| {
                let mut letters = name.chars();
                let capitalised: String = letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect();
                // (The English names are not admitted all in lower case.)
                !english && word.starts_with(*name) || word.starts_with(&name.to_uppercase()) || word.starts_with(&capitalised)
            })
            .max_by_key(|(name, _)| name.chars().count());
        if let Some((_, n)) = best {
            found = Some(n);
        }
    }
    found
}

/// `i` to `xii`, in one case.
fn roman(text: &str) -> Option<u32> {
    if !(text.chars().all(|c| c.is_ascii_lowercase()) || text.chars().all(|c| c.is_ascii_uppercase())) {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    ["i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix", "x", "xi", "xii"].iter().zip(1u32..).find(|(r, _)| **r == lower).map(|(_, n)| n)
}

fn is_roman_letter(c: char) -> bool {
    matches!(c, 'i' | 'v' | 'x' | 'I' | 'V' | 'X')
}

/// A date as XML Schema writes it; `None` when there is no such day.
fn written(year: Option<i32>, month: u32, day: Option<u32>) -> Option<String> {
    match (year, day) {
        (Some(y), Some(d)) => {
            let date = NaiveDate::from_ymd_opt(y, month, d)?;
            Some(format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day()))
        }
        // A day of every year (29 February is one).
        (None, Some(d)) => NaiveDate::from_ymd_opt(2000, month, d).map(|_| format!("--{month:02}-{d:02}")),
        (Some(y), None) => (1..=12).contains(&month).then(|| format!("{y:04}-{month:02}")),
        (None, None) => None,
    }
}

fn date(order: Order, kind: Month, input: &str) -> Option<String> {
    use Order::*;
    let digits = match kind {
        Month::Number(digits) => digits,
        // (Hindi month names come with Devanagari digits too.)
        Month::Name(months) if months == &HI => Digits::Devanagari,
        _ => Digits::Ascii,
    };
    let Runs { numbers, between } = runs(input, digits)?;
    let numbers: Vec<&str> = numbers.iter().map(String::as_str).collect();
    let between: Vec<&str> = between.iter().map(String::as_str).collect();
    let (first, last) = (*between.first()?, *between.last()?);
    let inner = between.get(1..between.len().checked_sub(1)?)?;
    let (y, m, d) = match kind {
        Month::Number(_) => {
            // Nothing before the first number; something between each two; after the last one only where the year comes first.
            if !first.is_empty() || inner.iter().any(|b| b.is_empty()) || !(last.is_empty() || matches!(order, Ym | Ymd)) {
                return None;
            }
            match (order, numbers.as_slice()) {
                (Dm, [d, m]) => (None, small(m)?, Some(small(d)?)),
                (Md, [m, d]) => (None, small(m)?, Some(small(d)?)),
                (Dmy, [d, m, y]) => (Some(year(y)?), small(m)?, Some(small(d)?)),
                (Mdy, [m, d, y]) => (Some(year(y)?), small(m)?, Some(small(d)?)),
                (My, [m, y]) => (Some(year(y)?), small(m)?, None),
                (Ym, [y, m]) => (Some(year(y)?), small(m)?, None),
                (Ymd, [y, m, d]) => (Some(year(y)?), small(m)?, Some(small(d)?)),
                _ => return None,
            }
        }
        Month::Name(months) => {
            let month = |text: &str| month_named(text, months);
            match (order, numbers.as_slice()) {
                (Dm, [d]) if first.is_empty() => (None, month(last)?, Some(small(d)?)),
                (Md, [d]) => (None, month(first)?, Some(small(d)?)),
                (Dmy, [d, y]) if first.is_empty() => (Some(year(y)?), month(inner.first()?)?, Some(small(d)?)),
                (Mdy, [d, y]) if !inner.first()?.is_empty() => (Some(year(y)?), month(first)?, Some(small(d)?)),
                (My, [y]) => (Some(year(y)?), month(first)?, None),
                (Ym, [y]) if first.is_empty() => (Some(year(y)?), month(last)?, None),
                (Ymd, [y, d]) if first.is_empty() => (Some(year(y)?), month(inner.first()?)?, Some(small(d)?)),
                (Ydm, [y, d]) if first.is_empty() && !inner.first()?.is_empty() => (Some(year(y)?), month(last)?, Some(small(d)?)),
                _ => return None,
            }
        }
        Month::Roman => match (order, numbers.as_slice()) {
            (Dm, [d]) if first.is_empty() => {
                let before = last.trim_end_matches(is_roman_letter);
                if before.is_empty() {
                    return None;
                }
                (None, roman(last.get(before.len()..)?)?, Some(small(d)?))
            }
            (Dmy, [d, y]) if first.is_empty() => {
                let middle = *inner.first()?;
                let month = middle.trim_matches(|c| !is_roman_letter(c));
                if middle.starts_with(month) || middle.ends_with(month) {
                    return None;
                }
                (Some(year(y)?), roman(month)?, Some(small(d)?))
            }
            (My, [y]) => {
                let month: String = first.chars().take_while(|c| is_roman_letter(*c)).collect();
                if month.len() == first.len() {
                    return None;
                }
                (Some(year(y)?), roman(&month)?, None)
            }
            _ => return None,
        },
    };
    written(y, m, d)
}

/// The text after `part` at its start, spaces aside.
fn after<'a>(text: &'a str, part: &str) -> Option<&'a str> {
    text.trim_start_matches([' ', '\u{a0}']).strip_prefix(part)
}

/// One or two digits (full-width ones too) at the start, spaces aside, and what follows.
fn leading_number(text: &str) -> Option<(u32, &str)> {
    let text = text.trim_start_matches([' ', '\u{a0}']);
    let length: usize = text.chars().take_while(|c| digit(*c, Digits::Full).is_some()).map(char::len_utf8).sum();
    let value: String = text.get(..length)?.chars().filter_map(|c| digit(c, Digits::Full)).collect();
    Some((small(&value)?, text.get(length..)?))
}

fn era(with_day: bool, reiwa: bool, input: &str) -> Option<String> {
    const ERAS: [(&str, &str, i32); 5] =
        [("明治", "明", 1868), ("大正", "大", 1912), ("昭和", "昭", 1926), ("平成", "平", 1989), ("令和", "令", 2019)];
    let (first, rest) = ERAS
        .iter()
        .filter(|e| reiwa || e.2 != 2019)
        .find_map(|(long, short, first)| input.strip_prefix(long).or_else(|| input.strip_prefix(short)).map(|rest| (*first, rest)))?;
    // The first year of an era is also written 元.
    let (number, rest) = match after(rest, "元") {
        Some(rest) => (1, rest),
        None => leading_number(rest)?,
    };
    // (An era has no year 0.)
    let year = first.checked_add(i32::try_from(number).ok()?.checked_sub(1).filter(|n| *n >= 0)?)?;
    year_month_day(Some(year), with_day, after(rest, "年")?)
}

fn cjk(with_day: bool, input: &str) -> Option<String> {
    let length: usize = input.chars().take_while(|c| digit(*c, Digits::Full).is_some()).map(char::len_utf8).sum();
    let digits: String = input.get(..length)?.chars().filter_map(|c| digit(c, Digits::Full)).collect();
    year_month_day(Some(year(&digits)?), with_day, after(input.get(length..)?, "年")?)
}

/// `月` and, with `with_day`, a day and `日`, after the year.
fn year_month_day(year: Option<i32>, with_day: bool, rest: &str) -> Option<String> {
    let (month, rest) = leading_number(rest)?;
    let rest = after(rest, "月")?;
    let (day, rest) = if with_day {
        let (day, rest) = leading_number(rest)?;
        (Some(day), after(rest, "日")?)
    } else {
        (None, rest)
    };
    rest.is_empty().then(|| written(year, month, day)).flatten()
}

/// The Saka month a word names, in Devanagari or in Latin letters.
fn saka_month(word: &str) -> Option<u32> {
    // A word that has `from` and later `to`.
    let spans = |from: &str, to: &str| word.find(from).is_some_and(|at| word.get(at + from.len()..).and_then(|r| r.find(to)).is_some_and(|n| n > 0));
    let has = |names: &[&str]| names.iter().any(|n| word.contains(n));
    let found = [
        spans("C", "ait") || has(&["चैत्र"]),
        has(&["Vai", "वैशाख", "बैसाख"]),
        has(&["Jy", "ज्येष्ठ"]),
        has(&["dha", "ḍha", "आषाढ", "आषाढ़"]),
        has(&["vana", "Śrāvaṇa", "श्रावण", "सावन"]),
        spans("Bh", "dra") || has(&["Proṣṭhapada", "भाद्रपद", "भादो"]),
        has(&["in", "आश्विन"]),
        spans("K", "rti") || has(&["कार्तिक"]),
        spans("M", "rga") || has(&["Agra", "मार्गशीर्ष", "अगहन"]),
        has(&["Pau", "पौष"]),
        spans("M", "gh") || has(&["माघ"]),
        spans("Ph", "lg") || has(&["फाल्गुन"]),
    ];
    found.iter().zip(1u32..).find(|(f, _)| **f).map(|(_, n)| n)
}

/// The Gregorian date of a day of the Indian national calendar: its year begins on 22 March (21 March in a leap year) of the
/// Gregorian year 78 later; the first month has 30 days (31 in a leap year), the next five 31, the last six 30.
fn gregorian(year: i32, month: u32, day: u32) -> Option<NaiveDate> {
    let start_year = year.checked_add(78)?;
    let leap = NaiveDate::from_ymd_opt(start_year, 2, 29).is_some();
    let start = NaiveDate::from_ymd_opt(start_year, 3, if leap { 21 } else { 22 })?;
    let length = |m: u32| match m {
        1 => 30 + u64::from(leap),
        2..=6 => 31,
        _ => 30,
    };
    if !(1..=12).contains(&month) || day == 0 || u64::from(day) > length(month) {
        return None;
    }
    let before: u64 = (1..month).map(length).sum();
    start.checked_add_days(chrono::Days::new(before + u64::from(day) - 1))
}

fn saka(input: &str) -> Option<String> {
    let Runs { numbers, between } = runs(input, Digits::Devanagari)?;
    let [day, year] = numbers.as_slice() else { return None };
    if !between.first()?.is_empty() || !between.last()?.is_empty() {
        return None;
    }
    let month = between.get(1)?.split([' ', '.', ',', '-', '/']).find_map(saka_month)?;
    let day = small(day)?;
    let number: i32 = year.parse().ok()?;
    let date = match year.len() {
        4 => gregorian(number, month, day)?,
        // Two digits: the year of the Indian calendar whose day falls in 2000 to 2099.
        2 => [1900, 2000]
            .iter()
            .filter_map(|century| gregorian(number.checked_add(*century)?, month, day))
            .find(|d| (2000..2100).contains(&d.year()))?,
        _ => return None,
    };
    Some(format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day()))
}

fn hindi(input: &str) -> Option<String> {
    let Runs { numbers, between } = runs(input, Digits::Devanagari)?;
    if !between.first()?.is_empty() || !between.last()?.is_empty() {
        return None;
    }
    let (day, month, year_text) = match numbers.as_slice() {
        [d, y] => (d, month_named(between.get(1)?, &HI)?, y),
        [d, m, y] => (d, small(m)?, y),
        _ => return None,
    };
    if !matches!(year_text.len(), 2 | 4) {
        return None;
    }
    written(Some(year(year_text)?), month, Some(small(day)?))
}

/// A number without surplus zeros: `whole` and `fraction` are digits.
fn canonical(whole: &str, fraction: &str) -> Option<String> {
    if whole.is_empty() && fraction.is_empty() || !whole.chars().chain(fraction.chars()).all(|c| c.is_ascii_digit()) {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    let mut out = if whole.is_empty() { "0".to_owned() } else { whole.to_owned() };
    let fraction = fraction.trim_end_matches('0');
    if !fraction.is_empty() {
        out.push('.');
        out.push_str(fraction);
    }
    Some(out)
}

/// The whole part and the fraction; `None` for a point with nothing after it.
fn parts(text: &str, point: char) -> Option<(&str, &str)> {
    match text.split_once(point) {
        Some((_, "")) => None,
        Some(parts) => Some(parts),
        None => Some((text, "")),
    }
}

/// The digits of a whole part grouped by `separator`, a space or a no-break space, when `group` admits the groups' lengths.
fn ungroup(text: &str, separator: char, group: impl Fn(&[usize]) -> bool) -> Option<String> {
    let parts: Vec<&str> = text.split([separator, ' ', '\u{a0}']).collect();
    if !parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let lengths: Vec<usize> = parts.iter().map(|p| p.len()).collect();
    (parts.len() == 1 || group(&lengths)).then(|| parts.concat())
}

/// By threes: after the first group each separator is followed by three digits, or a multiple of three written together.
fn by_threes(lengths: &[usize]) -> bool {
    lengths.iter().skip(1).all(|n| n % 3 == 0)
}

fn by_twos_and_three(lengths: &[usize]) -> bool {
    match lengths {
        [first, middle @ .., last] => (1..=2).contains(first) && middle.iter().all(|n| *n == 2) && *last == 3,
        _ => true,
    }
}

fn number(kind: Number, input: &str) -> Option<String> {
    match kind {
        Number::Dot { apos } | Number::Comma { apos } => {
            let comma = matches!(kind, Number::Comma { .. });
            let (point, separator) = if comma { (',', '.') } else { ('.', ',') };
            let separates = |c: char| c == separator || c == ' ' || c == '\u{a0}' || apos && matches!(c, '\'' | '`' | '´' | '’' | '′');
            let (whole, fraction) = parts(input, point)?;
            let whole: String = whole.chars().filter(|c| !separates(*c)).collect();
            // (A space or a no-break space may group the fraction's digits too.)
            let fraction: String = fraction.chars().filter(|c| !matches!(c, ' ' | '\u{a0}')).collect();
            canonical(&whole, &fraction)
        }
        Number::Grouped { separator, point } => {
            let (whole, fraction) = parts(input, point)?;
            canonical(&ungroup(whole, separator, by_threes)?, fraction)
        }
        Number::Indian => {
            let (whole, fraction) = parts(input, '.')?;
            canonical(&ungroup(whole, ',', by_twos_and_three)?, fraction)
        }
        Number::Unit { apos } => {
            let normal: String = input.chars().map(|c| digit(c, Digits::Full).unwrap_or(c)).collect();
            let separates = |c: char| matches!(c, '.' | ',' | '，') || apos && matches!(c, '\'' | '`' | '´' | '’' | '′' | '＇');
            unit_number(&normal, |c| c.is_ascii_digit() || separates(c), |whole| Some(whole.chars().filter(|c| !separates(*c)).collect()), separates)
        }
        Number::GroupedUnit | Number::IndianUnit => {
            let normal: String = input.chars().map(|c| digit(c, Digits::Full).unwrap_or(c)).collect();
            let indian = kind == Number::IndianUnit;
            let punctuation = |c: char| matches!(c, '.' | ',' | '，' | '．');
            // (The Indian rules group with commas and spaces; a unit begins at anything else.)
            let separates = move |c: char| if indian { matches!(c, ',' | ' ' | '\u{a0}') } else { matches!(c, '.' | ',' | '，') };
            unit_number(
                &normal,
                |c| c.is_ascii_digit() || separates(c),
                |whole| {
                    // (The space before the unit is not part of the number.)
                    let whole = whole.trim_end_matches([' ', '\u{a0}']);
                    if indian {
                        ungroup(whole, ',', by_twos_and_three)
                    } else {
                        let plain: String = whole.chars().map(|c| if matches!(c, '.' | '，') { ',' } else { c }).collect();
                        // (Not to be grouped by spaces, and no leading zero.)
                        (!plain.contains([' ', '\u{a0}']) && (plain == "0" || !plain.starts_with('0')))
                            .then(|| ungroup(&plain, ',', |l| l.first().is_some_and(|n| *n <= 3) && by_threes(l)))
                            .flatten()
                    }
                },
                punctuation,
            )
        }
    }
}

/// The whole part (the characters `belongs` admits at the start), a unit, one or two digits of hundredths and perhaps another unit.
fn unit_number(
    text: &str,
    belongs: impl Fn(char) -> bool,
    whole: impl Fn(&str) -> Option<String>,
    not_in_a_unit: impl Fn(char) -> bool,
) -> Option<String> {
    let at = text.find(|c| !belongs(c))?;
    let (before, rest) = (text.get(..at)?, text.get(at..)?);
    let start = rest.find(|c: char| c.is_ascii_digit())?;
    let (unit, rest) = (rest.get(..start)?, rest.get(start..)?);
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    let (cents, tail) = (rest.get(..end)?, rest.get(end..)?);
    if unit.chars().next().is_some_and(&not_in_a_unit) || !(1..=2).contains(&cents.len()) || tail.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    let whole = whole(before)?;
    if whole.is_empty() {
        return None;
    }
    // One digit of hundredths is that many hundredths.
    canonical(&whole, &format!("{cents:0>2}"))
}
