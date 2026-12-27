//! Many invoices at once: one row of facts per file (who, which number, when, how much, to which account, valid or not), what stands
//! out across them (a number used twice by one seller, a seller whose bank account is not the same everywhere), and the table as CSV.
//! No model and no network. Files are handed in as bytes; listing and reading them is the caller's job.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use xmlcraft_einvoice::model::Decimal;

use crate::Document;

/// The most files of one check.
pub const MAX_FILES: usize = 2_000;
/// The largest file that is read.
pub const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// The most findings asked of each validation (the count is of all).
const FINDINGS: usize = 1;

/// Whether a file of this name is looked at.
pub fn is_candidate(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| e.eq_ignore_ascii_case("xml") || e.eq_ignore_ascii_case("pdf"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The schema and the rules that ship with the app found no error.
    Valid,
    /// They found this many findings, at least one of them an error.
    Invalid(usize),
    /// An XML or PDF file that carries no invoice.
    NoInvoice,
    /// It was not read, and why.
    Unreadable(String),
}

impl Verdict {
    pub fn name(&self) -> &'static str {
        match self {
            Verdict::Valid => "valid",
            Verdict::Invalid(_) => "invalid",
            Verdict::NoInvoice => "no invoice",
            Verdict::Unreadable(_) => "unreadable",
        }
    }
}

/// One file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    /// The name shown: the path below the folder checked.
    pub file: String,
    pub verdict: Verdict,
    pub seller: String,
    /// The seller's VAT id (or tax number), which tells two sellers of one name apart.
    pub seller_id: String,
    pub number: String,
    /// `YYYY-MM-DD`.
    pub date: String,
    pub currency: String,
    /// The amount due.
    pub amount: Option<Decimal>,
    /// Without spaces, in capitals.
    pub iban: String,
    /// What stands out compared with the other files.
    pub flags: Vec<String>,
}

impl Entry {
    fn new(path: PathBuf, file: String, verdict: Verdict) -> Self {
        let empty = String::new();
        Self {
            path,
            file,
            verdict,
            seller: empty.clone(),
            seller_id: empty.clone(),
            number: empty.clone(),
            date: empty.clone(),
            currency: empty.clone(),
            amount: None,
            iban: empty,
            flags: Vec::new(),
        }
    }

    /// An error reading the file, before its bytes were there.
    pub fn unreadable(path: PathBuf, file: String, why: String) -> Self {
        Self::new(path, file, Verdict::Unreadable(why))
    }

    /// Who the seller is, for comparing across files: the VAT id or tax number, else the name.
    fn seller_key(&self) -> String {
        let key = if self.seller_id.is_empty() { &self.seller } else { &self.seller_id };
        key.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
    }
}

/// Read one file: the XML itself, or the XML embedded in a PDF.
pub fn entry(path: PathBuf, file: String, bytes: &[u8]) -> Entry {
    let read = crate::guard(|| Document::from_bytes(0, Some(path.clone()), bytes, None).map(|d| d.editor().text()).map_err(|e| e.to_string()));
    let text = match read {
        Ok(Ok(text)) => text,
        // (A PDF with no XML in it is no invoice of ours, and not a damaged file.)
        Ok(Err(why)) if why.contains("no embedded") => return Entry::new(path, file, Verdict::NoInvoice),
        Ok(Err(why)) | Err(why) => return Entry::unreadable(path, file, why),
    };
    if crate::einvoice::detect_einvoice(&text).is_none() {
        return Entry::new(path, file, Verdict::NoInvoice);
    }
    let verdict = match crate::einvoice::einvoice_validate(&text, "", None, FINDINGS) {
        Ok(report) if report.valid() => Verdict::Valid,
        Ok(report) => Verdict::Invalid(report.findings_total),
        Err(why) => Verdict::Unreadable(why),
    };
    let mut out = Entry::new(path, file, verdict);
    if let Ok(Some(invoice)) = crate::einvoice::einvoice_model(&text) {
        let of = |f: &Option<xmlcraft_einvoice::model::Field>| f.as_ref().map(|f| f.text.clone()).unwrap_or_default();
        out.seller = of(&invoice.seller.name);
        out.seller_id = invoice.seller.vat_id.as_ref().or(invoice.seller.tax_registration.as_ref()).map(|f| f.text.clone()).unwrap_or_default();
        out.number = of(&invoice.number);
        out.date = invoice.issue_date.as_ref().map(xmlcraft_einvoice::model::Field::normalized).unwrap_or_default();
        out.currency = of(&invoice.currency);
        out.amount = invoice.totals.payable.as_ref().and_then(|f| f.decimal);
        out.iban = of(&invoice.payment.iban).chars().filter(|c| c.is_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect();
    }
    out
}

/// Read and check `files`, which are below `root`, handing each row to `each`, until `stop` says so. `read` gives the bytes of one
/// file, or why not.
pub fn check(root: &Path, files: &[PathBuf], read: &dyn Fn(&Path) -> Result<Vec<u8>, String>, stop: &AtomicBool, each: &mut dyn FnMut(Entry)) {
    for path in files.iter().take(MAX_FILES) {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let file = path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/");
        each(match read(path) {
            // (A file that trips a bug is one unreadable row, not the end of the check.)
            Ok(bytes) => crate::guard(|| entry(path.clone(), file.clone(), &bytes)).unwrap_or_else(|why| Entry::unreadable(path.clone(), file, why)),
            Err(why) => Entry::unreadable(path.clone(), file, why),
        });
    }
}

/// Note what stands out across the files: one seller's invoice number in more than one file, and one seller with more than one bank
/// account.
pub fn flag(entries: &mut [Entry]) {
    let mut numbers: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    let mut accounts: BTreeMap<String, BTreeMap<String, Vec<usize>>> = BTreeMap::new();
    for (i, e) in entries.iter_mut().enumerate() {
        e.flags.clear();
        let seller = e.seller_key();
        if seller.is_empty() {
            continue;
        }
        if !e.number.is_empty() {
            numbers.entry((seller.clone(), e.number.clone())).or_default().push(i);
        }
        if !e.iban.is_empty() {
            accounts.entry(seller).or_default().entry(e.iban.clone()).or_default().push(i);
        }
    }
    let mut notes: Vec<(usize, String)> = Vec::new();
    for same in numbers.values().filter(|v| v.len() > 1) {
        for &i in same {
            let others: Vec<&str> = same.iter().filter(|&&j| j != i).filter_map(|&j| entries.get(j)).map(|e| e.file.as_str()).take(3).collect();
            notes.push((i, format!("the same number as {}", others.join(", "))));
        }
    }
    for of_seller in accounts.values().filter(|a| a.len() > 1) {
        // The account most invoices name is the usual one; the others stand out. With no majority, all do.
        let most = of_seller.values().map(Vec::len).max().unwrap_or(0);
        let usual: Vec<&String> = of_seller.iter().filter(|(_, v)| v.len() == most).map(|(iban, _)| iban).collect();
        for (iban, files) in of_seller {
            let odd = usual.len() > 1 || usual.first() != Some(&iban);
            if odd {
                notes.extend(files.iter().map(|&i| (i, "another bank account than this seller's other invoices".to_owned())));
            }
        }
    }
    for (i, note) in notes {
        if let Some(e) = entries.get_mut(i) {
            e.flags.push(note);
        }
    }
}

/// A cell of a CSV file. Text a spreadsheet would run as a formula is kept as text by an apostrophe in front.
fn cell(value: &str, separator: char) -> String {
    let guarded = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{value}") } else { value.to_owned() };
    if guarded.contains([separator, '"', '\n', '\r']) { format!("\"{}\"", guarded.replace('"', "\"\"")) } else { guarded }
}

/// The table as CSV (UTF-8 with a byte order mark, CR LF). `german`: `;` between cells and a decimal comma, as a German spreadsheet
/// reads it; else `,` and a decimal point.
pub fn csv(entries: &[Entry], german: bool) -> String {
    let separator = if german { ';' } else { ',' };
    let header = ["File", "Result", "Seller", "Seller ID", "Number", "Date", "Currency", "Amount due", "IBAN", "Notes"];
    let mut out = String::from("\u{feff}");
    out.push_str(&header.join(&separator.to_string()));
    out.push_str("\r\n");
    for e in entries {
        let result = match &e.verdict {
            Verdict::Invalid(findings) => format!("invalid ({findings} findings)"),
            Verdict::Unreadable(why) => format!("unreadable: {why}"),
            other => other.name().to_owned(),
        };
        // An amount is a number, a negative one too: it is not guarded.
        let amount = e.amount.map(|a| {
            let (whole, fraction) = a.digits();
            let sign = if a.is_negative() { "-" } else { "" };
            let point = if german { "," } else { "." };
            if fraction.is_empty() { format!("{sign}{whole}") } else { format!("{sign}{whole}{point}{fraction}") }
        });
        let cells = [
            cell(&e.file, separator),
            cell(&result, separator),
            cell(&e.seller, separator),
            cell(&e.seller_id, separator),
            cell(&e.number, separator),
            cell(&e.date, separator),
            cell(&e.currency, separator),
            amount.map(|a| if a.contains(separator) { format!("\"{a}\"") } else { a }).unwrap_or_default(),
            cell(&e.iban, separator),
            cell(&e.flags.join("; "), separator),
        ];
        out.push_str(&cells.join(&separator.to_string()));
        out.push_str("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CII: &str = include_str!("../../einvoice/tests/fixtures/xrechnung-cii.xml");

    fn read(name: &str, text: &str) -> Entry {
        entry(PathBuf::from(name), name.to_owned(), text.as_bytes())
    }

    #[test]
    fn each_file_is_a_row_of_its_invoices_facts() {
        let row = read("a.xml", CII);
        assert_eq!(row.verdict, Verdict::Valid, "{row:?}");
        assert_eq!((row.seller.as_str(), row.number.as_str(), row.date.as_str()), ("Beispiel Lieferant GmbH", "RE-2026-0001", "2026-11-01"));
        assert_eq!((row.currency.as_str(), row.iban.as_str(), row.seller_id.as_str()), ("EUR", "DE02120300000000202051", "DE123456789"));
        assert_eq!(row.amount, Decimal::parse("119.00"));
        let wrong = read("b.xml", &CII.replace("<ram:GrandTotalAmount>119.00<", "<ram:GrandTotalAmount>118.00<"));
        assert!(matches!(wrong.verdict, Verdict::Invalid(n) if n > 0), "{wrong:?}");
        assert_eq!(read("c.xml", "<library/>").verdict, Verdict::NoInvoice);
        assert!(matches!(entry(PathBuf::from("d.pdf"), "d.pdf".into(), b"junk").verdict, Verdict::Unreadable(_)));
        assert!(is_candidate("R.PDF") && is_candidate("a.b.xml") && !is_candidate("xml") && !is_candidate("a.csv"));
    }

    #[test]
    fn a_folder_is_read_file_by_file_until_it_is_stopped() {
        let root = Path::new("/invoices");
        let files = [root.join("a.xml"), root.join("sub").join("b.xml"), root.join("c.xml")];
        let read = |path: &Path| if path.ends_with("c.xml") { Err("no permission".to_owned()) } else { Ok(CII.as_bytes().to_vec()) };
        let mut rows = Vec::new();
        check(root, &files, &read, &AtomicBool::new(false), &mut |row| rows.push(row));
        let names: Vec<&str> = rows.iter().map(|r| r.file.as_str()).collect();
        assert_eq!(names, ["a.xml", "sub/b.xml", "c.xml"]);
        assert_eq!(rows[2].verdict, Verdict::Unreadable("no permission".to_owned()));
        let mut none = 0;
        check(root, &files, &read, &AtomicBool::new(true), &mut |_| none += 1);
        assert_eq!(none, 0);
    }

    #[test]
    fn a_number_used_twice_and_a_changed_account_stand_out() {
        let other = CII.replace("RE-2026-0001", "RE-2026-0002").replace("DE02120300000000202051", "DE89370400440532013000");
        let third = CII.replace("RE-2026-0001", "RE-2026-0003");
        let mut rows = vec![read("a.xml", CII), read("again.xml", CII), read("b.xml", &other), read("c.xml", &third)];
        flag(&mut rows);
        assert_eq!(rows[0].flags, ["the same number as again.xml"]);
        assert_eq!(rows[1].flags, ["the same number as a.xml"]);
        assert_eq!(rows[2].flags, ["another bank account than this seller's other invoices"]);
        assert!(rows[3].flags.is_empty());
        // Two accounts, one invoice each: neither is the usual one.
        let mut two = vec![read("a.xml", CII), read("b.xml", &other)];
        flag(&mut two);
        assert!(two.iter().all(|r| r.flags.len() == 1), "{two:?}");
    }

    #[test]
    fn the_table_is_csv_a_spreadsheet_does_not_run() {
        let mut row = read("=cmd|x.xml", &CII.replace("Beispiel Lieferant GmbH", "Muster; &quot;Söhne&quot; KG"));
        row.amount = Decimal::parse("-1234.50");
        let german = csv(std::slice::from_ref(&row), true);
        assert!(german.starts_with("\u{feff}File;Result;Seller;"), "{german}");
        let line = german.lines().nth(1).expect("a row");
        assert!(line.starts_with("'=cmd|x.xml;"), "{line}");
        assert!(line.contains(";\"Muster; \"\"Söhne\"\" KG\";") && line.contains(";-1234,50;"), "{line}");
        let english = csv(&[row], false);
        assert!(english.lines().nth(1).is_some_and(|l| l.contains(",-1234.50,")), "{english}");
    }
}
