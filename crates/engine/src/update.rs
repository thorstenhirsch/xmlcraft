//! Whether a newer XmlCraft has been released. The project's releases on GitHub are asked, and only when a person asks for it
//! (AGENTS.md §4): nothing is sent but the request itself, and nothing is downloaded or installed.

use serde_json::Value;
use xmlcraft_resolve::{Conditions, FetchError, FetchLimits, FetchOutcome, Fetcher};

/// Where the newest release is asked for.
pub const LATEST_RELEASE_API: &str = "https://api.github.com/repos/thorstenhirsch/xmlcraft/releases/latest";
/// The page a person gets the newest release from. It is a fixed address: what the server answers never decides where someone is sent.
pub const RELEASES_PAGE: &str = "https://github.com/thorstenhirsch/xmlcraft/releases/latest";

/// The most bytes of an answer that are read.
const MAX_ANSWER_BYTES: usize = 1024 * 1024;

/// What the newest release is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    /// Its version, such as `1.2.3`.
    pub latest: String,
    /// Whether it is newer than the version that asked.
    pub newer: bool,
}

/// Ask what the newest release is and compare it with `current`. The error says in words what went wrong.
pub fn check(client: &dyn Fetcher, current: &str) -> Result<Update, String> {
    let limits = FetchLimits { max_bytes: MAX_ANSWER_BYTES };
    let answer = client.fetch(LATEST_RELEASE_API, &Conditions::default(), &limits).map_err(|error| match error {
        FetchError::Status(403 | 429) => "GitHub answers only so many questions an hour from one address: try again later".to_owned(),
        FetchError::Status(404) => "there is no release to compare with".to_owned(),
        other => format!("GitHub could not be asked: {other}"),
    })?;
    match answer {
        FetchOutcome::Fresh(fetched) => compare(&fetched.body, current),
        FetchOutcome::NotModified => Err("GitHub sent no answer".to_owned()),
    }
}

/// The update `answer` (what the API says of the newest release) means for `current`.
fn compare(answer: &[u8], current: &str) -> Result<Update, String> {
    let unreadable = || "GitHub's answer is not one this version understands".to_owned();
    let value: Value = serde_json::from_slice(answer).map_err(|_| unreadable())?;
    let tag = value.get("tag_name").and_then(Value::as_str).ok_or_else(unreadable)?;
    let (latest, latest_early) = version(tag).ok_or_else(unreadable)?;
    let (ours, ours_early) = version(current).ok_or_else(|| format!("{current} is not a version"))?;
    let [major, minor, patch] = latest;
    // A release is newer than the pre-releases of the same number.
    Ok(Update { latest: format!("{major}.{minor}.{patch}"), newer: latest > ours || (latest == ours && ours_early && !latest_early) })
}

/// The three numbers of `1.2.3` (a leading `v` is allowed) and whether a `-` marks it as a pre-release.
fn version(text: &str) -> Option<([u64; 3], bool)> {
    let text = text.trim();
    let text = text.strip_prefix('v').unwrap_or(text);
    let (numbers, suffix) = text.split_at(text.find(['-', '+']).unwrap_or(text.len()));
    let mut parts = numbers.split('.').map(|part| part.parse::<u64>().ok());
    let numbers = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then(|| (numbers, suffix.starts_with('-')))
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use std::sync::Mutex;

    use xmlcraft_resolve::Fetched;

    use super::*;

    struct Answers(Mutex<Vec<String>>, Result<&'static str, FetchError>);

    impl Fetcher for Answers {
        fn fetch(&self, url: &str, _: &Conditions, _: &FetchLimits) -> Result<FetchOutcome, FetchError> {
            self.0.lock().expect("lock").push(url.to_owned());
            let body = self.1.clone()?.as_bytes().to_vec();
            Ok(FetchOutcome::Fresh(Fetched { body, final_url: url.to_owned(), etag: None, last_modified: None }))
        }
    }

    fn asked(answer: Result<&'static str, FetchError>, current: &str) -> Result<Update, String> {
        let client = Answers(Mutex::new(Vec::new()), answer);
        let found = check(&client, current);
        assert_eq!(*client.0.lock().expect("lock"), [LATEST_RELEASE_API], "one question, and only this one");
        found
    }

    #[test]
    fn a_newer_release_is_told_from_this_one_and_from_an_older_one() {
        let answer = r#"{"tag_name":"v0.10.0","html_url":"https://example.com/elsewhere"}"#;
        assert_eq!(asked(Ok(answer), "0.9.3"), Ok(Update { latest: "0.10.0".into(), newer: true }));
        assert_eq!(asked(Ok(answer), "0.10.0"), Ok(Update { latest: "0.10.0".into(), newer: false }));
        assert_eq!(asked(Ok(answer), "1.0.0"), Ok(Update { latest: "0.10.0".into(), newer: false }));
        assert_eq!(asked(Ok(answer), "0.10.0-dev"), Ok(Update { latest: "0.10.0".into(), newer: true }));
    }

    #[test]
    fn what_cannot_be_asked_or_understood_says_so() {
        for (answer, part) in [
            (Err(FetchError::Status(403)), "try again later"),
            (Err(FetchError::Status(429)), "try again later"),
            (Err(FetchError::Status(404)), "no release"),
            (Err(FetchError::Status(500)), "answered 500"),
            (Err(FetchError::Network("no route".into())), "could not be asked: no route"),
            (Err(FetchError::TooLarge), "larger than the limit"),
            (Ok("<html>"), "not one this version understands"),
            (Ok("{}"), "not one this version understands"),
            (Ok(r#"{"tag_name":7}"#), "not one this version understands"),
            (Ok(r#"{"tag_name":"v1.2"}"#), "not one this version understands"),
            (Ok(r#"{"tag_name":"v1.2.3.4"}"#), "not one this version understands"),
            (Ok(r#"{"tag_name":"v99999999999999999999.0.0"}"#), "not one this version understands"),
        ] {
            let why = asked(answer.clone(), "0.6.0").expect_err("an error");
            assert!(why.contains(part), "{answer:?}: {why}");
        }
    }
}
