use std::{collections::HashMap, path::Path, sync::Arc};

use loccle::AgentConfig;

#[derive(Clone, Default)]
pub enum Provider {
    #[default]
    Demo,
    Configured(Arc<Settings>),
    Invalid(&'static str),
}

pub struct Settings {
    id: String,
    model: String,
    base_url: String,
    key: Option<String>,
}

impl Provider {
    pub fn load() -> Self {
        let path = Path::new(".env");
        let mut values = HashMap::new();
        if path.exists() {
            let Ok(lines) = dotenvy::from_path_iter(path) else {
                return Self::Invalid("Cannot open .env");
            };
            for line in lines {
                let Ok((name, value)) = line else {
                    return Self::Invalid("Check the syntax of .env");
                };
                values.insert(name, value);
            }
        }
        Self::from_values(|name| std::env::var(name).ok().or_else(|| values.remove(name)))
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
        Self::Configured(Arc::new(Settings {
            id: id.unwrap_or_else(|| "openai-compatible".into()),
            model,
            base_url,
            key,
        }))
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Demo => "Demo model",
            Self::Configured(s) => &s.model,
            Self::Invalid(_) => "Configuration error",
        }
    }

    pub fn hint(&self) -> &'static str {
        match self {
            Self::Demo => "Send a message to try the local demo model.",
            Self::Configured(s) if s.base_url.starts_with("http://") => {
                "HTTP connection · Messages and credentials are sent unencrypted."
            }
            Self::Configured(_) => "Start a conversation with your configured model.",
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
                provider_id: s.id.clone(),
                model_id: s.model.clone(),
                base_url: Some(s.base_url.clone()),
                api_key: s.key.clone(),
                ..Default::default()
            }),
            Self::Invalid(message) => Err(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        use crate::runtime::{Update, start};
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
            let (_stop, events) = start(provider.clone(), history, prompt.into()).unwrap();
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
