//! What the XML of an invoice says, held against what the pages of its PDF show. No model and no network: every value of the XML is
//! searched in the text of the pages, in the ways a person writes it (`1.190,00`, `1,190.00`, `01.11.2026`, `1. November 2026`), and
//! a value that is not there is looked for where its label is, to say what the page has instead. A bank account on a page that the
//! XML does not have is reported too.
//!
//! What it cannot do: a page that is a picture has no text (a scan), and a value found somewhere on the page is not shown to be in
//! the right place. The report says so.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use chrono::NaiveDate;
use xmlcraft_einvoice::model::{Decimal, Field, Invoice, Party};
use xmlcraft_pdf_render::text::DocumentText;

/// The most lines of an invoice that are compared.
pub const MAX_LINES: usize = 500;
/// The most bank accounts found on the pages that are reported.
const MAX_EXTRA: usize = 20;
/// The most rows of one item name whose numbers are looked at.
const MAX_ROWS_OF_ONE_NAME: usize = 50;
/// The longest text of a value or of what the page has that a row keeps.
const MAX_SHOWN: usize = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The page shows what the XML says.
    Found,
    /// The page shows something else where this is.
    Different,
    /// The page does not show it.
    Missing,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Found => "found",
            Status::Different => "different",
            Status::Missing => "missing",
        }
    }
}

/// Where on the pages.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// From 0.
    pub page: usize,
    /// Left, top, right, bottom in points from the top left of the page.
    pub rect: [f32; 4],
}

/// One value of the XML.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// What it is, for a person.
    pub label: String,
    /// The dotted path of the invoice model (`totals.payable`).
    pub path: String,
    /// The value as the XML has it, written the way the page would.
    pub value: String,
    /// The bytes of the value in the XML.
    pub range: Range<usize>,
    pub status: Status,
    /// What the page has instead, when it is different.
    pub page_value: Option<String>,
    pub place: Option<Place>,
}

/// A bank account the pages show and the XML does not have.
#[derive(Clone, Debug, PartialEq)]
pub struct Extra {
    pub value: String,
    pub place: Place,
}

/// What the comparison found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Check {
    pub rows: Vec<Row>,
    pub extra: Vec<Extra>,
    /// What the reader should know before trusting the result.
    pub notes: Vec<String>,
}

impl Check {
    pub fn count(&self, status: Status) -> usize {
        self.rows.iter().filter(|r| r.status == status).count()
    }

    /// Nothing is different, missing or added.
    pub fn agrees(&self) -> bool {
        self.extra.is_empty() && self.rows.iter().all(|r| r.status == Status::Found)
    }
}

/// The text of one page line, and the line joined with its neighbours for values that wrap.
struct Text {
    page: usize,
    line: usize,
    /// The characters of the line, lower-cased where a letter has one lower-case character (so positions stay).
    chars: Vec<char>,
}

struct Pages<'a> {
    doc: &'a DocumentText,
    lines: Vec<Text>,
}

fn lower(c: char) -> char {
    let mut it = c.to_lowercase();
    match (it.next(), it.next()) {
        (Some(l), None) => l,
        _ => c,
    }
}

/// A value found: the line it is on and its characters.
#[derive(Clone, Copy)]
struct Hit {
    index: usize,
    start: usize,
    end: usize,
}

impl<'a> Pages<'a> {
    fn new(doc: &'a DocumentText) -> Self {
        let lines = doc
            .pages
            .iter()
            .enumerate()
            .flat_map(|(page, p)| p.lines.iter().enumerate().map(move |(line, l)| Text { page, line, chars: l.text.chars().map(lower).collect() }))
            .collect();
        Self { doc, lines }
    }

    fn place(&self, hit: Hit) -> Option<Place> {
        let text = self.lines.get(hit.index)?;
        let line = self.doc.pages.get(text.page)?.lines.get(text.line)?;
        Some(Place { page: text.page, rect: line.rect(hit.start..hit.end)? })
    }

    /// The text of the line between two characters, as the page has it.
    fn text(&self, hit: Hit) -> String {
        let Some(text) = self.lines.get(hit.index) else { return String::new() };
        let Some(line) = self.doc.pages.get(text.page).and_then(|p| p.lines.get(text.line)) else { return String::new() };
        line.text.chars().skip(hit.start).take(hit.end.saturating_sub(hit.start)).take(MAX_SHOWN).collect()
    }

    /// The first place `wanted` (lower-case) is, at word boundaries, with any run of white space matching any other.
    fn find_words(&self, wanted: &str) -> Option<Hit> {
        self.find_words_from(wanted, 0)
    }

    /// The lines `wanted` is on (a name can be on more than one row), at most [`MAX_ROWS_OF_ONE_NAME`].
    fn rows_of(&self, wanted: &str) -> Vec<usize> {
        let mut out = Vec::new();
        let mut from = 0;
        while let Some(hit) = self.find_words_from(wanted, from) {
            out.push(hit.index);
            from = hit.index.saturating_add(1);
            if out.len() >= MAX_ROWS_OF_ONE_NAME {
                break;
            }
        }
        out
    }

    /// [`Self::find_words`] in the lines from `from` on.
    fn find_words_from(&self, wanted: &str, from: usize) -> Option<Hit> {
        let words: Vec<Vec<char>> = wanted.split_whitespace().map(|w| w.chars().map(lower).collect()).collect();
        let first = words.first()?;
        for (index, text) in self.lines.iter().enumerate().skip(from) {
            for start in 0..text.chars.len() {
                if !starts_word(&text.chars, start) {
                    continue;
                }
                let mut at = start;
                let mut all = true;
                for (i, word) in words.iter().enumerate() {
                    if i > 0 {
                        while text.chars.get(at).is_some_and(|c| c.is_whitespace()) {
                            at += 1;
                        }
                    }
                    let end = at.saturating_add(word.len());
                    if text.chars.get(at..end) != Some(word.as_slice()) {
                        all = false;
                        break;
                    }
                    at = end;
                }
                if all && ends_word(&text.chars, at) {
                    return Some(Hit { index, start, end: at });
                }
            }
        }
        // A value that wraps: its words on this line and the next lines of the page.
        if words.len() > 1 {
            for (index, text) in self.lines.iter().enumerate().skip(from) {
                let n = text.chars.len();
                for start in 0..n {
                    if !starts_word(&text.chars, start) || text.chars.get(start..start.saturating_add(first.len())) != Some(first.as_slice()) {
                        continue;
                    }
                    let rest: String = text.chars.iter().skip(start).collect();
                    let mut joined: Vec<String> = rest.split_whitespace().map(str::to_owned).collect();
                    let on_first = joined.len();
                    for next in self.lines.iter().skip(index + 1).take(2).filter(|t| t.page == text.page) {
                        let line: String = next.chars.iter().collect();
                        joined.extend(line.split_whitespace().map(str::to_owned));
                    }
                    let same = |a: &String, b: &Vec<char>| a.trim_end_matches([',', ';', ':']).chars().eq(b.iter().copied());
                    if on_first < words.len() && joined.len() >= words.len() && joined.iter().zip(&words).all(|(a, b)| same(a, b)) {
                        return Some(Hit { index, start, end: n });
                    }
                }
            }
        }
        None
    }

    /// The first place an identifier is, ignoring the spaces, dots, dashes and slashes people write in it.
    fn find_compact(&self, wanted: &str) -> Option<Hit> {
        let wanted: Vec<char> = wanted.chars().filter(|c| c.is_alphanumeric()).map(lower).collect();
        if wanted.is_empty() {
            return None;
        }
        for (index, text) in self.lines.iter().enumerate() {
            for start in 0..text.chars.len() {
                if !starts_word(&text.chars, start) {
                    continue;
                }
                let mut at = start;
                let mut matched = 0;
                while let Some(&c) = text.chars.get(at) {
                    if matched == wanted.len() {
                        break;
                    }
                    if wanted.get(matched) == Some(&c) {
                        matched += 1;
                    } else if !(matched > 0 && matches!(c, ' ' | '.' | '-' | '/')) {
                        break;
                    }
                    at += 1;
                }
                if matched == wanted.len() && ends_word(&text.chars, at) {
                    return Some(Hit { index, start, end: at });
                }
            }
        }
        None
    }

    /// The lines that have one of the labels, with where the label ends.
    fn labelled<'b>(&'b self, labels: &'b [&str]) -> impl Iterator<Item = (usize, usize)> + 'b {
        labels.iter().flat_map(move |label| {
            let wanted: Vec<char> = label.chars().collect();
            self.lines.iter().enumerate().filter_map(move |(index, text)| {
                let at = text.chars.windows(wanted.len().max(1)).position(|w| w == wanted.as_slice())?;
                starts_word(&text.chars, at).then_some((index, at.saturating_add(wanted.len())))
            })
        })
    }
}

fn starts_word(chars: &[char], at: usize) -> bool {
    at == 0 || chars.get(at - 1).is_none_or(|c| !c.is_alphanumeric())
}

fn ends_word(chars: &[char], at: usize) -> bool {
    chars.get(at).is_none_or(|c| !c.is_alphanumeric())
}

/// The ways a name is written: as it is, with `ß` for `ss`, and with `ss` for `ß`.
fn spellings(text: &str) -> Vec<String> {
    let mut out = vec![text.to_owned()];
    for other in [text.replace("ss", "ß"), text.replace('ß', "ss")] {
        if !out.contains(&other) {
            out.push(other);
        }
    }
    out
}

/// An amount or a number as written on a page.
struct Number {
    hit: Hit,
    value: Decimal,
}

fn is_group_mark(c: char) -> bool {
    matches!(c, ' ' | '\u{a0}' | '\u{202f}' | '\'')
}

/// The readings of the number written as `chars` at `hit`.
fn number(out: &mut Vec<Number>, hit: Hit, chars: &[char], negative: bool) {
    let written: String = chars.iter().filter(|&&c| !is_group_mark(c)).collect();
    for value in readings(&written) {
        let value = if negative { value.mantissa.checked_neg().map(|mantissa| Decimal { mantissa, ..value }) } else { Some(value) };
        if let Some(value) = value {
            out.push(Number { hit, value });
        }
    }
}

/// Every number on the pages, in German (`1.234,50`), English (`1,234.50`) and plain (`1234.50`, `1 234,50`) writing.
fn numbers(pages: &Pages<'_>) -> Vec<Number> {
    let mut out = Vec::new();
    for (index, text) in pages.lines.iter().enumerate() {
        let chars = &text.chars;
        let mut at = 0;
        while at < chars.len() {
            if !chars.get(at).is_some_and(char::is_ascii_digit) || (at > 0 && chars.get(at - 1).is_some_and(|c| c.is_alphanumeric())) {
                at += 1;
                continue;
            }
            let start = at;
            let mut end = at;
            // Digits, and separators that have a digit after them; a space only between groups of three.
            while let Some(&c) = chars.get(end) {
                let digit_after = |n: usize| chars.get(end + n).is_some_and(char::is_ascii_digit);
                // A space groups thousands: after one to three digits, before exactly three, and before any decimals.
                let so_far = chars.get(start..end).unwrap_or_default();
                let grouped = is_group_mark(c)
                    && (1..=3).contains(&so_far.iter().rev().take_while(|c| c.is_ascii_digit()).count())
                    && !so_far.iter().any(|c| matches!(c, '.' | ','))
                    && (1..=3).all(digit_after)
                    && !digit_after(4);
                if c.is_ascii_digit() || (matches!(c, '.' | ',') && digit_after(1)) || grouped {
                    end += 1;
                } else {
                    break;
                }
            }
            at = end.max(start + 1);
            let negative = start > 0
                && matches!(chars.get(start - 1), Some('-' | '−' | '–'))
                && (start < 2 || !chars.get(start - 2).is_some_and(char::is_ascii_digit));
            number(&mut out, Hit { index, start, end }, chars.get(start..end).unwrap_or_default(), negative);
            // What looks grouped may be two columns side by side ("3 150,00"): each part is a number too.
            let parts = chars.get(start..end).unwrap_or_default();
            if parts.iter().any(|&c| is_group_mark(c)) {
                let mut from = start;
                for part in parts.split(|&c| is_group_mark(c)) {
                    let to = from.saturating_add(part.len());
                    number(&mut out, Hit { index, start: from, end: to }, part, false);
                    from = to.saturating_add(1);
                }
            }
        }
    }
    out
}

/// What a written number can mean: one value, or two where `1.234` can be a thousand or a decimal.
fn readings(written: &str) -> Vec<Decimal> {
    let dots = written.matches('.').count();
    let commas = written.matches(',').count();
    let as_decimal = |thousands: char, point: char| {
        let plain: String = written.chars().filter(|&c| c != thousands).map(|c| if c == point { '.' } else { c }).collect();
        Decimal::parse(&plain)
    };
    let mut out = Vec::new();
    // A mark groups thousands only where the digits are grouped so: "150,00" is no fifteen thousand, and "1.11.26" no number.
    match (dots, commas) {
        (0, 0) => out.extend(Decimal::parse(written)),
        (0, 1) => {
            out.extend(as_decimal('.', ','));
            if grouped_in_threes(written, ',') {
                out.extend(as_decimal(',', '.'));
            }
        }
        (1, 0) => {
            out.extend(Decimal::parse(written));
            if grouped_in_threes(written, '.') {
                out.extend(as_decimal('.', ','));
            }
        }
        (_, 0) if grouped_in_threes(written, '.') => out.extend(as_decimal('.', ',')),
        (0, _) if grouped_in_threes(written, ',') => out.extend(as_decimal(',', '.')),
        (0, _) | (_, 0) => {}
        // Both: the last one is the decimal point.
        _ => {
            let (point, mark) = if written.rfind(',') > written.rfind('.') { (',', '.') } else { ('.', ',') };
            if written.rsplit_once(point).is_some_and(|(whole, _)| grouped_in_threes(whole, mark)) {
                out.extend(as_decimal(mark, point));
            }
        }
    }
    out.dedup();
    out
}

/// Whether the digits of `written` are grouped in thousands by `mark`: one to three of them, then threes.
fn grouped_in_threes(written: &str, mark: char) -> bool {
    let mut parts = written.split(mark);
    let first = parts.next().unwrap_or_default();
    (1..=3).contains(&first.len()) && !first.starts_with('0') && parts.all(|part| part.len() == 3)
}

/// Whether two numbers are the same value (`19`, `19.00`).
fn same(a: Decimal, b: Decimal) -> bool {
    let scale = a.scale.max(b.scale);
    let at = |d: Decimal| 10i128.checked_pow(scale - d.scale).and_then(|f| d.mantissa.checked_mul(f));
    matches!((at(a), at(b)), (Some(x), Some(y)) if x == y)
}

/// An amount as German invoices write it: `1.190,00`.
fn written_amount(value: Decimal) -> String {
    let (whole, fraction) = value.digits();
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push('.');
        }
        grouped.push(c);
    }
    let sign = if value.is_negative() { "-" } else { "" };
    if fraction.is_empty() { format!("{sign}{grouped}") } else { format!("{sign}{grouped},{fraction}") }
}

/// The names of the months, German and English, with their numbers.
const MONTHS: &[(&str, u32)] = &[
    ("januar", 1),
    ("january", 1),
    ("jan", 1),
    ("februar", 2),
    ("february", 2),
    ("feb", 2),
    ("märz", 3),
    ("maerz", 3),
    ("march", 3),
    ("mär", 3),
    ("mar", 3),
    ("april", 4),
    ("apr", 4),
    ("mai", 5),
    ("may", 5),
    ("juni", 6),
    ("june", 6),
    ("jun", 6),
    ("juli", 7),
    ("july", 7),
    ("jul", 7),
    ("august", 8),
    ("aug", 8),
    ("september", 9),
    ("sept", 9),
    ("sep", 9),
    ("oktober", 10),
    ("october", 10),
    ("okt", 10),
    ("oct", 10),
    ("november", 11),
    ("nov", 11),
    ("dezember", 12),
    ("december", 12),
    ("dez", 12),
    ("dec", 12),
];

struct OnDate {
    hit: Hit,
    date: NaiveDate,
}

/// Every date on the pages: `01.11.2026`, `1.11.26`, `2026-11-01`, `01/11/2026` (day first, and month first where that is a date
/// too), `1. November 2026`, `November 1, 2026`.
fn dates(pages: &Pages<'_>) -> Vec<OnDate> {
    let mut out = Vec::new();
    for (index, text) in pages.lines.iter().enumerate() {
        // The runs of digits and of letters, with where they are.
        let mut parts: Vec<(usize, usize, String)> = Vec::new();
        let mut at = 0;
        while let Some(&c) = text.chars.get(at) {
            if !c.is_alphanumeric() {
                at += 1;
                continue;
            }
            let digits = c.is_ascii_digit();
            let start = at;
            while text.chars.get(at).is_some_and(|c| c.is_alphanumeric() && c.is_ascii_digit() == digits) {
                at += 1;
            }
            parts.push((start, at, text.chars.get(start..at).unwrap_or_default().iter().collect()));
        }
        for three in parts.windows(3) {
            let [a, b, c] = three else { continue };
            let between = |x: &(usize, usize, String), y: &(usize, usize, String)| -> String {
                text.chars.get(x.1..y.0).unwrap_or_default().iter().filter(|c| !c.is_whitespace()).collect()
            };
            let (first, second) = (between(a, b), between(b, c));
            let number = |s: &str| s.parse::<u32>().ok();
            let month = |s: &str| MONTHS.iter().find(|(name, _)| *name == s).map(|(_, m)| *m);
            let year = |s: &str| match (s.len(), number(s)) {
                (4, Some(y)) => i32::try_from(y).ok(),
                (2, Some(y)) => i32::try_from(y).ok().map(|y| y + 2000),
                _ => None,
            };
            let mut found = Vec::new();
            let day_month_year = |d: Option<u32>, m: Option<u32>, y: Option<i32>| NaiveDate::from_ymd_opt(y?, m?, d?);
            match (first.as_str(), second.as_str()) {
                (".", ".") => found.extend(day_month_year(number(&a.2), number(&b.2), year(&c.2))),
                ("-", "-") if a.2.len() == 4 => found.extend(day_month_year(number(&c.2), number(&b.2), year(&a.2))),
                ("/", "/") => {
                    found.extend(day_month_year(number(&a.2), number(&b.2), year(&c.2)));
                    found.extend(day_month_year(number(&b.2), number(&a.2), year(&c.2)));
                }
                _ => {}
            }
            if matches!(first.as_str(), "." | "") {
                found.extend(day_month_year(number(&a.2), month(&b.2), year(&c.2)));
            }
            if matches!(second.as_str(), "," | "") {
                found.extend(day_month_year(number(&b.2), month(&a.2), year(&c.2)));
            }
            for date in found {
                out.push(OnDate { hit: Hit { index, start: a.0, end: c.1 }, date });
            }
        }
    }
    out
}

/// An IBAN is two letters, two check digits and 11 to 30 more, whose value modulo 97 is 1.
fn is_iban(compact: &str) -> bool {
    let length = compact.len();
    if !(15..=34).contains(&length) || !compact.is_ascii() {
        return false;
    }
    let bytes = compact.as_bytes();
    let shape = bytes.iter().take(2).all(u8::is_ascii_uppercase) && bytes.iter().skip(2).take(2).all(u8::is_ascii_digit);
    if !shape {
        return false;
    }
    let mut rest = 0u32;
    for &b in bytes.iter().skip(4).chain(bytes.iter().take(4)) {
        rest = match b {
            b'0'..=b'9' => (rest * 10 + u32::from(b - b'0')) % 97,
            b'A'..=b'Z' => (rest * 100 + u32::from(b - b'A') + 10) % 97,
            _ => return false,
        };
    }
    rest == 1
}

/// The bank accounts written on the pages.
fn ibans(pages: &Pages<'_>) -> Vec<(Hit, String)> {
    let mut out = Vec::new();
    for (index, text) in pages.lines.iter().enumerate() {
        let chars: Vec<char> = text.chars.iter().map(|c| c.to_ascii_uppercase()).collect();
        let mut at = 0;
        while at < chars.len() {
            let starts = starts_word(&text.chars, at)
                && chars.get(at..at + 2).is_some_and(|c| c.iter().all(char::is_ascii_uppercase))
                && chars.get(at + 2..at + 4).is_some_and(|c| c.iter().all(char::is_ascii_digit));
            if !starts {
                at += 1;
                continue;
            }
            let mut compact = String::new();
            let mut end = at;
            let mut longest = None;
            while let Some(&c) = chars.get(end) {
                if c.is_ascii_alphanumeric() && compact.len() < 34 {
                    compact.push(c);
                    end += 1;
                    if ends_word(&text.chars, end) && is_iban(&compact) {
                        longest = Some((end, compact.clone()));
                    }
                } else if c == ' ' && chars.get(end + 1).is_some_and(char::is_ascii_alphanumeric) {
                    end += 1;
                } else {
                    break;
                }
            }
            match longest {
                Some((end, iban)) => {
                    out.push((Hit { index, start: at, end }, iban));
                    at = end;
                }
                None => at += 1,
            }
        }
    }
    out
}

/// What the labels of a value are on German and English invoices (lower-case), most telling first.
struct Labels {
    number: &'static [&'static str],
    issue: &'static [&'static str],
    due: &'static [&'static str],
    delivery: &'static [&'static str],
    payable: &'static [&'static str],
    gross: &'static [&'static str],
    net: &'static [&'static str],
    tax: &'static [&'static str],
}

const LABELS: Labels = Labels {
    number: &[
        "rechnungsnummer",
        "rechnungs-nr",
        "rechnungsnr",
        "rechnung nr",
        "rechnung-nr",
        "belegnummer",
        "invoice number",
        "invoice no",
        "invoice #",
    ],
    issue: &["rechnungsdatum", "ausstellungsdatum", "belegdatum", "invoice date", "date of issue", "issue date", "datum"],
    due: &["fällig", "zahlbar bis", "zahlungsziel", "due date", "payment due", "due"],
    delivery: &["lieferdatum", "leistungsdatum", "delivery date", "service date"],
    payable: &["zahlbetrag", "zu zahlen", "fälliger betrag", "offener betrag", "amount due", "balance due", "total due"],
    gross: &["rechnungsbetrag", "gesamtbetrag", "bruttobetrag", "gesamtsumme", "brutto", "total amount", "grand total", "total"],
    net: &["nettobetrag", "summe netto", "zwischensumme", "netto", "net amount", "subtotal", "net total"],
    tax: &["umsatzsteuer", "mehrwertsteuer", "mwst", "ust", "vat", "tax"],
};

struct Comparison<'a> {
    pages: Pages<'a>,
    numbers: Vec<Number>,
    dates: Vec<OnDate>,
    check: Check,
}

impl Comparison<'_> {
    fn push(
        &mut self,
        label: impl Into<String>,
        path: impl Into<String>,
        value: String,
        field: &Field,
        found: Option<Hit>,
        instead: Option<(Hit, String)>,
    ) {
        let (status, place, page_value) = match (found, instead) {
            (Some(hit), _) => (Status::Found, self.pages.place(hit), None),
            (None, Some((hit, text))) => (Status::Different, self.pages.place(hit), Some(text)),
            (None, None) => (Status::Missing, None, None),
        };
        self.check.rows.push(Row {
            label: label.into(),
            path: path.into(),
            value: value.chars().take(MAX_SHOWN).collect(),
            range: field.range.clone(),
            status,
            page_value,
            place,
        });
    }

    /// Text that is searched as words (a name, a street, a town).
    fn words(&mut self, label: &str, path: &str, field: Option<&Field>) {
        let Some(field) = field.filter(|f| !f.text.trim().is_empty()) else { return };
        let found = spellings(&field.text).iter().find_map(|s| self.pages.find_words(s));
        self.push(label, path, field.text.clone(), field, found, None);
    }

    /// A number of an invoice line: it counts where it stands beside the item's name (`rows`, the lines that name it; anywhere when the
    /// name is not on the pages). `money`: written with two digits after the point.
    fn on_row(&mut self, label: String, path: String, field: Option<&Field>, rows: &[usize], money: bool) {
        let Some((field, value)) = field.and_then(|f| Some((f, f.decimal?))) else { return };
        let beside = |index: usize| rows.is_empty() || rows.iter().any(|&r| index.saturating_add(1) >= r && index <= r.saturating_add(2));
        let found = self.numbers.iter().find(|n| beside(n.hit.index) && same(n.value, value) && (!money || self.money(n.hit))).map(|n| n.hit);
        self.push(label, path, written_amount(value), field, found, None);
    }

    /// An identifier: spaces and punctuation in it are ignored. `shaped` says whether a word on a labelled line is one of its kind.
    fn identifier(&mut self, label: &str, path: &str, field: Option<&Field>, labels: &[&str], shaped: impl Fn(&str) -> bool) {
        let Some(field) = field.filter(|f| !f.text.trim().is_empty()) else { return };
        let found = self.pages.find_compact(&field.text);
        let instead = if found.is_some() { None } else { self.word_after(labels, shaped) };
        self.push(label, path, field.text.clone(), field, found, instead);
    }

    /// The first word after one of the labels that `shaped` accepts.
    fn word_after(&self, labels: &[&str], shaped: impl Fn(&str) -> bool) -> Option<(Hit, String)> {
        for (index, after) in self.pages.labelled(labels) {
            let text = self.pages.lines.get(index)?;
            let mut start = after;
            while start < text.chars.len() {
                while text.chars.get(start).is_some_and(|c| c.is_whitespace() || matches!(c, ':' | '.' | '#')) {
                    start += 1;
                }
                let mut end = start;
                while text.chars.get(end).is_some_and(|c| !c.is_whitespace()) {
                    end += 1;
                }
                if end == start {
                    break;
                }
                let hit = Hit { index, start, end };
                let word = self.pages.text(hit);
                if shaped(&word) {
                    return Some((hit, word));
                }
                start = end;
            }
        }
        None
    }

    fn date(&mut self, label: &str, path: &str, field: Option<&Field>, labels: &[&str]) {
        let Some((field, date)) = field.and_then(|f| Some((f, f.date?))) else { return };
        let found = self.dates.iter().find(|d| d.date == date).map(|d| d.hit);
        let instead = if found.is_some() {
            None
        } else {
            self.pages.labelled(labels).find_map(|(index, after)| {
                self.dates.iter().find(|d| d.hit.index == index && d.hit.start >= after).map(|d| (d.hit, self.pages.text(d.hit)))
            })
        };
        self.push(label, path, date.format("%d.%m.%Y").to_string(), field, found, instead);
    }

    /// An amount; `labels` say which line states it, and the last number with a decimal part on such a line is what it says.
    fn amount(&mut self, label: impl Into<String>, path: impl Into<String>, field: Option<&Field>, labels: &[&str]) {
        let Some((field, value)) = field.and_then(|f| Some((f, f.decimal?))) else { return };
        // The labelled line first: the same number elsewhere (a line item) says nothing about this total.
        let labelled: Vec<(usize, usize)> = self.pages.labelled(labels).collect();
        let on_labelled = labelled
            .iter()
            .find_map(|&(index, after)| self.numbers.iter().find(|n| n.hit.index == index && n.hit.start >= after && same(n.value, value)));
        let anywhere = || self.numbers.iter().find(|n| same(n.value, value) && self.money(n.hit));
        let stated = labelled
            .iter()
            .find_map(|&(index, after)| self.numbers.iter().rfind(|n| n.hit.index == index && n.hit.start >= after && self.money(n.hit)));
        let (found, instead) = match (on_labelled, stated) {
            (Some(n), _) => (Some(n.hit), None),
            (None, Some(other)) => (None, Some((other.hit, self.pages.text(other.hit)))),
            (None, None) => (anywhere().map(|n| n.hit), None),
        };
        self.push(label, path, written_amount(value), field, found, instead);
    }

    /// Whether a number on a page is written as money: with two digits after a point or a comma.
    fn money(&self, hit: Hit) -> bool {
        let Some(text) = self.pages.lines.get(hit.index) else { return false };
        let Some(tail) = text.chars.get(hit.end.saturating_sub(3).max(hit.start)..hit.end) else { return false };
        matches!(tail, ['.' | ',', a, b] if a.is_ascii_digit() && b.is_ascii_digit())
    }

    fn party(&mut self, who: &str, path: &str, party: &Party) {
        self.words(&format!("{who} name"), &format!("{path}.name"), party.name.as_ref());
        for (i, line) in party.address.lines.iter().take(3).enumerate() {
            self.words(&format!("{who} address"), &format!("{path}.address.lines.{}", i + 1), Some(line));
        }
        // Exactly: ignoring punctuation would find the postcode 10115 in the amount 10.115,00.
        self.words(&format!("{who} postcode"), &format!("{path}.address.postcode"), party.address.postcode.as_ref());
        self.words(&format!("{who} city"), &format!("{path}.address.city"), party.address.city.as_ref());
        self.identifier(
            &format!("{who} VAT ID"),
            &format!("{path}.vat_id"),
            party.vat_id.as_ref(),
            &["ust-idnr", "ust-id", "ustid", "umsatzsteuer-identifikationsnummer", "vat id", "vat no", "vat number"],
            // Only the same country's: the other party's number is not this one written differently.
            |word| {
                let prefix: String = party.vat_id.as_ref().map(|f| f.text.chars().take(2).collect()).unwrap_or_default();
                word.len() >= 8 && word.starts_with(&prefix) && word.chars().skip(2).any(|c| c.is_ascii_digit())
            },
        );
    }
}

/// Words as they are compared: lower case, one space between them.
fn plain(text: &str) -> String {
    text.split_whitespace().map(|w| w.chars().map(lower).collect::<String>()).collect::<Vec<_>>().join(" ")
}

/// Where `words` are on the pages, as whole words: on one line, else across the lines of one page (then the place is the line they
/// begin on). Fewer than three characters are not looked for, since they are anywhere.
pub fn locate(document: &DocumentText, words: &str) -> Option<Place> {
    let wanted = plain(words.trim_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\u{201e}' | '\u{201c}' | '\u{201d}' | '…')));
    if wanted.chars().count() < 3 {
        return None;
    }
    let pages = Pages::new(document);
    if let Some(place) = pages.find_words(&wanted).and_then(|hit| pages.place(hit)) {
        return Some(place);
    }
    let inside = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    for (page, text) in document.pages.iter().enumerate() {
        let (mut joined, mut starts) = (String::new(), Vec::new());
        for (index, line) in text.lines.iter().enumerate() {
            let one = plain(&line.text);
            if one.is_empty() {
                continue;
            }
            if !joined.is_empty() {
                joined.push(' ');
            }
            starts.push((joined.len(), index));
            joined.push_str(&one);
        }
        let found = joined.match_indices(&wanted).map(|(at, _)| at).find(|&at| {
            let before = joined.get(..at).and_then(|s| s.chars().next_back());
            let after = joined.get(at.saturating_add(wanted.len())..).and_then(|s| s.chars().next());
            !inside(before) && !inside(after)
        });
        if let Some(at) = found {
            let (_, index) = starts.iter().rev().find(|(start, _)| *start <= at)?;
            let line = text.lines.get(*index)?;
            return Some(Place { page, rect: line.rect(0..line.spans.len())? });
        }
    }
    None
}

/// Read the pages of `pdf` and hold `invoice` against them. Setting `cancel` stops the reading. An escaped panic is an error.
pub fn check_pdf(xml: &str, invoice: &Invoice, pdf: Arc<Vec<u8>>, cancel: Arc<AtomicBool>) -> Result<Check, String> {
    check_pdf_with_text(xml, invoice, pdf, cancel).map(|(check, _)| check)
}

/// [`check_pdf`], and the text of the pages it read.
pub fn check_pdf_with_text(xml: &str, invoice: &Invoice, pdf: Arc<Vec<u8>>, cancel: Arc<AtomicBool>) -> Result<(Check, DocumentText), String> {
    crate::guard(|| {
        let document = xmlcraft_pdf_render::text::text(pdf, cancel).map_err(|e| e.to_string())?;
        Ok((compare(xml, invoice, &document), document))
    })?
}

/// Hold `invoice`, read from `xml`, against the text of the pages.
pub fn compare(xml: &str, invoice: &Invoice, document: &DocumentText) -> Check {
    let pages = Pages::new(document);
    let numbers = numbers(&pages);
    let dates = dates(&pages);
    let accounts = ibans(&pages);
    let mut c = Comparison { pages, numbers, dates, check: Check::default() };

    let has_digit = |word: &str| word.chars().any(|ch| ch.is_ascii_digit());
    c.identifier("Invoice number", "number", invoice.number.as_ref(), LABELS.number, has_digit);
    c.date("Invoice date", "issue_date", invoice.issue_date.as_ref(), LABELS.issue);
    c.date("Due date", "due_date", invoice.due_date.as_ref(), LABELS.due);
    c.date("Delivery date", "delivery.date", invoice.delivery.date.as_ref(), LABELS.delivery);
    c.party("Seller", "seller", &invoice.seller);
    c.identifier(
        "Seller tax number",
        "seller.tax_registration",
        invoice.seller.tax_registration.as_ref(),
        &["steuernummer", "st.-nr", "tax number"],
        has_digit,
    );
    c.party("Buyer", "buyer", &invoice.buyer);
    c.identifier("Buyer reference", "buyer_reference", invoice.buyer_reference.as_ref(), &[], |_| false);
    c.identifier("Order reference", "order_reference", invoice.order_reference.as_ref(), &[], |_| false);

    let compact = |text: &str| text.chars().filter(|ch| ch.is_alphanumeric()).map(|ch| ch.to_ascii_uppercase()).collect::<String>();
    if let Some(iban) = invoice.payment.iban.as_ref() {
        let wanted = compact(&iban.text);
        let found = c.pages.find_compact(&iban.text);
        let instead = if found.is_some() { None } else { accounts.iter().find(|(_, a)| *a != wanted).map(|(hit, _)| (*hit, c.pages.text(*hit))) };
        c.push("IBAN", "payment.iban", iban.text.clone(), iban, found, instead);
    }
    // An account is the XML's when it is anywhere in it: the model has the first way to pay, an invoice can name several.
    let in_xml: String = xml.chars().filter(|ch| !ch.is_whitespace()).map(|ch| ch.to_ascii_uppercase()).collect();
    let mut reported: Vec<&String> = Vec::new();
    for (hit, account) in &accounts {
        if reported.len() < MAX_EXTRA
            && !reported.contains(&account)
            && !in_xml.contains(account.as_str())
            && let Some(place) = c.pages.place(*hit)
        {
            reported.push(account);
            c.check.extra.push(Extra { value: c.pages.text(*hit), place });
        }
    }

    for (i, line) in invoice.lines.iter().take(MAX_LINES).enumerate() {
        let n = i + 1;
        c.words(&format!("Line {n}: item"), &format!("lines.{n}.name"), line.name.as_ref());
        let name = line.name.as_ref().map(|f| f.text.as_str()).unwrap_or_default();
        let rows = spellings(name).iter().map(|s| c.pages.rows_of(s)).find(|r| !r.is_empty()).unwrap_or_default();
        c.on_row(format!("Line {n}: quantity"), format!("lines.{n}.quantity"), line.quantity.as_ref(), &rows, false);
        c.on_row(format!("Line {n}: unit price"), format!("lines.{n}.net_price"), line.net_price.as_ref(), &rows, true);
        c.on_row(format!("Line {n}: amount"), format!("lines.{n}.line_total"), line.line_total.as_ref(), &rows, true);
    }

    let totals = &invoice.totals;
    c.amount("Total without VAT", "totals.tax_exclusive", totals.tax_exclusive.as_ref(), LABELS.net);
    for (i, row) in invoice.vat_breakdown.iter().take(20).enumerate() {
        let rate = row.rate.as_ref().and_then(|f| f.decimal).map(written_amount);
        let label = rate.map_or_else(|| "VAT".to_owned(), |r| format!("VAT {r} %"));
        c.amount(label, format!("vat_breakdown.{}.tax", i + 1), row.tax.as_ref().filter(|f| f.decimal.is_some_and(|d| d.mantissa != 0)), LABELS.tax);
    }
    c.amount("Total with VAT", "totals.tax_inclusive", totals.tax_inclusive.as_ref(), LABELS.gross);
    c.amount("Paid already", "totals.prepaid", totals.prepaid.as_ref().filter(|f| f.decimal.is_some_and(|d| d.mantissa != 0)), &[]);
    c.amount("Amount due", "totals.payable", totals.payable.as_ref(), LABELS.payable);

    let mut check = c.check;
    let empty: Vec<usize> = document.pages.iter().enumerate().filter(|(_, p)| p.lines.is_empty()).map(|(i, _)| i + 1).collect();
    if empty.len() == document.pages.len() {
        check.notes.push("The pages show no text: a scan or a picture, which this comparison cannot read.".to_owned());
    } else if !empty.is_empty() {
        check.notes.push(format!(
            "No text on page {}: what is written there as a picture is not compared.",
            empty.iter().map(usize::to_string).collect::<Vec<_>>().join(", ")
        ));
    }
    if document.hidden > 0 {
        check.notes.push(format!("{} characters in the file are not visible on a page and are left out.", document.hidden));
    }
    if document.unreadable > 0 {
        check.notes.push(format!("{} characters on the pages cannot be told apart (the font does not say what they are).", document.unreadable));
    }
    if document.truncated || invoice.lines_total > MAX_LINES {
        check.notes.push("The file is large: not all of it was compared.".to_owned());
    }
    check
}

#[cfg(test)]
mod tests;
