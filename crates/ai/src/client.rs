//! Asking: sending a request through a [`Transport`], reading the answer, and trying again where that can help.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;

use crate::config::Config;
use crate::error::{AiError, ApiError, one_line, read_error_body, wait_before_retry};
use crate::prompt::Prompt;
use crate::provider::{Provider, Wire};
use crate::request::{self, HttpRequest};
use crate::stream::{Decoder, Progress, Reply};

/// The longest list of models and the longest error body taken.
const MAX_LIST_BYTES: usize = 8 * 1024 * 1024;
const MAX_ERROR_BYTES: usize = 64 * 1024;

/// What came back besides the body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub status: u16,
    /// The `Retry-After` header.
    pub retry_after: Option<String>,
}

/// What sends the requests. The native one is in `xmlcraft-platform`; tests have their own.
pub trait Transport {
    /// Sends `request` and hands each piece of the answer's body to `body` with the status, as it arrives, until `body` returns
    /// `false`. An error is a connection that failed, in words.
    fn send(&self, request: &HttpRequest, body: &mut dyn FnMut(u16, &[u8]) -> bool) -> Result<Head, String>;

    /// Waits `time` before a request is sent again.
    fn pause(&self, time: Duration);
}

/// How one sending of a request ended.
struct Attempt {
    error: AiError,
    /// Whether any of the answer was shown: then it is not sent again.
    shown: bool,
}

fn api_error(config: &Config, status: u16, kind: String, message: String, retry_after: Option<Duration>) -> ApiError {
    // A provider may repeat the key in its complaint.
    let hide = |text: String| match &config.key {
        Some(key) if key.expose().len() >= 8 => text.replace(key.expose(), "***"),
        _ => text,
    };
    ApiError { provider: config.provider, with_key: config.key.is_some(), status, kind: hide(kind), message: hide(message), retry_after }
}

fn failed_head(config: &Config, head: &Head, body: &[u8]) -> AiError {
    if (300..400).contains(&head.status) {
        return AiError::Network(format!("{} answered with a redirect ({}), which is not followed", config.provider.label(), head.status));
    }
    let (kind, message) = read_error_body(body);
    let wait = head.retry_after.as_deref().and_then(|s| s.trim().parse().ok()).map(Duration::from_secs);
    AiError::Api(api_error(config, head.status, kind, message, wait))
}

fn network(config: &Config, message: &str) -> AiError {
    let message = one_line(message);
    let message = match &config.key {
        Some(key) if key.expose().len() >= 8 => message.replace(key.expose(), "***"),
        _ => message,
    };
    AiError::Network(format!("{}: {message}", config.provider.label()))
}

fn attempt(
    transport: &dyn Transport,
    config: &Config,
    request: &HttpRequest,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(Progress<'_>),
) -> Result<Reply, Attempt> {
    let mut decoder = Decoder::new(config.provider.wire());
    let mut refused = Vec::new();
    let mut broken = None;
    let mut shown = false;
    let sent = transport.send(request, &mut |status, chunk| {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        if status >= 300 {
            let room = MAX_ERROR_BYTES.saturating_sub(refused.len());
            refused.extend_from_slice(chunk.get(..chunk.len().min(room)).unwrap_or_default());
            return room > chunk.len();
        }
        let mut watch = |p: Progress<'_>| {
            shown |= matches!(p, Progress::Text(_));
            progress(p);
        };
        match decoder.feed(chunk, &mut watch) {
            Ok(()) => true,
            Err(error) => {
                broken = Some(error);
                false
            }
        }
    });
    let error = if stop.load(Ordering::Relaxed) {
        AiError::Stopped
    } else if let Some(error) = broken {
        error
    } else {
        match sent {
            Err(message) => network(config, &message),
            Ok(head) if head.status >= 300 => failed_head(config, &head, &refused),
            Ok(head) => {
                let status = head.status;
                return decoder
                    .finish(progress, &|kind, message| api_error(config, status, kind, message, None))
                    .map_err(|error| Attempt { error, shown });
            }
        }
    };
    Err(Attempt { error, shown })
}

/// Asks `prompt` and returns the answer. `progress` is told as it arrives; setting `stop` ends it.
pub fn complete(
    transport: &dyn Transport,
    config: &Config,
    prompt: &Prompt,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(Progress<'_>),
) -> Result<Reply, AiError> {
    let request = request::completion(config, prompt);
    let mut tries = 1;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(AiError::Stopped);
        }
        match attempt(transport, config, &request, stop, progress) {
            Ok(reply) => return Ok(reply),
            Err(Attempt { error, shown }) => match wait_before_retry(&error, tries).filter(|_| !shown) {
                Some(wait) => {
                    transport.pause(wait);
                    tries += 1;
                }
                None => return Err(error),
            },
        }
    }
}

/// The names of the models the provider offers, sorted. Without a key, the free gateway offers only its free ones.
pub fn list_models(transport: &dyn Transport, config: &Config) -> Result<Vec<String>, AiError> {
    let request = request::models(config);
    let mut body = Vec::new();
    let mut too_large = false;
    let head = transport
        .send(&request, &mut |_, chunk| {
            too_large = body.len().saturating_add(chunk.len()) > MAX_LIST_BYTES;
            if !too_large {
                body.extend_from_slice(chunk);
            }
            !too_large
        })
        .map_err(|message| network(config, &message))?;
    if head.status >= 300 {
        return Err(failed_head(config, &head, &body));
    }
    let list: Value = serde_json::from_slice(&body).map_err(|_| AiError::Unusable("that is not a list of models".to_owned()))?;
    let mut names: Vec<String> = match config.provider.wire() {
        Wire::Gemini => list["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["supportedGenerationMethods"].as_array().is_none_or(|ways| ways.iter().any(|w| w == "generateContent")))
            .filter_map(|m| m["name"].as_str())
            .map(|name| name.trim_start_matches("models/").to_owned())
            .collect(),
        _ => list["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str()).map(str::to_owned).collect(),
    };
    if config.provider == Provider::Kilo && config.key.is_none() {
        names.retain(|name| name.ends_with(":free") || name.ends_with("/free"));
    }
    names.sort();
    names.dedup();
    if names.is_empty() { Err(AiError::Empty("no models were listed".to_owned())) } else { Ok(names) }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::config::{Choice, Secret, resolve};

    /// Answers each request in turn with the next of `answers`.
    struct Script {
        answers: RefCell<Vec<Result<(u16, &'static str), &'static str>>>,
        asked: RefCell<Vec<HttpRequest>>,
        pauses: RefCell<Vec<Duration>>,
    }

    impl Script {
        fn new(answers: &[Result<(u16, &'static str), &'static str>]) -> Self {
            let mut answers = answers.to_vec();
            answers.reverse();
            Self { answers: RefCell::new(answers), asked: RefCell::new(Vec::new()), pauses: RefCell::new(Vec::new()) }
        }
    }

    impl Transport for Script {
        fn send(&self, request: &HttpRequest, body: &mut dyn FnMut(u16, &[u8]) -> bool) -> Result<Head, String> {
            self.asked.borrow_mut().push(request.clone());
            let (status, text) = self.answers.borrow_mut().pop().expect("an answer for each request")?;
            for piece in text.as_bytes().chunks(9) {
                if !body(status, piece) {
                    break;
                }
            }
            Ok(Head { status, retry_after: None })
        }

        fn pause(&self, time: Duration) {
            self.pauses.borrow_mut().push(time);
        }
    }

    const ANSWER: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"yes\"},\"finish_reason\":\"stop\"}]}\n\n";
    const BUSY: &str = "{\"error\":{\"message\":\"busy\"}}";

    fn config(key: Option<&str>) -> Config {
        resolve(&Choice::default(), &|_| None, &|p| key.filter(|_| p == Provider::OpenAi).and_then(Secret::new)).unwrap()
    }

    fn ask(script: &Script, config: &Config) -> (Result<Reply, AiError>, String) {
        let mut shown = String::new();
        let reply = complete(script, config, &Prompt::new("s", "q"), &AtomicBool::new(false), &mut |p| {
            if let Progress::Text(t) = p {
                shown.push_str(t);
            }
        });
        (reply, shown)
    }

    #[test]
    fn a_busy_provider_is_asked_again_and_then_answers() {
        let script = Script::new(&[Ok((529, BUSY)), Err("connection reset"), Ok((200, ANSWER))]);
        let (reply, shown) = ask(&script, &config(None));
        assert_eq!((reply.unwrap().text.as_str(), shown.as_str()), ("yes", "yes"));
        assert_eq!(script.pauses.borrow().as_slice(), [Duration::from_secs(1), Duration::from_secs(2)]);
        let asked = script.asked.borrow();
        assert!(asked.len() == 3 && asked.windows(2).all(|w| w[0] == w[1]), "the same request each time");
    }

    #[test]
    fn a_hopeless_request_is_sent_once() {
        let script = Script::new(&[Ok((401, "{\"error\":{\"message\":\"Incorrect key sk-abcdefgh123\"}}"))]);
        let said = ask(&script, &config(Some("sk-abcdefgh123"))).0.unwrap_err().to_string();
        assert!(said.contains("401") && said.contains("***") && !said.contains("abcdefgh"), "{said}");
        assert_eq!(script.asked.borrow().len(), 1);
    }

    #[test]
    fn an_answer_already_shown_is_not_asked_for_again() {
        // The stream breaks off after its first words.
        let script = Script::new(&[Ok((200, "data: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n"))]);
        let (reply, shown) = ask(&script, &config(None));
        assert!(matches!(reply, Err(AiError::Network(_))));
        assert_eq!((shown.as_str(), script.asked.borrow().len()), ("half", 1));
    }

    #[test]
    fn stopping_ends_it() {
        let script = Script::new(&[Ok((200, ANSWER))]);
        let stop = AtomicBool::new(false);
        let reply = complete(&script, &config(None), &Prompt::new("s", "q"), &stop, &mut |_| stop.store(true, Ordering::Relaxed));
        assert_eq!(reply, Err(AiError::Stopped));
        let reply = complete(&Script::new(&[]), &config(None), &Prompt::new("s", "q"), &stop, &mut |_| {});
        assert_eq!(reply, Err(AiError::Stopped), "nothing is sent once stopped");
    }

    #[test]
    fn the_free_gateway_lists_only_what_answers_without_a_key() {
        let list = "{\"data\":[{\"id\":\"b/paid\"},{\"id\":\"a/x:free\"},{\"id\":\"kilo-auto/free\"},{\"id\":\"a/x:free\"}]}";
        let script = Script::new(&[Ok((200, list))]);
        assert_eq!(list_models(&script, &config(None)).unwrap(), ["a/x:free", "kilo-auto/free"]);
        let script = Script::new(&[Ok((200, list))]);
        assert_eq!(list_models(&script, &config(Some("sk-abcdefgh"))).unwrap(), ["a/x:free", "b/paid", "kilo-auto/free"]);
        assert!(matches!(list_models(&Script::new(&[Ok((200, "<html>"))]), &config(None)), Err(AiError::Unusable(_))));
        assert!(matches!(list_models(&Script::new(&[Ok((403, BUSY))]), &config(None)), Err(AiError::Api(_))));
    }
}
