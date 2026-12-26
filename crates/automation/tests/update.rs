//! `update_check`, through the tool table, with a stand-in for GitHub (nothing goes to the real one).

use std::sync::Arc;

use serde_json::json;
use xmlcraft_automation::{Automation, Content, Network};
use xmlcraft_resolve::{Conditions, FetchError, FetchLimits, FetchOutcome, Fetched, FixedClock};

struct GitHub;

impl xmlcraft_resolve::Fetcher for GitHub {
    fn fetch(&self, url: &str, _: &Conditions, _: &FetchLimits) -> Result<FetchOutcome, FetchError> {
        Ok(FetchOutcome::Fresh(Fetched { body: br#"{"tag_name":"v99.1.2"}"#.to_vec(), final_url: url.to_owned(), etag: None, last_modified: None }))
    }
}

#[test]
fn a_newer_release_is_reported_with_the_page_to_get_it_from() {
    let mut a = Automation::new().with_network(Network::new(Some(Arc::new(GitHub)), None, Arc::new(FixedClock(1_000))));
    let answer = a.call("update_check", &json!({})).expect("runs");
    let Some(Content::Json(answer)) = answer.into_iter().next() else { panic!("JSON") };
    assert_eq!(answer["latest"], "99.1.2");
    assert_eq!(answer["newer"], true);
    assert_eq!(answer["current"], env!("CARGO_PKG_VERSION"));
    assert_eq!(answer["page"], "https://github.com/thorstenhirsch/xmlcraft/releases/latest");
}

#[test]
fn a_session_without_a_network_client_asks_nobody() {
    let error = Automation::new().call("update_check", &json!({})).expect_err("refused");
    assert!(error.to_string().contains("no network client"), "{error}");
}
