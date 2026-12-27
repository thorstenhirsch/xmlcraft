//! Which provider answers, with which model and which key.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::AiError;
use crate::provider::Provider;

/// The most tokens an answer may take when the person has set no other number. Models that reason before they answer spend from this
/// too, so it is generous.
pub const DEFAULT_MAX_TOKENS: u32 = 16_000;

/// A key. It is never printed: [`fmt::Debug`] shows stars.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// A key, without the spaces and line ends a paste brings; none for an empty one.
    pub fn new(key: impl Into<String>) -> Option<Self> {
        let key = key.into();
        let trimmed = key.trim();
        (!trimmed.is_empty()).then(|| Self(trimmed.to_owned()))
    }

    /// The key itself, to put into a request.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// What the person chose in the preferences. Everything may be left empty.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    /// `None`: the first provider a key is found for, else the keyless gateway.
    pub provider: Option<Provider>,
    /// Empty: the provider's default.
    pub model: String,
    /// The address of a [`Provider::Custom`] server.
    pub address: String,
    /// Empty or 0: [`DEFAULT_MAX_TOKENS`].
    pub max_tokens: u32,
}

/// Where a key was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySource {
    /// Saved by XmlCraft in the operating system's keychain.
    Saved,
    /// An environment variable.
    Environment,
    /// No key: the provider answers without one.
    None,
}

/// Everything needed to ask: the outcome of [`resolve`].
#[derive(Clone, Debug)]
pub struct Config {
    pub provider: Provider,
    pub model: String,
    /// Where requests go, without a slash at the end.
    pub base_url: String,
    pub key: Option<Secret>,
    pub key_source: KeySource,
    pub max_tokens: u32,
}

impl Config {
    /// Whether what is sent goes to the free gateway without an account: the providers behind it may keep it, so a person is warned
    /// before their first text goes there.
    pub fn is_free_gateway(&self) -> bool {
        self.provider == Provider::Kilo && self.key.is_none()
    }

    /// Whether the address may be on this computer or the local network: only a server the person named themselves.
    pub fn allows_local_address(&self) -> bool {
        self.provider == Provider::Custom
    }

    /// `OpenAI · gpt-5.6-luna`, to show who answers.
    pub fn summary(&self) -> String {
        format!("{} · {}", self.provider.label(), self.model)
    }
}

/// The environment variables that stand in for the preferences (for the command line and MCP, which have none).
pub const PROVIDER_VARIABLE: &str = "XMLCRAFT_AI_PROVIDER";
pub const MODEL_VARIABLE: &str = "XMLCRAFT_AI_MODEL";
pub const ADDRESS_VARIABLE: &str = "XMLCRAFT_AI_ADDRESS";

/// Which provider, model and key to use: what the preferences say, then what the environment says.
///
/// `environment` reads a variable and `saved` a key XmlCraft stored; both are the caller's, so this reads nothing by itself. A saved
/// key is used before one from the environment: the person typed it into XmlCraft.
pub fn resolve(choice: &Choice, environment: &dyn Fn(&str) -> Option<String>, saved: &dyn Fn(Provider) -> Option<Secret>) -> Result<Config, AiError> {
    let variable = |name: &str| environment(name).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
    let key_of = |provider: Provider| {
        saved(provider)
            .map(|key| (key, KeySource::Saved))
            .or_else(|| variable(provider.key_variable()).and_then(Secret::new).map(|key| (key, KeySource::Environment)))
    };
    let chosen = match choice.provider {
        Some(provider) => Some(provider),
        None => match variable(PROVIDER_VARIABLE) {
            Some(name) => Some(Provider::from_id(&name).ok_or_else(|| {
                let known: Vec<&str> = Provider::ALL.iter().map(|p| p.id()).collect();
                AiError::Setup(format!("{PROVIDER_VARIABLE} names no provider XmlCraft knows: {name} (known: {})", known.join(", ")))
            })?),
            None => None,
        },
    };
    let provider = chosen.unwrap_or_else(|| {
        // A custom server is only used when it was chosen: a key alone does not say where it is.
        Provider::ALL.into_iter().find(|p| *p != Provider::Custom && key_of(*p).is_some()).unwrap_or(Provider::Kilo)
    });
    let (key, key_source) = match key_of(provider) {
        Some((key, source)) => (Some(key), source),
        None if provider.keyless() => (None, KeySource::None),
        None => {
            return Err(AiError::Setup(format!(
                "no key for {}: enter one in Preferences → AI, or set {}",
                provider.label(),
                provider.key_variable()
            )));
        }
    };
    let base_url = match provider {
        Provider::Custom => {
            let address = Some(choice.address.trim().to_owned()).filter(|a| !a.is_empty()).or_else(|| variable(ADDRESS_VARIABLE));
            let address = address.ok_or_else(|| AiError::Setup("enter the address of your server in Preferences → AI".to_owned()))?;
            custom_base(&address)?
        }
        _ => provider.base_url().to_owned(),
    };
    // A model chosen for one provider means nothing to another, so the preference holds only for the provider it was chosen with.
    let chosen_model = Some(choice.model.trim()).filter(|m| !m.is_empty() && choice.provider == Some(provider)).map(str::to_owned);
    let model = chosen_model.or_else(|| variable(MODEL_VARIABLE)).unwrap_or_else(|| provider.default_model().to_owned());
    check_model(&model)?;
    let max_tokens = if choice.max_tokens == 0 { DEFAULT_MAX_TOKENS } else { choice.max_tokens };
    Ok(Config { provider, model, base_url, key, key_source, max_tokens })
}

/// A model name goes into a request, and for one provider into its address, so it is held to the characters names are made of.
fn check_model(model: &str) -> Result<(), AiError> {
    if model.is_empty() {
        return Err(AiError::Setup("choose a model in Preferences → AI".to_owned()));
    }
    let fits = model.len() <= 200
        && !model.contains("..")
        && model.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/' | ':' | '@' | '+'));
    if fits { Ok(()) } else { Err(AiError::Setup(format!("{model:?} is not a model name"))) }
}

/// The address of a server the person named, as requests use it: `http` or `https`, without a slash at the end, and with `/v1` when
/// only the server was given.
fn custom_base(address: &str) -> Result<String, AiError> {
    let not = || AiError::Setup(format!("{address} is not the address of a server (for example http://localhost:11434)"));
    let address_ = address.trim().trim_end_matches('/');
    let rest = address_.strip_prefix("http://").or_else(|| address_.strip_prefix("https://")).ok_or_else(not)?;
    let host = rest.split('/').next().unwrap_or_default();
    if host.is_empty() || host.contains('@') || address_.contains(['?', '#', ' ']) {
        return Err(not());
    }
    Ok(if rest.contains('/') { address_.to_owned() } else { format!("{address_}/v1") })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(choice: &Choice, variables: &[(&str, &str)], saved: &[(Provider, &str)]) -> Result<Config, AiError> {
        resolve(choice, &|name| variables.iter().find(|(n, _)| *n == name).map(|(_, v)| (*v).to_owned()), &|provider| {
            saved.iter().find(|(p, _)| *p == provider).and_then(|(_, k)| Secret::new(*k))
        })
    }

    #[test]
    fn with_nothing_set_the_keyless_gateway_answers() {
        let config = found(&Choice::default(), &[], &[]).unwrap();
        assert_eq!((config.provider, config.model.as_str(), config.key_source), (Provider::Kilo, "kilo-auto/free", KeySource::None));
        assert!(config.is_free_gateway() && !config.allows_local_address());
        assert_eq!(config.max_tokens, DEFAULT_MAX_TOKENS);
        // With a key of its own it is an account like any other.
        let config = found(&Choice::default(), &[("KILO_API_KEY", "k")], &[]).unwrap();
        assert!(config.provider == Provider::Kilo && !config.is_free_gateway());
    }

    #[test]
    fn the_first_key_found_names_the_provider_and_a_saved_key_wins() {
        let config = found(&Choice::default(), &[("OPENAI_API_KEY", "sk-env\n"), ("MISTRAL_API_KEY", "m")], &[]).unwrap();
        assert_eq!((config.provider, config.key.as_ref().map(Secret::expose)), (Provider::OpenAi, Some("sk-env")));
        assert_eq!(config.key_source, KeySource::Environment);
        let config = found(&Choice::default(), &[("OPENAI_API_KEY", "sk-env")], &[(Provider::OpenAi, "sk-saved")]).unwrap();
        assert_eq!((config.key.as_ref().map(Secret::expose), config.key_source), (Some("sk-saved"), KeySource::Saved));
        // A variable that is set but empty is no key.
        assert_eq!(found(&Choice::default(), &[("OPENAI_API_KEY", "  ")], &[]).unwrap().provider, Provider::Kilo);
    }

    #[test]
    fn a_chosen_provider_needs_its_key_and_keeps_its_model() {
        let choice = Choice { provider: Some(Provider::Anthropic), model: "claude-haiku-5-5".to_owned(), ..Choice::default() };
        let error = found(&choice, &[("OPENAI_API_KEY", "sk")], &[]).unwrap_err().to_string();
        assert!(error.contains("ANTHROPIC_API_KEY") && error.contains("Preferences"), "{error}");
        let config = found(&choice, &[("ANTHROPIC_API_KEY", "a")], &[]).unwrap();
        assert_eq!((config.model.as_str(), config.base_url.as_str()), ("claude-haiku-5-5", "https://api.anthropic.com/v1"));
        // A model saved with no provider is not sent to whichever one is found.
        let loose = Choice { model: "claude-haiku-5-5".to_owned(), ..Choice::default() };
        assert_eq!(found(&loose, &[], &[]).unwrap().model, "kilo-auto/free");
    }

    #[test]
    fn the_environment_stands_in_for_the_preferences() {
        let variables = [(PROVIDER_VARIABLE, "gemini"), (MODEL_VARIABLE, "gemini-x"), ("GEMINI_API_KEY", "g")];
        let config = found(&Choice::default(), &variables, &[]).unwrap();
        assert_eq!((config.provider, config.model.as_str()), (Provider::Gemini, "gemini-x"));
        assert!(found(&Choice::default(), &[(PROVIDER_VARIABLE, "clippy")], &[]).is_err());
    }

    #[test]
    fn a_server_of_the_persons_own_is_reached_where_they_say() {
        let custom =
            |address: &str| Choice { provider: Some(Provider::Custom), model: "llama3".to_owned(), address: address.to_owned(), ..Choice::default() };
        let config = found(&custom("http://localhost:11434/"), &[], &[]).unwrap();
        assert_eq!(config.base_url, "http://localhost:11434/v1");
        assert!(config.allows_local_address() && config.key.is_none() && !config.is_free_gateway());
        assert_eq!(found(&custom("https://llm.example/openai/v1"), &[], &[]).unwrap().base_url, "https://llm.example/openai/v1");
        for bad in ["", "localhost:11434", "file:///etc", "http://", "http://a@b", "http://x/?q=1", "http://x y"] {
            assert!(found(&custom(bad), &[], &[]).is_err(), "{bad:?}");
        }
        // A key alone never picks a server of one's own: it does not say where it is.
        assert_eq!(found(&Choice::default(), &[("XMLCRAFT_AI_API_KEY", "k")], &[]).unwrap().provider, Provider::Kilo);
    }

    #[test]
    fn a_model_name_cannot_change_the_address() {
        let choice =
            |model: &str| Choice { provider: Some(Provider::Custom), model: model.to_owned(), address: "http://h".to_owned(), max_tokens: 0 };
        for bad in ["a b", "../x", "m?key=1", "m#f", "m\r\nX-Injected: 1", ""] {
            assert!(found(&choice(bad), &[], &[]).is_err(), "{bad:?}");
        }
        // Space around a pasted name is not part of it.
        assert_eq!(found(&choice(" m\n"), &[], &[]).unwrap().model, "m");
    }

    #[test]
    fn a_key_is_never_printed() {
        let config = found(&Choice::default(), &[("OPENAI_API_KEY", "sk-very-secret")], &[]).unwrap();
        assert!(!format!("{config:?}").contains("very-secret"));
    }
}
