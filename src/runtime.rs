use crate::provider::Provider;
use std::time::Duration;

use async_channel::Receiver;
use futures::{
    StreamExt,
    stream::{self, BoxStream},
};
use loccle::{
    Agent, AgentEvent, AgentMessage, AgentModel, AgentModelEvent, AgentModelFinishReason,
    AgentModelRequest, AgentRunStatus,
};
use tokio::sync::oneshot;

pub(crate) struct PreviewModel;

impl AgentModel for PreviewModel {
    fn stream(&self, request: AgentModelRequest) -> BoxStream<'static, AgentModelEvent> {
        let prompt = request
            .messages
            .last()
            .map(|m| m.text())
            .unwrap_or_default();
        let excerpt: String = prompt.chars().take(64).collect();
        let reply = format!(
            "I received “{excerpt}”. This is a local preview of Loccle. Your message is streaming through the SDK using a demo model. No files were accessed or sent to a provider."
        );
        let chunks = reply
            .split_inclusive(' ')
            .map(str::to_owned)
            .collect::<Vec<_>>();
        stream::iter(chunks)
            .then(|text| async move {
                tokio::time::sleep(Duration::from_millis(105)).await;
                AgentModelEvent::TextDelta { text }
            })
            .chain(stream::once(async {
                AgentModelEvent::Finish {
                    reason: AgentModelFinishReason::Stop,
                    request_id: None,
                    error: None,
                    error_class: None,
                    error_retryable: None,
                }
            }))
            .boxed()
    }
}

#[derive(Debug, PartialEq)]
pub enum Update {
    Text(String),
    Done(Vec<AgentMessage>),
    Stopped,
    Error(String),
}

// A dedicated channel per run prevents late updates from reaching another chat.
pub fn start(
    provider: Provider,
    history: Vec<AgentMessage>,
    prompt: String,
) -> std::io::Result<(oneshot::Sender<()>, Receiver<Update>)> {
    let (tx, rx) = async_channel::unbounded();
    let (stop, cancel) = oneshot::channel();
    std::thread::Builder::new()
        .name("loccle-agent".into())
        .spawn(move || {
            let outcome =
                run(provider, history, prompt, cancel, tx.clone()).unwrap_or_else(Update::Error);
            let _ = tx.try_send(outcome);
        })?;
    Ok((stop, rx))
}

fn run(
    provider: Provider,
    history: Vec<AgentMessage>,
    prompt: String,
    cancel: oneshot::Receiver<()>,
    tx: async_channel::Sender<Update>,
) -> Result<Update, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let mut config = provider.config()?;
    config.initial_messages = history;
    let mut agent = Agent::new(config).map_err(|_| "Check provider configuration".to_string())?;
    agent.subscribe(move |event| {
        if let AgentEvent::AssistantTextDelta { text, .. } = event {
            let _ = tx.try_send(Update::Text(text.clone()));
        }
    });
    let abort = agent.abort_handle();
    runtime.block_on(async {
        let task = agent.run(prompt);
        tokio::pin!(task);
        let result = tokio::select! {
            biased;
            result = &mut task => result,
            _ = cancel => {
                abort.abort();
                task.await
            }
        };
        match result.status {
            AgentRunStatus::Completed => Ok(Update::Done(result.messages)),
            AgentRunStatus::Aborted => Ok(Update::Stopped),
            _ => Err(match loccle::classify_provider_error(
                result.error.as_deref().unwrap_or_default(),
            ) {
                loccle::ProviderErrorClass::Auth => "Provider authentication failed.",
                loccle::ProviderErrorClass::ContextWindowExceeded => {
                    "Conversation too long. Start a new chat."
                }
                _ => "Provider request failed. Check the connection, model, and endpoint.",
            }
            .into()),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_and_finishes() {
        let (_stop, events) = start(Provider::Demo, vec![], "Hello 世界".into()).unwrap();
        let mut answer = String::new();
        loop {
            match events.recv_blocking().unwrap() {
                Update::Text(chunk) => answer.push_str(&chunk),
                Update::Done(history) => {
                    assert_eq!(history.len(), 2);
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(answer.contains("Hello 世界"));
        assert!(events.recv_blocking().is_err());
    }

    #[test]
    fn stop_before_and_during_stream() {
        for immediate in [true, false] {
            let (stop, events) = start(Provider::Demo, vec![], "Stop".into()).unwrap();
            if !immediate {
                assert!(matches!(events.recv_blocking(), Ok(Update::Text(_))));
            }
            stop.send(()).unwrap();
            loop {
                let event = events.recv_blocking().expect("missing stop event");
                if !matches!(event, Update::Text(_)) {
                    assert_eq!(event, Update::Stopped);
                    break;
                }
            }
        }
    }
}
