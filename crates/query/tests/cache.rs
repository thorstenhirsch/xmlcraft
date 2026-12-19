//! `QueryCache`: an expression compiled once and run on other documents gives what compiling it afresh gives, and the cache stays
//! within its bounds.

use xmlcraft_query::{Options, Prepared, QueryCache};

fn texts(xml: &str, expression: &str, options: &Options, cache: &mut QueryCache) -> Result<Vec<String>, String> {
    let mut prepared = Prepared::new(xml).map_err(|e| e.to_string())?;
    let cached = prepared.evaluate_cached(expression, options, cache).map_err(|e| e.to_string());
    let fresh = prepared.evaluate(expression, options).map_err(|e| e.to_string());
    let items = |r: Result<xmlcraft_query::Evaluated, String>| r.map(|e| e.items.into_iter().map(|i| i.text).collect::<Vec<_>>());
    let (cached, fresh) = (items(cached), items(fresh));
    assert_eq!(cached, fresh, "{expression} on {xml}");
    cached
}

#[test]
fn a_compiled_expression_is_used_again_on_other_documents_with_the_same_results() {
    let options = Options::default();
    let mut cache = QueryCache::new(16, 1 << 20);
    let expression = "count(//b) , string(/a/@x)";
    assert_eq!(texts("<a x='1'><b/></a>", expression, &options, &mut cache).unwrap(), ["1", "\"1\""]);
    assert_eq!(texts("<a x='z'><b/><b/><b/></a>", expression, &options, &mut cache).unwrap(), ["3", "\"z\""]);
    assert_eq!(cache.stats(), (1, 1), "the second document found the program");
    // Another expression is another program; a compile error is kept and given again.
    assert!(texts("<a/>", "count(//c)", &options, &mut cache).is_ok());
    assert!(texts("<a/>", "1 +", &options, &mut cache).is_err());
    assert!(texts("<a/>", "1 +", &options, &mut cache).is_err());
    assert_eq!((cache.stats(), cache.size().0), ((2, 3), 3));
    // The namespaces are part of what was compiled: the same text with another binding is compiled again.
    let ns = |uri: &str| Options { namespaces: vec![("p".to_owned(), uri.to_owned())], ..Options::default() };
    let doc = "<a xmlns:p='urn:1' xmlns:q='urn:2'><p:b/><q:b/><q:b/></a>";
    assert_eq!(texts(doc, "count(//p:b)", &ns("urn:1"), &mut cache).unwrap(), ["1"]);
    assert_eq!(texts(doc, "count(//p:b)", &ns("urn:2"), &mut cache).unwrap(), ["2"]);
}

#[test]
fn the_cache_stays_within_its_bounds() {
    let options = Options::default();
    let mut cache = QueryCache::new(3, 40);
    for n in 0..10 {
        assert_eq!(texts("<a/>", &format!("{n} + 1"), &options, &mut cache).unwrap(), [(n + 1).to_string()]);
        let (entries, bytes) = cache.size();
        assert!(entries <= 3 && bytes <= 40, "{entries} entries, {bytes} bytes");
    }
    // An expression longer than the whole budget is compiled and run, and not kept.
    let long = format!("string-length('{}')", "x".repeat(100));
    assert_eq!(texts("<a/>", &long, &options, &mut cache).unwrap(), ["100"]);
    assert!(cache.size().1 <= 40);
    let mut none = QueryCache::new(0, 0);
    assert_eq!(texts("<a/>", "1", &options, &mut none).unwrap(), ["1"]);
    assert_eq!(none.size(), (0, 0));
}
