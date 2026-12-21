use std::{collections::HashMap, path::Path, sync::Arc};

use loccle::{AgentConfig, llms::SUPPORTED_PROVIDERS};
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Default)]
pub enum Provider {
    #[default]
    Demo,
    Configured(Arc<Settings>),
    Managed(Arc<ManagedSettings>),
    /// A Loccle Cloud model selected as default before runtime credentials are
    /// loaded (either while connecting or before the user tops up balance).
    ManagedPending(String),
    Invalid(&'static str),
}

pub struct Settings {
    profile: Profile,
    key: Option<String>,
}

pub struct ManagedSettings {
    base_url: String,
    model: String,
    key: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub model: String,
    pub base_url: String,
}

impl Profile {
    pub fn new(id: &str, model: &str, base_url: &str) -> Result<Self, &'static str> {
        let id = id.trim();
        let model = model.trim();
        if !SUPPORTED_PROVIDERS.contains(&id) {
            return Err("Enter a provider ID supported by Loccle.");
        }
        if model.is_empty() {
            return Err("Enter a model ID.");
        }
        let url = Url::parse(base_url.trim()).map_err(|_| "Enter a valid API base URL.")?;
        if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
            return Err("Use an HTTP or HTTPS API base URL.");
        }
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("The API base URL cannot contain credentials, a query, or a fragment.");
        }
        let base_url = url.as_str().trim_end_matches('/');
        if matches!(id, "openai-compatible" | "openai") && base_url.ends_with("/chat/completions") {
            return Err("Enter the API base URL without /chat/completions.");
        }
        Ok(Self {
            id: id.into(),
            model: model.into(),
            base_url: base_url.into(),
        })
    }

    pub fn same_endpoint(&self, other: &Self) -> bool {
        self.id == other.id && Url::parse(&self.base_url).ok() == Url::parse(&other.base_url).ok()
    }
}

pub(crate) fn environment_values() -> Result<impl FnMut(&str) -> Option<String>, &'static str> {
    let path = Path::new(".env");
    let mut values = HashMap::new();
    if path.exists() {
        let lines = dotenvy::from_path_iter(path).map_err(|_| "Cannot open .env")?;
        for line in lines {
            let (name, value) = line.map_err(|_| "Check the syntax of .env")?;
            values.insert(name, value);
        }
    }
    Ok(move |name: &str| std::env::var(name).ok().or_else(|| values.remove(name)))
}

impl Provider {
    pub fn load() -> Self {
        match environment_values() {
            Ok(read) => Self::from_values(read),
            Err(error) => Self::Invalid(error),
        }
    }

    fn from_values(mut get: impl FnMut(&str) -> Option<String>) -> Self {
        let mut read = |name: &str| {
            get(name)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let id = read("PROVIDER_ID");
        let model = read("PROVIDER_MODEL");
        let url = read("PROVIDER_BASE_URL");
        let key = read("PROVIDER_API_KEY");
        if id.is_none() && model.is_none() && url.is_none() && key.is_none() {
            return Self::Demo;
        }
        let Some(model) = model else {
            return Self::Invalid("Set PROVIDER_MODEL in .env");
        };
        let Some(base_url) = url else {
            return Self::Invalid("Set PROVIDER_BASE_URL in .env");
        };
        match Profile::new(
            id.as_deref().unwrap_or("openai-compatible"),
            &model,
            &base_url,
        ) {
            Ok(profile) => Self::Configured(Arc::new(Settings { profile, key })),
            Err(error) => Self::Invalid(error),
        }
    }

    pub fn managed(base_url: &str, model: &str, key: String) -> Result<Self, &'static str> {
        let model = model.trim();
        let key = key.trim().to_owned();
        if model.is_empty() {
            return Err("Select a Loccle Cloud model.");
        }
        if key.is_empty() {
            return Err("Loccle Cloud virtual key is missing.");
        }
        let url = Url::parse(base_url.trim()).map_err(|_| "Invalid Loccle Cloud base URL.")?;
        let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
            || !url.has_host()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("Loccle Cloud base URL must use HTTPS.");
        }
        Ok(Self::Managed(Arc::new(ManagedSettings {
            base_url: url.as_str().trim_end_matches('/').to_owned(),
            model: model.to_owned(),
            key,
        })))
    }

    pub fn managed_pending(model: &str) -> Option<Self> {
        let model = model.trim();
        if model.is_empty() {
            return None;
        }
        Some(Self::ManagedPending(model.to_owned()))
    }

    pub fn is_demo(&self) -> bool {
        matches!(self, Self::Demo)
    }

    pub fn is_managed(&self) -> bool {
        matches!(self, Self::Managed(_))
    }

    pub fn is_managed_pending(&self) -> bool {
        matches!(self, Self::ManagedPending(_))
    }

    pub fn is_cloud(&self) -> bool {
        matches!(self, Self::Managed(_) | Self::ManagedPending(_))
    }

    pub fn is_configured(&self) -> bool {
        matches!(self, Self::Configured(_) | Self::Managed(_))
    }

    pub fn with_managed_model(&self, model: &str) -> Option<Self> {
        let Self::Managed(managed) = self else {
            return None;
        };
        let model = model.trim();
        if model.is_empty() {
            return None;
        }
        Some(Self::Managed(Arc::new(ManagedSettings {
            base_url: managed.base_url.clone(),
            model: model.to_owned(),
            key: managed.key.clone(),
        })))
    }

    pub fn with_profile(&self, profile: Profile, key: Option<String>) -> Self {
        let key = key.or_else(|| match self {
            Self::Configured(settings) if settings.profile.same_endpoint(&profile) => {
                settings.key.clone()
            }
            _ => None,
        });
        Self::Configured(Arc::new(Settings { profile, key }))
    }

    pub fn profile(&self) -> Option<&Profile> {
        match self {
            Self::Configured(settings) => Some(&settings.profile),
            _ => None,
        }
    }

    pub fn destination(&self) -> &str {
        match self {
            Self::Demo | Self::Invalid(_) => "Local demo",
            Self::Configured(s) => s.profile.base_url.as_str(),
            Self::Managed(_) | Self::ManagedPending(_) => "Loccle Cloud",
        }
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Demo => "Demo model",
            Self::Configured(s) => &s.profile.model,
            Self::Managed(m) => &m.model,
            Self::ManagedPending(model) => model,
            Self::Invalid(_) => "Configuration error",
        }
    }

    pub fn hint(&self) -> &'static str {
        match self {
            Self::Demo => "Send a message to try the local demo model.",
            Self::Configured(s) if s.profile.base_url.starts_with("http://") => {
                "HTTP connection · Messages and credentials are sent unencrypted."
            }
            Self::Configured(_) => "Start a conversation with your configured model.",
            Self::Managed(_) => "Connected to Loccle Cloud · Usage is deducted from your balance.",
            Self::ManagedPending(_) => {
                "Loccle Cloud model selected · Top up QRIS in Settings to start chatting."
            }
            Self::Invalid(message) => message,
        }
    }

    pub fn config(&self) -> Result<AgentConfig, &'static str> {
        match self {
            Self::Demo => Ok(AgentConfig {
                model: Some(Arc::new(crate::runtime::PreviewModel)),
                model_id: "local-preview".into(),
                ..Default::default()
            }),
            Self::Configured(s) => Ok(AgentConfig {
                provider_id: s.profile.id.clone(),
                model_id: s.profile.model.clone(),
                base_url: Some(s.profile.base_url.clone()),
                api_key: s.key.clone(),
                ..Default::default()
            }),
            Self::Managed(m) => Ok(AgentConfig {
                provider_id: "openai-compatible".into(),
                model_id: m.model.clone(),
                base_url: Some(m.base_url.clone()),
                api_key: Some(m.key.clone()),
                ..Default::default()
            }),
            Self::ManagedPending(_) => Err(
                "Saldo Loccle Cloud Anda masih kosong. Buka Settings → Loccle Cloud untuk Top Up QRIS, atau atur BYOK.",
            ),
            Self::Invalid(message) => Err(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Sends one short prompt to the configured provider"]
    fn configured_provider_smoke() {
        use crate::runtime::{RunTools, Update, start};
        let provider = Provider::load();
        assert!(
            matches!(provider, Provider::Configured(_)),
            "Set provider configuration"
        );
        let (_stop, updates) = start(
            provider,
            Vec::new(),
            "Reply with only OK.".into(),
            RunTools::None,
        )
        .unwrap();
        let mut text = String::new();
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Text(delta) => text.push_str(&delta),
                Update::Done(_) => break,
                other => panic!("Unexpected update: {other:?}"),
            }
        }
        assert!(!text.trim().is_empty(), "Provider returned no text");
    }

    #[test]
    fn profile_does_not_transfer_credentials_to_another_endpoint() {
        let environment = Provider::from_values(|name| match name {
            "PROVIDER_MODEL" => Some("model".into()),
            "PROVIDER_BASE_URL" => Some("https://example.test/v1".into()),
            "PROVIDER_API_KEY" => Some("fixture-key".into()),
            _ => None,
        });
        let same = Profile::new(
            "openai-compatible",
            "another-model",
            "https://example.test/v1/",
        )
        .unwrap();
        assert_eq!(
            environment
                .with_profile(same, None)
                .config()
                .unwrap()
                .api_key
                .as_deref(),
            Some("fixture-key")
        );
        let other =
            Profile::new("openai-compatible", "model", "https://example.test/another").unwrap();
        assert!(
            environment
                .with_profile(other, None)
                .config()
                .unwrap()
                .api_key
                .is_none()
        );
        assert!(
            Profile::new(
                "openai-compatible",
                "model",
                "https://user:pass@example.test"
            )
            .is_err()
        );
    }

    #[test]
    fn managed_provider_isolates_virtual_key_from_custom_profiles() {
        let managed = Provider::managed(
            "https://api.loccle.com/v1",
            "gpt-4.1-mini",
            "sk-virt-123".into(),
        )
        .unwrap();
        assert!(managed.is_managed());
        assert_eq!(managed.destination(), "Loccle Cloud");
        assert_eq!(managed.label(), "gpt-4.1-mini");
        assert!(managed.profile().is_none());

        let switched = managed.with_managed_model("claude-sonnet").unwrap();
        assert_eq!(switched.label(), "claude-sonnet");
        assert_eq!(
            switched.config().unwrap().api_key.as_deref(),
            Some("sk-virt-123")
        );

        let custom = Profile::new(
            "openai-compatible",
            "local-model",
            "https://api.loccle.com/v1",
        )
        .unwrap();
        let after_byok = managed.with_profile(custom, None);
        assert!(!after_byok.is_managed());
        assert!(after_byok.config().unwrap().api_key.is_none());
    }

    #[test]
    fn managed_pending_represents_cloud_model_until_funded() {
        assert!(Provider::managed_pending("   ").is_none());
        let pending = Provider::managed_pending("deepseek-v4.1-flash:netra").unwrap();
        assert!(pending.is_cloud());
        assert!(pending.is_managed_pending());
        assert!(!pending.is_managed());
        assert!(!pending.is_demo());
        assert!(!pending.is_configured());
        assert_eq!(pending.destination(), "Loccle Cloud");
        assert_eq!(pending.label(), "deepseek-v4.1-flash:netra");
        assert!(pending.config().is_err());
    }

    #[test]
    fn missing_config_uses_demo_but_partial_config_reports_error() {
        assert!(matches!(Provider::from_values(|_| None), Provider::Demo));
        let p = Provider::from_values(|name| (name == "PROVIDER_MODEL").then(|| "local".into()));
        assert!(p.config().is_err());
    }

    #[test]
    fn matches_cli_provider_default() {
        let p = Provider::from_values(|name| match name {
            "PROVIDER_MODEL" => Some("model".into()),
            "PROVIDER_BASE_URL" => Some("http://127.0.0.1:8000/v1".into()),
            _ => None,
        });
        assert_eq!(p.config().unwrap().provider_id, "openai-compatible");
        assert_eq!(p.label(), "model");
    }

    #[test]
    fn chat_streams_from_local_provider_and_keeps_context() {
        use crate::runtime::{RunTools, Update, start};
        use std::{
            io::{BufRead, BufReader, Read, Write},
            net::TcpListener,
            time::Duration,
        };

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", server.local_addr().unwrap());
        let provider = Provider::from_values(|name| match name {
            "PROVIDER_MODEL" => Some("test-model".into()),
            "PROVIDER_API_KEY" => Some("test-key".into()),
            "PROVIDER_BASE_URL" => Some(url.clone()),
            _ => None,
        });
        let worker = std::thread::spawn(move || {
            for index in 0..2 {
                let (mut socket, _) = server.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(&socket);
                let headers = reader
                    .by_ref()
                    .lines()
                    .map(Result::unwrap)
                    .take_while(|l| !l.is_empty())
                    .collect::<Vec<_>>();
                assert!(headers[0].starts_with("POST /v1/chat/completions "));
                assert!(
                    headers
                        .iter()
                        .any(|h| h.eq_ignore_ascii_case("authorization: bearer test-key"))
                );
                let size = headers
                    .iter()
                    .find_map(|h| {
                        h.to_lowercase()
                            .strip_prefix("content-length: ")?
                            .parse::<usize>()
                            .ok()
                    })
                    .unwrap();
                let mut body = vec![0; size];
                reader.read_exact(&mut body).unwrap();
                let body = String::from_utf8(body).unwrap();
                assert!(body.contains("test-model"));
                if index == 1 {
                    assert!(body.contains("first question") && body.contains("local answer"));
                }
                let data = "data: {\"choices\":[{\"delta\":{\"content\":\"local answer\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",data.len()).unwrap();
            }
        });
        let mut history = vec![];
        for prompt in ["first question", "second question"] {
            let (_stop, events) =
                start(provider.clone(), history, prompt.into(), RunTools::None).unwrap();
            let mut text = String::new();
            history = loop {
                match events.recv_blocking().unwrap() {
                    Update::Text(delta) => text.push_str(&delta),
                    Update::Done(messages) => break messages,
                    other => panic!("{other:?}"),
                }
            };
            assert_eq!(text, "local answer");
        }
        worker.join().unwrap();
    }
}
