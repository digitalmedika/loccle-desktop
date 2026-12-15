use crate::artifacts::{Edit, ImageJob, PendingImage};
use crate::{media::MediaJob, provider::Provider};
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
    Image(PendingImage),
    Motion(crate::motion::PendingMotion),
    Office(crate::office::Pending),
    MediaDone(PendingImage),
    Progress(&'static str),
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

#[derive(Default)]
pub enum RunTools {
    #[default]
    None,
    Project(PathBuf),
    Image(ImageJob),
    Motion(crate::motion::Job),
    Office(crate::office::Job),
}

fn configure_image(
    config: &mut AgentConfig,
    job: ImageJob,
    events: async_channel::Sender<Update>,
) -> Result<(), String> {
    config.system_prompt = Some(format!(
        "{}\nCurrent attachment: {} × {} pixels. Call edit_image using only edit parameters.",
        crate::skills::image_instructions()?,
        job.input.width,
        job.input.height,
    ));
    config.max_iterations = Some(8);
    config.tools.push(loccle::create_tool(
        "edit_image",
        "Edit the selected image locally. Use resize, pad, crop, or convert. Return a previewable PNG or JPEG.",
        serde_json::json!({
            "type": "object",
            "required": ["operation"],
            "properties": {
                "operation": {"type":"string","enum":["resize","pad","crop","convert"]},
                "width": {"type":"integer","minimum":1,"maximum":8192},
                "height": {"type":"integer","minimum":1,"maximum":8192},
                "x": {"type":"integer","minimum":0},
                "y": {"type":"integer","minimum":0},
                "background": {"type":"string","description":"Optional #RRGGBB color for pad"},
                "format": {"type":"string","enum":["png","jpeg"]}
            },
            "additionalProperties": false
        }),
        move |edit: Edit, ctx| {
            let job = job.clone();
            let events = events.clone();
            async move {
                let task = tokio::task::spawn_blocking(move || {
                    let file = job.store.edit(&job.input, edit).map_err(|e| e.to_string())?;
                    Ok::<_, String>(PendingImage::new(job.store, file))
                });
                let output = tokio::select! {
                    biased;
                    _ = ctx.cancellation_token.cancelled() => return Err("Image edit stopped.".to_owned()),
                    result = task => result.map_err(|e| e.to_string())??,
                };
                let file = output.file();
                let summary = serde_json::json!({"id":file.id(),"width":file.width,"height":file.height});
                events.try_send(Update::Image(output)).map_err(|_| "The image preview is unavailable.")?;
                Ok::<_, String>(summary)
            }
        },
    ).arced());
    Ok(())
}

// A dedicated channel per run prevents late updates from reaching another chat.
pub fn start(
    provider: Provider,
    history: Vec<AgentMessage>,
    prompt: String,
    tools: RunTools,
) -> std::io::Result<(oneshot::Sender<()>, Receiver<Update>)> {
    let mut config = provider.config().map_err(std::io::Error::other)?;
    config.initial_messages = history;
    let tools = match tools {
        RunTools::Office(_) | RunTools::Image(_) | RunTools::Motion(_)
            if provider.profile().is_none() =>
        {
            return Err(std::io::Error::other(
                "Configure a model with tool calling to use this skill.",
            ));
        }
        RunTools::Project(_) if provider.profile().is_none() => RunTools::None,
        tools => tools,
    };
    launch(config, prompt, tools)
}

pub fn start_media(
    job: MediaJob,
    prompt: String,
) -> std::io::Result<(oneshot::Sender<()>, Receiver<Update>)> {
    let (tx, rx) = async_channel::unbounded();
    let (stop, cancel) = oneshot::channel();
    std::thread::Builder::new()
        .name("loccle-media".into())
        .spawn(move || {
            let outcome = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => {
                    let outcome = runtime.block_on(async {
                        tokio::select! {
                            biased;
                            _ = cancel => Update::Stopped,
                            result = job.execute(prompt, |stage| {
                                let _ = tx.try_send(Update::Progress(stage));
                            }) => result.map_or_else(Update::Error, Update::MediaDone),
                        }
                    });
                    runtime.shutdown_background();
                    outcome
                }
                Err(_) => Update::Error("Could not start the image worker.".into()),
            };
            let _ = tx.try_send(outcome);
        })?;
    Ok((stop, rx))
}

fn launch(
    config: AgentConfig,
    prompt: String,
    tools: RunTools,
) -> std::io::Result<(oneshot::Sender<()>, Receiver<Update>)> {
    let (tx, rx) = async_channel::unbounded();
    let (stop, cancel) = oneshot::channel();
    std::thread::Builder::new()
        .name("loccle-agent".into())
        .spawn(move || {
            let outcome =
                run(config, prompt, tools, cancel, tx.clone()).unwrap_or_else(Update::Error);
            let _ = tx.try_send(outcome);
        })?;
    Ok((stop, rx))
}

fn run(
    mut config: AgentConfig,
    prompt: String,
    tools: RunTools,
    mut cancel: oneshot::Receiver<()>,
    tx: async_channel::Sender<Update>,
) -> Result<Update, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let stop_approval = CancellationToken::new();
    match tools {
        RunTools::None => {}
        RunTools::Image(job) => configure_image(&mut config, job, tx.clone())?,
        RunTools::Motion(job) => job.configure(&mut config, tx.clone())?,
        RunTools::Office(job) => job.configure(&mut config, tx.clone())?,
        RunTools::Project(root) => {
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
    let result = runtime.block_on(async {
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
    });
    runtime.shutdown_background();
    result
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
                RunTools::Project(folder.clone()),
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

    struct EditModel;

    impl AgentModel for EditModel {
        fn stream(&self, request: AgentModelRequest) -> BoxStream<'static, AgentModelEvent> {
            assert_eq!(request.tools.len(), 1);
            assert_eq!(request.tools[0].name, "edit_image");
            assert!(request.system_prompt.unwrap().contains("12 × 6"));
            let has_output = request
                .messages
                .iter()
                .any(|message| message.role == loccle::AgentMessageRole::Tool);
            let (event, reason) = if has_output {
                (
                    AgentModelEvent::TextDelta {
                        text: "Done".into(),
                    },
                    AgentModelFinishReason::Stop,
                )
            } else {
                (
                    AgentModelEvent::ToolCallDelta {
                        index: Some(0),
                        tool_call_id: Some("edit-1".into()),
                        tool_name: Some("edit_image".into()),
                        input_text: None,
                        input: Some(
                            serde_json::json!({"operation":"pad","width":1080,"height":1080}),
                        ),
                        metadata: None,
                    },
                    AgentModelFinishReason::ToolCalls,
                )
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
    fn skill_runs_local_image_tool_and_publishes_result() {
        use crate::artifacts::ImageStore;
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("fixture.png");
        image::RgbaImage::new(12, 6).save(&source).unwrap();
        let store = ImageStore::new(dir.path().join("artifacts"));
        let input = store.import(&source).unwrap();
        let (_stop, updates) = launch(
            AgentConfig {
                model: Some(Arc::new(EditModel)),
                ..Default::default()
            },
            "Pad my image to a square".into(),
            RunTools::Image(ImageJob {
                store: store.clone(),
                input,
            }),
        )
        .unwrap();
        let Update::Image(image) = updates.recv_blocking().unwrap() else {
            panic!("Expected a validated image");
        };
        let output = image.keep();
        assert_eq!((output.width, output.height), (1080, 1080));
        assert!(store.path(&output).exists());
        assert!(matches!(updates.recv_blocking().unwrap(), Update::Text(_)));
        assert!(matches!(updates.recv_blocking().unwrap(), Update::Done(_)));
    }

    struct MotionModel {
        duration_ms: u32,
    }

    impl AgentModel for MotionModel {
        fn stream(&self, request: AgentModelRequest) -> BoxStream<'static, AgentModelEvent> {
            assert_eq!(request.tools.len(), 1);
            assert_eq!(request.tools[0].name, "render_motion");
            let prompt = request.system_prompt.unwrap();
            assert!(prompt.contains("img-1"));
            assert!(prompt.contains("img-2"));
            let has_output = request
                .messages
                .iter()
                .any(|message| message.role == loccle::AgentMessageRole::Tool);
            let (event, reason) = if has_output {
                (
                    AgentModelEvent::TextDelta {
                        text: "Rendered your clip.".into(),
                    },
                    AgentModelFinishReason::Stop,
                )
            } else {
                let half = self.duration_ms / 2;
                (
                    AgentModelEvent::ToolCallDelta {
                        index: Some(0),
                        tool_call_id: Some("motion-1".into()),
                        tool_name: Some("render_motion".into()),
                        input_text: None,
                        input: Some(serde_json::json!({
                            "width": 320,
                            "height": 180,
                            "fps": 24,
                            "format": "mp4",
                            "scenes": [
                                { "duration_ms": half, "image": "img-1", "title": "Launch Reel", "motion": "zoom_in" },
                                { "duration_ms": self.duration_ms - half, "image": "img-2", "transition": "fade", "transition_ms": 400, "motion": "zoom_out" }
                            ]
                        })),
                        metadata: None,
                    },
                    AgentModelFinishReason::ToolCalls,
                )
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
    fn skill_runs_motion_tool_and_stop_removes_partial_files() {
        use crate::{artifacts::ImageStore, motion};
        use std::sync::Arc;

        let dir = tempfile::tempdir().unwrap();
        let image_store = ImageStore::new(dir.path().join("images"));
        let p1 = dir.path().join("a.png");
        let p2 = dir.path().join("b.png");
        image::RgbaImage::from_pixel(64, 36, image::Rgba([200, 40, 40, 255]))
            .save(&p1)
            .unwrap();
        image::RgbaImage::from_pixel(64, 36, image::Rgba([40, 80, 200, 255]))
            .save(&p2)
            .unwrap();
        let images = vec![
            image_store.import(&p1).unwrap(),
            image_store.import(&p2).unwrap(),
        ];

        // 1. Complete 5-second clip run
        let motion_store = motion::Store(dir.path().join("motion-ok"));
        let (_stop, updates) = launch(
            AgentConfig {
                model: Some(Arc::new(MotionModel { duration_ms: 5000 })),
                ..Default::default()
            },
            "Create a 5-second showcase clip".into(),
            RunTools::Motion(motion::Job {
                store: motion_store.clone(),
                image_store: image_store.clone(),
                images: images.clone(),
            }),
        )
        .unwrap();
        let mut published = None;
        let mut saw_progress = false;
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Progress(_) => saw_progress = true,
                Update::Motion(pending) => published = Some(pending.keep(&motion_store).unwrap()),
                Update::Text(_) => {}
                Update::Done(_) => break,
                other => panic!("Unexpected motion update: {other:?}"),
            }
        }
        assert!(saw_progress);
        let clip = published.expect("Expected a validated motion clip");
        assert_eq!(
            (clip.width, clip.height, clip.duration_ms),
            (320, 180, 5000)
        );
        assert!(motion_store.video_path(&clip).is_file());
        assert!(motion_store.preview_path(&clip).is_file());
        assert!(motion_store.poster_path(&clip).is_file());

        // 2. Stop mid-render removes partial files
        let stop_store = motion::Store(dir.path().join("motion-stop"));
        let (stop, updates) = launch(
            AgentConfig {
                model: Some(Arc::new(MotionModel {
                    duration_ms: 30_000,
                })),
                ..Default::default()
            },
            "Render a 30-second clip".into(),
            RunTools::Motion(motion::Job {
                store: stop_store.clone(),
                image_store,
                images,
            }),
        )
        .unwrap();
        let mut stop = Some(stop);
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Progress(stage) => {
                    if stage.contains("Rendering")
                        && let Some(tx) = stop.take()
                    {
                        let _ = tx.send(());
                    }
                }
                Update::Stopped => break,
                Update::Motion(_) => {
                    // If Stop happened to race right at the end, dropping PendingMotion still cleans staging
                }
                Update::Text(_) => {}
                other => panic!("Unexpected stop update: {other:?}"),
            }
        }
        if stop_store.0.exists() {
            assert_eq!(std::fs::read_dir(&stop_store.0).unwrap().count(), 0);
        }
    }

    #[test]
    #[ignore = "Sends a synthetic edit prompt to the configured provider"]
    fn configured_image_skill_smoke() {
        use crate::artifacts::ImageStore;
        let provider = Provider::load();
        assert!(provider.profile().is_some(), "Set provider configuration");
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("synthetic.png");
        image::RgbaImage::new(12, 6).save(&source).unwrap();
        let store = ImageStore::new(dir.path().join("artifacts"));
        let input = store.import(&source).unwrap();
        let (_stop, updates) = start(provider, vec![],
            "Use the image tool to center the attachment on a white 1080 by 1080 canvas, preserving its aspect ratio. Save as PNG.".into(),
            RunTools::Image(ImageJob { store: store.clone(), input }),
        ).unwrap();
        let mut edited = false;
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Image(image) => {
                    let output = image.keep();
                    assert_eq!((output.width, output.height), (1080, 1080));
                    assert!(store.path(&output).is_file());
                    edited = true;
                }
                Update::Text(_) => {}
                Update::Done(_) => break,
                other => panic!("Unexpected edit update: {other:?}"),
            }
        }
        assert!(edited, "Provider did not call edit_image");
    }

    #[test]
    fn streams_and_finishes() {
        let (_stop, events) =
            start(Provider::Demo, vec![], "Hello 世界".into(), RunTools::None).unwrap();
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
            let (stop, events) =
                start(Provider::Demo, vec![], "Stop".into(), RunTools::None).unwrap();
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
