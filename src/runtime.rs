use crate::provider::Provider;
use std::{path::PathBuf, time::Duration};

use async_channel::Receiver;
use futures::{
    StreamExt,
    stream::{self, BoxStream},
};
use loccle::{
    Agent, AgentConfig, AgentEvent, AgentMessage, AgentModel, AgentModelEvent,
    AgentModelFinishReason, AgentModelRequest, AgentRunStatus, ToolApprovalRequest,
    ToolApprovalResult, ToolPolicy,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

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

#[derive(Debug)]
pub enum Update {
    Text(String),
    Done(Vec<AgentMessage>),
    Approval(Approval),
    Stopped,
    Error(String),
}

#[derive(Debug)]
pub struct Approval {
    pub request: ToolApprovalRequest,
    reply: oneshot::Sender<ToolApprovalResult>,
}

impl Approval {
    pub fn respond(self, allowed: bool) {
        let result = if allowed {
            ToolApprovalResult::approve()
        } else {
            ToolApprovalResult::reject("The user declined this tool request.")
        };
        let _ = self.reply.send(result);
    }
}

// A dedicated channel per run prevents late updates from reaching another chat.
pub fn start(
    provider: Provider,
    history: Vec<AgentMessage>,
    prompt: String,
    project: Option<PathBuf>,
) -> std::io::Result<(oneshot::Sender<()>, Receiver<Update>)> {
    let mut config = provider.config().map_err(std::io::Error::other)?;
    config.initial_messages = history;
    launch(
        config,
        prompt,
        project.filter(|_| provider.profile().is_some()),
    )
}

fn launch(
    config: AgentConfig,
    prompt: String,
    project: Option<PathBuf>,
) -> std::io::Result<(oneshot::Sender<()>, Receiver<Update>)> {
    let (tx, rx) = async_channel::unbounded();
    let (stop, cancel) = oneshot::channel();
    std::thread::Builder::new()
        .name("loccle-agent".into())
        .spawn(move || {
            let outcome =
                run(config, prompt, project, cancel, tx.clone()).unwrap_or_else(Update::Error);
            let _ = tx.try_send(outcome);
        })?;
    Ok((stop, rx))
}

fn run(
    mut config: AgentConfig,
    prompt: String,
    project: Option<PathBuf>,
    mut cancel: oneshot::Receiver<()>,
    tx: async_channel::Sender<Update>,
) -> Result<Update, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let stop_approval = CancellationToken::new();
    if let Some(root) = project {
        config.cwd = Some(root);
        config.tools.push(loccle::core::read_files_tool().arced());
        config
            .tool_policies
            .insert("read_files".into(), ToolPolicy::require_approval());
        let events = tx.clone();
        let stop = stop_approval.clone();
        config.request_tool_approval = Some(loccle::approval_handler(move |request| {
            let events = events.clone();
            let stop = stop.clone();
            async move {
                let (reply, decision) = oneshot::channel();
                if events
                    .try_send(Update::Approval(Approval { request, reply }))
                    .is_err()
                {
                    return ToolApprovalResult::reject("Approval dialog is unavailable.");
                }
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => ToolApprovalResult::reject("Run stopped."),
                    answer = decision => answer.unwrap_or_else(|_| ToolApprovalResult::reject("Approval dismissed.")),
                }
            }
        }));
    }
    let mut agent = Agent::new(config).map_err(|_| "Check provider configuration".to_string())?;
    agent.subscribe(move |event| {
        if let AgentEvent::AssistantTextDelta { text, .. } = event {
            let _ = tx.try_send(Update::Text(text.clone()));
        }
    });
    let abort = agent.abort_handle();
    if !matches!(cancel.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
        return Ok(Update::Stopped);
    }
    runtime.block_on(async {
        let task = agent.run(prompt);
        tokio::pin!(task);
        if let std::task::Poll::Ready(result) = futures::poll!(&mut task) {
            return outcome(result);
        }
        let result = tokio::select! {
            biased;
            _ = cancel => {
                abort.abort();
                stop_approval.cancel();
                task.await
            }
            result = &mut task => result,
        };
        outcome(result)
    })
}

fn outcome(result: loccle::AgentRunResult) -> Result<Update, String> {
    match result.status {
        AgentRunStatus::Completed => Ok(Update::Done(result.messages)),
        AgentRunStatus::Aborted => Ok(Update::Stopped),
        _ => Err(
            match loccle::classify_provider_error(result.error.as_deref().unwrap_or_default()) {
                loccle::ProviderErrorClass::Auth => "Provider authentication failed.",
                loccle::ProviderErrorClass::ContextWindowExceeded => {
                    "Conversation too long. Start a new chat."
                }
                _ => "Provider request failed. Check the connection, model, and endpoint.",
            }
            .into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ReadFileModel(&'static str);

    impl AgentModel for ReadFileModel {
        fn stream(&self, request: AgentModelRequest) -> BoxStream<'static, AgentModelEvent> {
            let event = if request
                .messages
                .iter()
                .any(|message| message.role == loccle::AgentMessageRole::Tool)
            {
                AgentModelEvent::TextDelta {
                    text: "Finished".into(),
                }
            } else {
                AgentModelEvent::ToolCallDelta {
                    index: Some(0),
                    tool_call_id: Some("call-1".into()),
                    tool_name: Some("read_files".into()),
                    input_text: None,
                    input: Some(serde_json::json!({"files": [{"path": self.0}]})),
                    metadata: None,
                }
            };
            let reason = if matches!(event, AgentModelEvent::ToolCallDelta { .. }) {
                AgentModelFinishReason::ToolCalls
            } else {
                AgentModelFinishReason::Stop
            };
            stream::iter([
                event,
                AgentModelEvent::Finish {
                    reason,
                    request_id: None,
                    error: None,
                    error_class: None,
                    error_retryable: None,
                },
            ])
            .boxed()
        }
    }

    #[test]
    fn project_read_obeys_approval_and_stop() {
        use std::sync::Arc;
        let workspace = tempfile::tempdir().unwrap();
        let folder = workspace.path().join("project");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("fixture.txt"), "approval fixture contents").unwrap();
        std::fs::write(workspace.path().join("fixture.txt"), "other project data").unwrap();
        for (path, decision) in [
            ("fixture.txt", Some(true)),
            ("fixture.txt", Some(false)),
            ("fixture.txt", None),
            ("../fixture.txt", Some(true)),
        ] {
            let (stop, updates) = launch(
                AgentConfig {
                    model: Some(Arc::new(ReadFileModel(path))),
                    max_iterations: Some(4),
                    ..Default::default()
                },
                "Read fixture.txt".into(),
                Some(folder.clone()),
            )
            .unwrap();
            let Update::Approval(request) = updates.recv_blocking().unwrap() else {
                panic!("Read must ask for approval before executing");
            };
            assert_eq!(request.request.input["files"][0]["path"], path);
            if let Some(allowed) = decision {
                request.respond(allowed);
                let messages = loop {
                    match updates.recv_blocking().unwrap() {
                        Update::Text(_) => {}
                        Update::Done(messages) => break messages,
                        other => panic!("Unexpected tool result: {other:?}"),
                    }
                };
                let result = messages
                    .iter()
                    .find_map(|message| message.tool_results().next())
                    .unwrap();
                let output = result.output.to_string();
                assert_eq!(
                    output.contains("approval fixture contents"),
                    allowed && path == "fixture.txt"
                );
                assert!(!output.contains("other project data"));
            } else {
                stop.send(()).unwrap();
                assert!(matches!(updates.recv_blocking().unwrap(), Update::Stopped));
                drop(request);
            }
        }
    }

    #[test]
    fn streams_and_finishes() {
        let (_stop, events) = start(Provider::Demo, vec![], "Hello 世界".into(), None).unwrap();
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
            let (stop, events) = start(Provider::Demo, vec![], "Stop".into(), None).unwrap();
            if !immediate {
                assert!(matches!(events.recv_blocking(), Ok(Update::Text(_))));
            }
            stop.send(()).unwrap();
            loop {
                let event = events.recv_blocking().expect("missing stop event");
                if !matches!(event, Update::Text(_)) {
                    assert!(matches!(event, Update::Stopped));
                    break;
                }
            }
        }
    }
}
