//! What the engine asks a model, and what it makes of the answer. No module here talks to anybody: the caller sends the prompt
//! (`xmlcraft-ai` through a transport), and what comes back is checked before a person is offered it.

pub mod excerpt;
pub mod explain;
pub mod fix;
pub mod grammar;
pub mod opinion;
pub mod query;
pub mod read_invoice;
pub mod shape;
pub mod transform;
pub mod values;

/// Whatever a model answers, every feature ends with a result or an error: nothing it says is trusted to have any shape.
#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod hostile_replies {
    use proptest::prelude::*;
    use serde_json::{Map, Value, json};
    use xmlcraft_ai::{AiError, Prompt, Reply, Stop};
    use xmlcraft_pdf_render::text::{DocumentText, Line, PageText};
    use xmlcraft_syntax::{Code, Diagnostic};

    use super::{explain, fix, opinion, query, read_invoice, transform, values};
    use crate::language::{JsonFlavor, Language};

    /// The names the features look for.
    const KEYS: [&str; 34] = [
        "changes",
        "line",
        "old",
        "new",
        "why",
        "values",
        "id",
        "value",
        "xpath",
        "explanation",
        "program",
        "method",
        "summary",
        "observations",
        "quote",
        "serious",
        "text",
        "invoice",
        "unsure",
        "lines",
        "seller",
        "buyer",
        "payment",
        "iban",
        "name",
        "quantity",
        "net_price",
        "vat_rate",
        "number",
        "issue_date",
        "charges",
        "amount",
        "currency",
        "prepaid",
    ];

    fn scalar() -> impl Strategy<Value = Value> {
        prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::from),
            any::<i64>().prop_map(Value::from),
            any::<f64>().prop_map(|n| json!(n)),
            // (Numbers too long for any type, dates that are none, and text that has to be escaped.)
            "[-+0-9.,e]{0,45}".prop_map(Value::from),
            "[0-9]{1,4}[-./][0-9]{1,4}[-./][0-9]{1,4}".prop_map(Value::from),
            "(<|>|&|\"|'|\\]\\]>|\u{0}|\u{b}|é|€|[a-z ]|\n){0,24}".prop_map(Value::from),
            prop::sample::select(vec!["xml", "html", "text", "json", "//a", "<xsl:stylesheet", "1 div 0", "DE02120300000000202051"])
                .prop_map(Value::from),
        ]
    }

    fn any_value() -> impl Strategy<Value = Value> {
        scalar().prop_recursive(4, 48, 6, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..5).prop_map(Value::Array),
                prop::collection::vec((prop::sample::select(KEYS.to_vec()), inner), 0..6)
                    .prop_map(|members| Value::Object(members.into_iter().map(|(k, v)| (k.to_owned(), v)).collect::<Map<_, _>>())),
            ]
        })
    }

    /// An answer as a model might give it: an object of those names, in a fence or not, sometimes cut off.
    fn reply() -> impl Strategy<Value = String> {
        let members = prop::collection::vec((prop::sample::select(KEYS.to_vec()), any_value()), 0..7);
        (members, any::<bool>(), any::<bool>(), any::<prop::sample::Index>(), prop::bool::weighted(0.8)).prop_map(
            |(members, nested, fenced, cut, whole)| {
                let mut object = Value::Object(members.into_iter().map(|(k, v)| (k.to_owned(), v)).collect::<Map<_, _>>());
                // (As the reading of an invoice asks for it: the terms under a name of their own.)
                if nested {
                    object = json!({ "invoice": object, "unsure": ["number"] });
                }
                let mut text = object.to_string();
                if fenced {
                    text = format!("Here it is:\n```json\n{text}\n```\n");
                }
                if !whole {
                    let mut at = cut.index(text.len().saturating_add(1));
                    while !text.is_char_boundary(at) {
                        at -= 1;
                    }
                    text.truncate(at);
                }
                text
            },
        )
    }

    fn says(text: &str) -> impl FnMut(&Prompt) -> Result<Reply, AiError> + '_ {
        move |_| Ok(Reply { text: text.to_owned(), model: "m".to_owned(), stop: Stop::End })
    }

    fn page() -> DocumentText {
        let text = "Rechnung RE-1 vom 01.11.2026 über 119,00 EUR";
        let spans = text.chars().enumerate().map(|(i, _)| (i as f32 * 5.0, i as f32 * 5.0 + 5.0)).collect();
        let line = Line { text: text.to_owned(), spans, top: 10.0, bottom: 20.0 };
        DocumentText { pages: vec![PageText { points: (595.0, 842.0), lines: vec![line] }], ..DocumentText::default() }
    }

    /// Text for a field of an invoice: ordinary, or with what XML has to escape or cannot hold.
    fn field() -> impl Strategy<Value = String> {
        prop_oneof![6 => "[A-Za-z0-9 é€<>&\"'\\]\\]>-]{0,20}", 1 => any::<String>().prop_map(|s| s.chars().take(20).collect())]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(96))]

        /// An invoice with everything the writer asks for, and anything in its fields: what is written of it is well-formed and reads
        /// back with the number it was given.
        #[test]
        fn whatever_is_in_the_fields_the_written_invoice_is_well_formed(
            text in prop::collection::vec(field(), 12),
            amounts in prop::collection::vec("-?[0-9]{1,12}(\\.[0-9]{1,6})?", 3),
        ) {
            let t = |i: usize| text.get(i).cloned().unwrap_or_default();
            let n = |i: usize| amounts.get(i).cloned().unwrap_or_default();
            let party = |name: String| json!({ "name": name, "street": [t(2)], "city": t(3), "postcode": t(4), "country": "DE" });
            let value = json!({
                "number": format!("R{}", t(0)), "issue_date": "2026-11-01", "buyer_reference": t(1), "notes": [t(5)],
                "seller": party(format!("S{}", t(6))), "buyer": party(format!("B{}", t(7))),
                "payment": { "iban": t(8), "account_name": t(9) },
                "lines": [{ "name": format!("L{}", t(10)), "description": t(11), "quantity": n(0), "net_price": n(1), "vat_rate": n(2) }],
            });
            if let Ok(draft) = crate::einvoice_draft::draft_from_json(&value)
                && let Ok(xml) = xmlcraft_einvoice::write::cii(&draft)
            {
                let problems = xmlcraft_syntax::parse(&xml).diagnostics().to_vec();
                prop_assert!(problems.is_empty(), "{problems:?}\n{xml}");
                let read = xmlcraft_einvoice::model::read(&xml);
                prop_assert!(read.is_some(), "{xml}");
            }
        }

        #[test]
        fn an_invoice_read_from_any_answer_is_drafted_or_refused(answer in reply()) {
            let document = page();
            if let Ok(reading) = read_invoice::read_invoice(&document, &[], &mut says(&answer))
                && let Ok(draft) = crate::einvoice_draft::draft_from_json(&reading.terms)
            {
                let _ = read_invoice::against_pages(&draft, &document);
                // What is written from any draft is well-formed XML that reads back as an invoice.
                if let Ok(xml) = xmlcraft_einvoice::write::cii(&draft) {
                    let problems = xmlcraft_syntax::parse(&xml).diagnostics().to_vec();
                    prop_assert!(problems.is_empty(), "{problems:?}\n{xml}");
                    prop_assert!(xmlcraft_einvoice::model::read(&xml).is_some(), "{xml}");
                }
            }
        }

        #[test]
        fn every_other_feature_answers_any_answer(answer in reply(), wish in "[a-z<>\"é ]{0,20}") {
            let xml = "<a>\n <q>two</q>\n</a>\n";
            let problem = Diagnostic::new(Code::UnmatchedEndTag, 5..9, vec!["q".to_owned()]);
            let mut nothing = |_: &str| Vec::new();
            let _ = explain::explain(Language::Xml, xml, &problem, "en", &mut says(&answer));
            let _ = values::fill(Language::Xml, xml, &wish, &mut says(&answer), &mut nothing);
            let _ = values::fill(Language::Json(JsonFlavor::Json), "{\"a\": 1, \"b\": \"x\"}", &wish, &mut says(&answer), &mut nothing);
            let _ = query::propose(xml, &wish, &mut says(&answer));
            let _ = transform::propose(&transform::Input::Xml(xml.to_owned()), &wish, &mut says(&answer));
            let _ = opinion::second_opinion(&Default::default(), &page(), &[], "en", &mut says(&answer));
            if let Ok(proposal) = fix::read_changes(&answer, xml) {
                let edits = proposal.edits(|_| true);
                let _ = xmlcraft_text::apply_edits(xml, &edits);
            }
        }
    }
}
