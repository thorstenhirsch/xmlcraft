//! What went wrong, in one line that says what to do about it.

use std::fmt;
use std::time::Duration;

use serde_json::Value;

use crate::provider::Provider;

/// The longest message of a provider that is shown.
const MAX_MESSAGE: usize = 300;
/// The longest a provider may ask us to wait before the request is given up instead.
const MAX_WAIT: Duration = Duration::from_secs(20);
/// The most times a request is sent.
pub const MAX_ATTEMPTS: u32 = 3;

/// A provider's refusal of a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    pub provider: Provider,
    /// Whether the request carried a key.
    pub with_key: bool,
    pub status: u16,
    /// The provider's own name for the error, if it gave one.
    pub kind: String,
    pub message: String,
    pub retry_after: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AiError {
    /// Something in the preferences or the environment is missing or wrong.
    Setup(String),
    /// The provider answered with an error.
    Api(ApiError),
    /// The provider could not be reached, or the answer broke off.
    Network(String),
    /// The model declined to answer.
    Refused(String),
    /// The answer reached the output limit before there was any.
    Truncated,
    /// Nothing came back.
    Empty(String),
    /// An answer came that is not what was asked for.
    Unusable(String),
    /// The person stopped it.
    Stopped,
}

impl ApiError {
    /// The account has no credit or quota left: asking again does not help.
    fn used_up(&self) -> bool {
        let said = format!("{} {}", self.kind, self.message).to_ascii_lowercase();
        self.status == 402
            || (matches!(self.status, 403 | 429)
                && ["insufficient_quota", "billing", "credit", "quota exceeded", "exceeded your current quota", "usage limit"]
                    .iter()
                    .any(|sign| said.contains(sign)))
    }

    /// What a person can do about it.
    fn hint(&self) -> Option<String> {
        let said = format!("{} {}", self.kind, self.message).to_ascii_lowercase();
        if self.used_up() {
            return Some("the account's credit or quota is used up".to_owned());
        }
        if said.contains("context") && (said.contains("length") || said.contains("window")) || self.status == 413 {
            return Some("the text is too large for this model; choose one that reads more, or ask about a part".to_owned());
        }
        match self.status {
            401 | 403 if self.with_key => Some(format!("check the key in Preferences → AI or in {}", self.provider.key_variable())),
            401 | 403 => Some(format!("this needs a key: enter one in Preferences → AI or set {}", self.provider.key_variable())),
            404 => Some("check the model name (Preferences → AI lists them)".to_owned()),
            429 if self.provider == Provider::Kilo && !self.with_key => {
                Some("the free gateway allows about 200 requests an hour from one address; wait, or add a key of your own".to_owned())
            }
            429 => Some(match self.retry_after {
                Some(wait) => format!("too many requests; try again in {} s", wait.as_secs().max(1)),
                None => "too many requests; wait a moment and try again".to_owned(),
            }),
            500.. => Some("the provider has trouble; try again".to_owned()),
            _ => None,
        }
    }
}

impl fmt::Display for AiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AiError::Setup(message) => f.write_str(message),
            AiError::Api(error) => {
                write!(f, "{}: {}", error.provider.label(), error.status)?;
                if !error.kind.is_empty() {
                    write!(f, " {}", error.kind)?;
                }
                if !error.message.is_empty() {
                    write!(f, ": {}", error.message)?;
                }
                match error.hint() {
                    Some(hint) => write!(f, " ({hint})"),
                    None => Ok(()),
                }
            }
            AiError::Network(message) => f.write_str(message),
            AiError::Refused(why) if why.is_empty() => f.write_str("the model declined to answer"),
            AiError::Refused(why) => write!(f, "the model declined to answer: {why}"),
            AiError::Truncated => {
                f.write_str("the answer reached the output limit before it was complete; ask about a smaller part, or raise the limit")
            }
            AiError::Empty(why) if why.is_empty() => f.write_str("the provider sent no answer"),
            AiError::Empty(why) => write!(f, "the provider sent no answer ({why})"),
            AiError::Unusable(why) => write!(f, "the answer could not be used: {why}"),
            AiError::Stopped => f.write_str("stopped"),
        }
    }
}

impl std::error::Error for AiError {}

/// How long to wait before sending the request again after `error`, the `attempt`th time it failed (from 1). `None`: do not.
pub fn wait_before_retry(error: &AiError, attempt: u32) -> Option<Duration> {
    if attempt >= MAX_ATTEMPTS {
        return None;
    }
    let step = Duration::from_secs(u64::from(attempt));
    match error {
        AiError::Network(_) => Some(step),
        AiError::Api(api) if matches!(api.status, 408 | 429 | 500..) && !api.used_up() => {
            let asked = api.retry_after.unwrap_or_default();
            (asked <= MAX_WAIT).then(|| asked.max(step))
        }
        _ => None,
    }
}

/// One line of a provider's words: no line breaks or control characters, cut short.
pub(crate) fn one_line(text: &str) -> String {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty());
    let mut out = String::new();
    for word in words {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.chars().count() > MAX_MESSAGE {
            return out.chars().take(MAX_MESSAGE).chain(['…']).collect();
        }
    }
    out
}

/// The kind and the message of an error body. Providers differ: `{"error":{…}}`, `{"error":"…"}`, `{"message":"…"}`, a list of one
/// of these, or a page of HTML.
pub(crate) fn read_error_body(body: &[u8]) -> (String, String) {
    let text = String::from_utf8_lossy(body);
    let parsed: Option<Value> = serde_json::from_str(text.trim()).ok();
    let parsed = parsed.map(|value| match value {
        Value::Array(mut list) if !list.is_empty() => list.swap_remove(0),
        other => other,
    });
    let Some(value) = parsed else {
        // A page says nothing a person can use; a line of text does.
        let plain = text.trim();
        return (String::new(), if plain.starts_with('<') { String::new() } else { one_line(plain) });
    };
    let word = |v: &Value| v.as_str().map(one_line).filter(|s| !s.is_empty());
    let error = &value["error"];
    let message = word(&error["message"]).or_else(|| word(error)).or_else(|| word(&value["message"])).unwrap_or_default();
    let kind = ["code", "type", "status"].iter().find_map(|key| word(&error[*key])).unwrap_or_default();
    (kind, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn api(status: u16, kind: &str, message: &str, with_key: bool, provider: Provider) -> AiError {
        AiError::Api(ApiError { provider, with_key, status, kind: kind.to_owned(), message: message.to_owned(), retry_after: None })
    }

    #[test]
    fn an_error_says_who_what_and_what_to_do() {
        let said = api(401, "invalid_api_key", "Incorrect API key", true, Provider::OpenAi).to_string();
        assert_eq!(said, "OpenAI: 401 invalid_api_key: Incorrect API key (check the key in Preferences → AI or in OPENAI_API_KEY)");
        assert!(api(429, "", "slow down", false, Provider::Kilo).to_string().contains("200 requests an hour"));
        assert!(api(400, "", "maximum context length exceeded", true, Provider::Mistral).to_string().contains("too large"));
        assert!(api(429, "insufficient_quota", "", true, Provider::OpenAi).to_string().contains("used up"));
    }

    #[test]
    fn only_what_can_pass_is_sent_again_and_not_for_ever() {
        let busy = api(529, "overloaded_error", "", true, Provider::Anthropic);
        assert_eq!(wait_before_retry(&busy, 1), Some(Duration::from_secs(1)));
        assert_eq!(wait_before_retry(&busy, 2), Some(Duration::from_secs(2)));
        assert_eq!(wait_before_retry(&busy, 3), None);
        assert_eq!(wait_before_retry(&AiError::Network("reset".into()), 1), Some(Duration::from_secs(1)));
        for hopeless in [
            api(401, "", "", true, Provider::OpenAi),
            api(400, "", "", true, Provider::OpenAi),
            api(429, "insufficient_quota", "", true, Provider::OpenAi),
            AiError::Refused(String::new()),
            AiError::Stopped,
        ] {
            assert_eq!(wait_before_retry(&hopeless, 1), None, "{hopeless:?}");
        }
        let asked = |seconds| {
            AiError::Api(ApiError {
                provider: Provider::Xai,
                with_key: true,
                status: 429,
                kind: String::new(),
                message: String::new(),
                retry_after: Some(Duration::from_secs(seconds)),
            })
        };
        assert_eq!(wait_before_retry(&asked(7), 1), Some(Duration::from_secs(7)));
        assert_eq!(wait_before_retry(&asked(3600), 1), None);
    }

    #[test]
    fn error_bodies_of_every_shape_are_read() {
        assert_eq!(read_error_body(br#"{"error":{"message":"no such model","type":"not_found"}}"#), ("not_found".into(), "no such model".into()));
        assert_eq!(read_error_body(br#"[{"error":{"message":"bad","status":"INVALID"}}]"#), ("INVALID".into(), "bad".into()));
        assert_eq!(read_error_body(br#"{"error":"go away"}"#).1, "go away");
        assert_eq!(read_error_body(br#"{"message":"limit"}"#).1, "limit");
        assert_eq!(read_error_body(b"<html><body>502</body></html>"), (String::new(), String::new()));
        assert_eq!(read_error_body(b"upstream\r\nfailed\x07").1, "upstream failed");
        assert!(read_error_body(&[b'x'; 5000]).1.chars().count() <= MAX_MESSAGE + 1);
        assert_eq!(read_error_body(b""), (String::new(), String::new()));
    }
}
