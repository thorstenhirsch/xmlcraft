//! The providers XmlCraft knows, and what is particular to each.

use serde::{Deserialize, Serialize};

/// How a provider is spoken to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wire {
    /// `POST …/chat/completions`, as OpenAI and most others.
    Chat,
    /// Anthropic's Messages API.
    Messages,
    /// Google's `streamGenerateContent`.
    Gemini,
}

/// A provider. The order of [`Provider::ALL`] is the order in which a key is looked for when the person has chosen none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    OpenRouter,
    OpenCode,
    Anthropic,
    OpenAi,
    Gemini,
    Xai,
    DeepSeek,
    Mistral,
    /// Kilo's gateway: answers without a key, so it is what is left when no key is found.
    Kilo,
    /// Any server that speaks as OpenAI does, at an address the person gives (Ollama, LM Studio, a company's gateway).
    Custom,
}

impl Provider {
    pub const ALL: [Provider; 10] = [
        Provider::OpenRouter,
        Provider::OpenCode,
        Provider::Anthropic,
        Provider::OpenAi,
        Provider::Gemini,
        Provider::Xai,
        Provider::DeepSeek,
        Provider::Mistral,
        Provider::Kilo,
        Provider::Custom,
    ];

    /// The name in settings, environment variables and tool arguments.
    pub fn id(self) -> &'static str {
        match self {
            Provider::OpenRouter => "openrouter",
            Provider::OpenCode => "opencode",
            Provider::Anthropic => "anthropic",
            Provider::OpenAi => "openai",
            Provider::Gemini => "gemini",
            Provider::Xai => "xai",
            Provider::DeepSeek => "deepseek",
            Provider::Mistral => "mistral",
            Provider::Kilo => "kilo",
            Provider::Custom => "custom",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id().eq_ignore_ascii_case(id.trim()))
    }

    /// The name shown to a person (a product name, so it is not translated).
    pub fn label(self) -> &'static str {
        match self {
            Provider::OpenRouter => "OpenRouter",
            Provider::OpenCode => "OpenCode",
            Provider::Anthropic => "Anthropic",
            Provider::OpenAi => "OpenAI",
            Provider::Gemini => "Google Gemini",
            Provider::Xai => "xAI",
            Provider::DeepSeek => "DeepSeek",
            Provider::Mistral => "Mistral",
            Provider::Kilo => "Kilo Gateway",
            Provider::Custom => "OpenAI-compatible server",
        }
    }

    /// The environment variable its key is read from.
    pub fn key_variable(self) -> &'static str {
        match self {
            Provider::OpenRouter => "OPENROUTER_API_KEY",
            Provider::OpenCode => "OPENCODE_API_KEY",
            Provider::Anthropic => "ANTHROPIC_API_KEY",
            Provider::OpenAi => "OPENAI_API_KEY",
            Provider::Gemini => "GEMINI_API_KEY",
            Provider::Xai => "XAI_API_KEY",
            Provider::DeepSeek => "DEEPSEEK_API_KEY",
            Provider::Mistral => "MISTRAL_API_KEY",
            Provider::Kilo => "KILO_API_KEY",
            Provider::Custom => "XMLCRAFT_AI_API_KEY",
        }
    }

    /// The address requests go to; a [`Provider::Custom`] server has the one the person gives.
    pub fn base_url(self) -> &'static str {
        match self {
            Provider::OpenRouter => "https://openrouter.ai/api/v1",
            Provider::OpenCode => "https://opencode.ai/inference/openai/v1",
            Provider::Anthropic => "https://api.anthropic.com/v1",
            Provider::OpenAi => "https://api.openai.com/v1",
            Provider::Gemini => "https://generativelanguage.googleapis.com/v1beta",
            Provider::Xai => "https://api.x.ai/v1",
            Provider::DeepSeek => "https://api.deepseek.com/v1",
            Provider::Mistral => "https://api.mistral.ai/v1",
            Provider::Kilo => "https://api.kilo.ai/api/gateway",
            Provider::Custom => "",
        }
    }

    /// The model asked when the person has named none. A custom server has no default: its models are its own.
    pub fn default_model(self) -> &'static str {
        match self {
            Provider::OpenRouter => "openrouter/free",
            Provider::OpenCode => "deepseek-v4.1-flash",
            Provider::Anthropic => "claude-opus-5-6",
            Provider::OpenAi => "gpt-5.6-luna",
            Provider::Gemini => "gemini-3.8-flash",
            Provider::Xai => "grok-4.5",
            Provider::DeepSeek => "deepseek-v4-flash",
            Provider::Mistral => "mistral-small-latest",
            Provider::Kilo => "kilo-auto/free",
            Provider::Custom => "",
        }
    }

    pub fn wire(self) -> Wire {
        match self {
            Provider::Anthropic => Wire::Messages,
            Provider::Gemini => Wire::Gemini,
            _ => Wire::Chat,
        }
    }

    /// Whether it answers without a key.
    pub fn keyless(self) -> bool {
        matches!(self, Provider::Kilo | Provider::Custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_provider_is_found_by_its_name_and_says_where_it_is() {
        for provider in Provider::ALL {
            assert_eq!(Provider::from_id(&provider.id().to_uppercase()), Some(provider));
            assert_eq!(serde_json::to_string(&provider).unwrap(), format!("\"{}\"", provider.id()));
            assert!(!provider.label().is_empty() && provider.key_variable().ends_with("_API_KEY"));
            if provider != Provider::Custom {
                assert!(provider.base_url().starts_with("https://") && !provider.base_url().ends_with('/'), "{provider:?}");
                assert!(!provider.default_model().is_empty());
            }
        }
        assert_eq!(Provider::from_id("nobody"), None);
        assert_eq!(Provider::ALL.iter().filter(|p| p.keyless()).count(), 2);
    }
}
