//! What is sent: one HTTP request for each of the three ways the providers are spoken to.

use std::fmt;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};

use crate::config::Config;
use crate::prompt::{Part, Prompt, Role, Turn};
use crate::provider::{Provider, Wire};

/// How long a whole answer may take: a model that reasons first needs minutes.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(300);
/// How long a list of models may take.
pub const LIST_TIMEOUT: Duration = Duration::from_secs(30);

/// The version of Anthropic's API the requests are written for.
pub const ANTHROPIC_VERSION: &str = "2026-10-21";
/// Lets Anthropic answer with another of its models when the one asked declines.
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

/// The headers that carry a key.
const SECRET_HEADERS: [&str; 3] = ["authorization", "x-api-key", "x-goog-api-key"];

/// A request, ready to be sent.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpRequest {
    /// `GET` or `POST`.
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
    /// Whether this computer and the local network may be sent to: only for a server the person named.
    pub allow_local_address: bool,
    pub timeout: Duration,
}

impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let headers: Vec<(&str, &str)> =
            self.headers.iter().map(|(name, value)| (*name, if SECRET_HEADERS.contains(name) { "***" } else { value.as_str() })).collect();
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("headers", &headers)
            .field("body", &format_args!("{} bytes", self.body.len()))
            .finish_non_exhaustive()
    }
}

/// The headers every request to this provider carries, the key among them.
fn headers(config: &Config) -> Vec<(&'static str, String)> {
    let mut headers = Vec::new();
    match config.provider.wire() {
        Wire::Chat => {
            if let Some(key) = &config.key {
                headers.push(("authorization", format!("Bearer {}", key.expose())));
            }
        }
        Wire::Messages => {
            if let Some(key) = &config.key {
                headers.push(("x-api-key", key.expose().to_owned()));
            }
            headers.push(("anthropic-version", ANTHROPIC_VERSION.to_owned()));
        }
        // The key is a header, never part of the address: addresses end up in error messages and logs.
        Wire::Gemini => {
            if let Some(key) = &config.key {
                headers.push(("x-goog-api-key", key.expose().to_owned()));
            }
        }
    }
    headers
}

/// The request that asks `prompt` of the provider, with the answer streamed.
pub fn completion(config: &Config, prompt: &Prompt) -> HttpRequest {
    let mut headers = headers(config);
    headers.push(("content-type", "application/json".to_owned()));
    headers.push(("accept", "text/event-stream".to_owned()));
    let base = &config.base_url;
    let (url, body) = match config.provider.wire() {
        Wire::Chat => (format!("{base}/chat/completions"), chat_body(config, prompt)),
        Wire::Messages => {
            if takes_fallbacks(&config.model) {
                headers.push(("anthropic-beta", FALLBACK_BETA.to_owned()));
            }
            (format!("{base}/messages"), messages_body(config, prompt))
        }
        Wire::Gemini => (format!("{base}/models/{}:streamGenerateContent?alt=sse", config.model), gemini_body(config, prompt)),
    };
    HttpRequest {
        method: "POST",
        url,
        headers,
        body: body.to_string().into_bytes(),
        allow_local_address: config.allows_local_address(),
        timeout: ANSWER_TIMEOUT,
    }
}

/// The request that lists the provider's models.
pub fn models(config: &Config) -> HttpRequest {
    let base = &config.base_url;
    let url = match config.provider.wire() {
        Wire::Chat => format!("{base}/models"),
        Wire::Messages => format!("{base}/models?limit=1000"),
        Wire::Gemini => format!("{base}/models?pageSize=1000"),
    };
    HttpRequest {
        method: "GET",
        url,
        headers: headers(config),
        body: Vec::new(),
        allow_local_address: config.allows_local_address(),
        timeout: LIST_TIMEOUT,
    }
}

fn base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// The text of a turn that has no picture, as one string.
fn only_text(turn: &Turn) -> Option<String> {
    let mut texts = Vec::new();
    for part in &turn.parts {
        match part {
            Part::Text(text) => texts.push(text.as_str()),
            Part::Png(_) => return None,
        }
    }
    Some(texts.join("\n\n"))
}

fn chat_body(config: &Config, prompt: &Prompt) -> Value {
    let mut messages = vec![json!({ "role": "system", "content": prompt.system })];
    for turn in &prompt.turns {
        let role = match turn.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        // A plain string where it can be: not every server of one's own takes a list.
        let content = only_text(turn).map(Value::String).unwrap_or_else(|| {
            turn.parts
                .iter()
                .map(|part| match part {
                    Part::Text(text) => json!({ "type": "text", "text": text }),
                    Part::Png(png) => {
                        json!({ "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{}", base64(png)) } })
                    }
                })
                .collect()
        });
        messages.push(json!({ "role": role, "content": content }));
    }
    let mut body = json!({ "model": config.model, "messages": messages, "stream": true });
    // OpenAI's own reasoning models refuse `max_tokens`.
    let limit = if config.provider == Provider::OpenAi { "max_completion_tokens" } else { "max_tokens" };
    body[limit] = json!(config.max_tokens);
    if matches!(config.provider, Provider::OpenAi | Provider::OpenRouter) {
        body["stream_options"] = json!({ "include_usage": true });
    }
    body
}

/// Whether the model accepts `output_config.effort`.
fn takes_effort(model: &str) -> bool {
    [
        "claude-fable-5",
        "claude-opus-5",
        "claude-sonnet-5",
        "claude-haiku-5",
        "claude-opus-4-6",
        "claude-opus-4-7",
        "claude-opus-4-8",
        "claude-sonnet-4-6",
    ]
    .iter()
    .any(|family| model.starts_with(family))
}

/// Whether the model accepts `fallbacks`; others answer a request that has it with an error.
fn takes_fallbacks(model: &str) -> bool {
    ["claude-fable-5", "claude-opus-5", "claude-sonnet-5-5", "claude-sonnet-5-6"].iter().any(|family| model.starts_with(family))
}

fn messages_body(config: &Config, prompt: &Prompt) -> Value {
    let messages: Vec<Value> = prompt
        .turns
        .iter()
        .map(|turn| {
            let role = match turn.role {
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            let content: Vec<Value> = turn
                .parts
                .iter()
                .map(|part| match part {
                    Part::Text(text) => json!({ "type": "text", "text": text }),
                    Part::Png(png) => {
                        json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": base64(png) } })
                    }
                })
                .collect();
            json!({ "role": role, "content": content })
        })
        .collect();
    let mut body = json!({ "model": config.model, "max_tokens": config.max_tokens, "system": prompt.system, "messages": messages, "stream": true });
    if takes_effort(&config.model) {
        body["output_config"] = json!({ "effort": "medium" });
    }
    if takes_fallbacks(&config.model) {
        body["fallbacks"] = json!("default");
    }
    body
}

fn gemini_body(config: &Config, prompt: &Prompt) -> Value {
    let contents: Vec<Value> = prompt
        .turns
        .iter()
        .map(|turn| {
            let role = match turn.role {
                Role::User => "user",
                Role::Assistant => "model",
            };
            let parts: Vec<Value> = turn
                .parts
                .iter()
                .map(|part| match part {
                    Part::Text(text) => json!({ "text": text }),
                    Part::Png(png) => json!({ "inline_data": { "mime_type": "image/png", "data": base64(png) } }),
                })
                .collect();
            json!({ "role": role, "parts": parts })
        })
        .collect();
    json!({
        "system_instruction": { "parts": [{ "text": prompt.system }] },
        "contents": contents,
        "generationConfig": { "maxOutputTokens": config.max_tokens },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Choice, Secret, resolve};

    fn config(provider: Provider, key: Option<&str>) -> Config {
        let choice = Choice { provider: Some(provider), model: "llama3".to_owned(), address: "http://localhost:11434".to_owned(), max_tokens: 0 };
        let mut choice = choice;
        if provider != Provider::Custom {
            choice.model = String::new();
        }
        resolve(&choice, &|_| None, &|_| key.and_then(Secret::new)).unwrap()
    }

    fn prompt() -> Prompt {
        let mut prompt = Prompt::new("sys", "hello");
        prompt.ask_again("first", "again");
        prompt
    }

    fn body(request: &HttpRequest) -> Value {
        serde_json::from_slice(&request.body).unwrap()
    }

    fn header<'a>(request: &'a HttpRequest, name: &str) -> Option<&'a str> {
        request.headers.iter().find(|(n, _)| *n == name).map(|(_, v)| v.as_str())
    }

    #[test]
    fn the_keyless_gateway_is_asked_without_any_key_header() {
        let request = completion(&config(Provider::Kilo, None), &prompt());
        assert_eq!(request.url, "https://api.kilo.ai/api/gateway/chat/completions");
        assert_eq!(header(&request, "authorization"), None);
        assert!(!request.allow_local_address);
        let body = body(&request);
        assert_eq!((body["model"].as_str(), body["max_tokens"].as_u64()), (Some("kilo-auto/free"), Some(16_000)));
        assert_eq!(body["messages"][0], json!({ "role": "system", "content": "sys" }));
        assert_eq!(body["messages"][1], json!({ "role": "user", "content": "hello" }));
        assert_eq!(body["messages"][2]["role"], "assistant");
        assert!(body.get("temperature").is_none() && body.get("stream_options").is_none());
    }

    #[test]
    fn openai_is_asked_with_its_own_name_for_the_limit() {
        let request = completion(&config(Provider::OpenAi, Some("sk")), &prompt());
        assert_eq!(header(&request, "authorization"), Some("Bearer sk"));
        let body = body(&request);
        assert!(body.get("max_tokens").is_none() && body["max_completion_tokens"] == 16_000);
    }

    #[test]
    fn a_server_of_ones_own_may_be_on_this_computer() {
        let request = completion(&config(Provider::Custom, None), &prompt());
        assert_eq!(request.url, "http://localhost:11434/v1/chat/completions");
        assert!(request.allow_local_address);
    }

    #[test]
    fn anthropic_is_asked_with_its_version_effort_and_fallbacks_and_no_temperature() {
        let request = completion(&config(Provider::Anthropic, Some("a-key")), &prompt());
        assert_eq!(request.url, "https://api.anthropic.com/v1/messages");
        assert_eq!(header(&request, "x-api-key"), Some("a-key"));
        assert_eq!(header(&request, "anthropic-version"), Some("2026-10-21"));
        assert_eq!(header(&request, "anthropic-beta"), Some("server-side-fallback-2026-07-01"));
        let body = body(&request);
        assert_eq!(body["model"], "claude-opus-5-6");
        assert_eq!((&body["output_config"]["effort"], &body["fallbacks"]), (&json!("medium"), &json!("default")));
        assert!(body.get("temperature").is_none() && body.get("thinking").is_none() && body["system"] == "sys");
        // A model that takes neither is asked without them.
        let mut small = config(Provider::Anthropic, Some("a-key"));
        small.model = "claude-haiku-4-5".to_owned();
        let request = completion(&small, &prompt());
        let body = serde_json::from_slice::<Value>(&request.body).unwrap();
        assert!(body.get("output_config").is_none() && body.get("fallbacks").is_none());
        assert_eq!(header(&request, "anthropic-beta"), None);
    }

    #[test]
    fn the_gemini_key_is_never_in_the_address() {
        let request = completion(&config(Provider::Gemini, Some("g-key")), &prompt());
        assert!(request.url.ends_with("/models/gemini-3.8-flash:streamGenerateContent?alt=sse"), "{}", request.url);
        assert!(!request.url.contains("g-key"));
        assert_eq!(header(&request, "x-goog-api-key"), Some("g-key"));
        assert_eq!(body(&request)["contents"][1], json!({ "role": "model", "parts": [{ "text": "first" }] }));
    }

    #[test]
    fn a_picture_goes_in_each_providers_way() {
        let mut prompt = Prompt::new("s", "read this");
        prompt.attach_png(vec![1, 2, 3]);
        let chat = body(&completion(&config(Provider::Kilo, None), &prompt));
        assert_eq!(chat["messages"][1]["content"][1]["image_url"]["url"], "data:image/png;base64,AQID");
        let claude = body(&completion(&config(Provider::Anthropic, Some("k")), &prompt));
        assert_eq!(claude["messages"][0]["content"][1]["source"]["data"], "AQID");
        let gemini = body(&completion(&config(Provider::Gemini, Some("k")), &prompt));
        assert_eq!(gemini["contents"][0]["parts"][1]["inline_data"]["data"], "AQID");
    }

    #[test]
    fn a_request_printed_for_a_log_shows_no_key() {
        for (provider, key) in [(Provider::OpenAi, "sk-secret"), (Provider::Anthropic, "a-secret"), (Provider::Gemini, "g-secret")] {
            let printed = format!("{:?}", completion(&config(provider, Some(key)), &prompt()));
            assert!(!printed.contains("secret") && printed.contains("***"), "{printed}");
        }
        assert_eq!(models(&config(Provider::Gemini, Some("k"))).method, "GET");
    }
}
