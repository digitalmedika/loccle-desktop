use crate::artifacts::{Edit, ImageJob, PendingImage};
use crate::coding::{self, ApprovalPreview, CodingActivity, CodingMode, FileDiffPreview};
use crate::{media::MediaJob, provider::Provider};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_channel::Receiver;
use futures::{
    StreamExt,
    stream::{self, BoxStream},
};
use loccle::{
    Agent, AgentConfig, AgentEvent, AgentMessage, AgentModel, AgentModelEvent,
    AgentModelFinishReason, AgentModelRequest, AgentRunStatus, AgentRuntimeHooks,
    ToolApprovalRequest, ToolApprovalResult, ToolPolicy,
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
    OpenPreview(String),
    ReviewFrame(String, Vec<u8>),
    Text(String),
    Done(Vec<AgentMessage>),
    Approval(Approval),
    Image(PendingImage),
    Motion(crate::motion::PendingMotion),
    Office(crate::office::Pending),
    Presentation(crate::presentation::PendingDeck),
    Coding(CodingActivity),
    Browser(crate::browser::BrowserActivity),
    MediaDone(PendingImage),
    Progress(&'static str),
    Stopped,
    Error(String),
}

#[derive(Debug)]
pub struct Approval {
    #[cfg_attr(not(test), allow(dead_code))]
    pub request: ToolApprovalRequest,
    pub preview: ApprovalPreview,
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
    CodingChat,
    Coding(coding::Job),
    Browser(crate::browser::Job),
    Image(ImageJob),
    Motion(crate::motion::Job),
    Office(crate::office::Job),
    Presentation(crate::presentation::Job),
}

const DEFAULT_CODING_MAX_ITERATIONS: u32 = 200;

fn coding_max_iterations() -> u32 {
    crate::provider::environment_values()
        .ok()
        .and_then(|mut get| get("LOCCLE_MAX_ITERATIONS"))
        .or_else(|| std::env::var("LOCCLE_MAX_ITERATIONS").ok())
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_CODING_MAX_ITERATIONS)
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
    config.max_iterations = Some(12);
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

fn configure_attached_image(config: &mut AgentConfig, job: ImageJob) {
    let note = format!(
        "The user attached an image to this message: {} ({} × {} px). Call `read_attached_image` to inspect the image visually before answering.",
        job.input.name, job.input.width, job.input.height
    );
    config.system_prompt = Some(match config.system_prompt.take() {
        Some(existing) if !existing.trim().is_empty() => format!("{existing}\n\n{note}"),
        _ => note,
    });
    config
        .tool_policies
        .insert("read_attached_image".into(), ToolPolicy::auto_approved());
    config.tools.push(
        loccle::create_tool(
            "read_attached_image",
            "Read the image attached by the user to the current message so you can inspect it visually.",
            serde_json::json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            move |_args: serde_json::Value, _ctx| {
                let job = job.clone();
                async move {
                    let (bytes, mime, _) = tokio::task::spawn_blocking(move || {
                        job.store
                            .read_upload(&job.input)
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())??;
                    use base64::Engine as _;
                    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
                    Ok::<_, String>(serde_json::json!([
                        {
                            "type": "text",
                            "text": format!("Attached image loaded ({mime}).")
                        },
                        {
                            "type": "image",
                            "mediaType": mime,
                            "data": encoded
                        }
                    ]))
                }
            },
        )
        .arced(),
    );
}

#[derive(Clone, Default)]
pub struct DesignNotesContext {
    pub notes: Vec<crate::design_review::DesignNote>,
    pub store: Option<crate::artifacts::ImageStore>,
}

fn configure_design_notes(config: &mut AgentConfig, ctx: DesignNotesContext) {
    if ctx.notes.is_empty() {
        return;
    }
    let mut section = crate::design_review::format_notes_for_agent(&ctx.notes);
    let snapshots: Vec<(usize, String, crate::artifacts::ImageFile)> = ctx
        .notes
        .iter()
        .enumerate()
        .filter_map(|(i, note)| Some((i + 1, note.display_header(), note.snapshot.clone()?)))
        .collect();
    if !snapshots.is_empty()
        && let Some(store) = ctx.store
    {
        config
            .tool_context_metadata
            .get_or_insert_default()
            .insert("modelSupportsImages".into(), true.into());
        section.push_str(
            "\n\nCropped element screenshot(s) are available for the attached UI notes. Call `read_ui_note_snapshots` to visually inspect them alongside the element context above.",
        );
        config
            .tool_policies
            .insert("read_ui_note_snapshots".into(), ToolPolicy::auto_approved());
        config.tools.push(
            loccle::create_tool(
                "read_ui_note_snapshots",
                "Read the cropped element screenshot(s) captured for the user's attached UI notes.",
                serde_json::json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }),
                move |_args: serde_json::Value, _ctx| {
                    let store = store.clone();
                    let snapshots = snapshots.clone();
                    async move {
                        let items = tokio::task::spawn_blocking(move || {
                            use base64::Engine as _;
                            let mut parts = Vec::new();
                            for (num, header, file) in snapshots {
                                match store.read_upload(&file) {
                                    Ok((bytes, mime, _)) => {
                                        let encoded =
                                            base64::engine::general_purpose::STANDARD.encode(bytes);
                                        parts.push(serde_json::json!({
                                            "type": "text",
                                            "text": format!("UI Note #{num} — {header}")
                                        }));
                                        parts.push(serde_json::json!({
                                            "type": "image",
                                            "mediaType": mime,
                                            "data": encoded
                                        }));
                                    }
                                    Err(err) => {
                                        parts.push(serde_json::json!({
                                            "type": "text",
                                            "text": format!("UI Note #{num} — snapshot unavailable ({err})")
                                        }));
                                    }
                                }
                            }
                            parts
                        })
                        .await
                        .map_err(|e| e.to_string())?;
                        Ok::<_, String>(serde_json::Value::Array(items))
                    }
                },
            )
            .arced(),
        );
    }
    config.system_prompt = Some(match config.system_prompt.take() {
        Some(existing) if !existing.trim().is_empty() => format!("{existing}\n\n{section}"),
        _ => section,
    });
}

// A dedicated channel per run prevents late updates from reaching another chat.
pub fn start(
    provider: Provider,
    history: Vec<AgentMessage>,
    prompt: String,
    tools: RunTools,
) -> std::io::Result<(oneshot::Sender<()>, Receiver<Update>)> {
    start_with_context(provider, history, prompt, tools, None, None)
}

pub fn start_with_context(
    provider: Provider,
    history: Vec<AgentMessage>,
    prompt: String,
    tools: RunTools,
    attached_image: Option<ImageJob>,
    design_notes: Option<DesignNotesContext>,
) -> std::io::Result<(oneshot::Sender<()>, Receiver<Update>)> {
    let mut config = provider.config().map_err(std::io::Error::other)?;
    config.initial_messages = history;
    let is_demo = !provider.is_configured();
    let tools = match tools {
        RunTools::Office(_)
        | RunTools::Image(_)
        | RunTools::Motion(_)
        | RunTools::Presentation(_)
        | RunTools::Coding(_)
        | RunTools::Browser(_)
            if is_demo =>
        {
            return Err(std::io::Error::other(
                "Configure a model with tool calling to use this skill.",
            ));
        }
        RunTools::Project(_) if is_demo => RunTools::None,
        tools => tools,
    };
    let attached_image = if is_demo { None } else { attached_image };
    let design_notes = if is_demo { None } else { design_notes };
    launch_with_image(config, prompt, tools, attached_image, design_notes)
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

#[cfg(test)]
fn launch(
    config: AgentConfig,
    prompt: String,
    tools: RunTools,
) -> std::io::Result<(oneshot::Sender<()>, Receiver<Update>)> {
    launch_with_image(config, prompt, tools, None, None)
}

fn launch_with_image(
    config: AgentConfig,
    prompt: String,
    tools: RunTools,
    attached_image: Option<ImageJob>,
    design_notes: Option<DesignNotesContext>,
) -> std::io::Result<(oneshot::Sender<()>, Receiver<Update>)> {
    let (tx, rx) = async_channel::unbounded();
    let (stop, cancel) = oneshot::channel();
    std::thread::Builder::new()
        .name("loccle-agent".into())
        .spawn(move || {
            let outcome = run(
                config,
                prompt,
                tools,
                attached_image,
                design_notes,
                cancel,
                tx.clone(),
            )
            .unwrap_or_else(Update::Error);
            let _ = tx.try_send(outcome);
        })?;
    Ok((stop, rx))
}

fn run(
    mut config: AgentConfig,
    prompt: String,
    tools: RunTools,
    attached_image: Option<ImageJob>,
    design_notes: Option<DesignNotesContext>,
    mut cancel: oneshot::Receiver<()>,
    tx: async_channel::Sender<Update>,
) -> Result<Update, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let stop_approval = CancellationToken::new();
    let pending_diffs: Arc<Mutex<HashMap<String, Vec<FileDiffPreview>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let rejected_calls: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
    let mut coding_mode = false;
    let mut browser_mode = false;
    let mut browser_image_store: Option<crate::artifacts::ImageStore> = None;
    match tools {
        RunTools::None => {}
        RunTools::CodingChat => {
            config.system_prompt = Some(crate::skills::coding_instructions()?);
        }
        RunTools::Image(job) => configure_image(&mut config, job, tx.clone())?,
        RunTools::Motion(job) => job.configure(&mut config, tx.clone())?,
        RunTools::Office(job) => job.configure(&mut config, tx.clone())?,
        RunTools::Presentation(job) => job.configure(&mut config, tx.clone())?,
        RunTools::Project(root) => {
            let root = root
                .canonicalize()
                .map_err(|e| format!("Cannot access project folder: {e}"))?;
            config.cwd = Some(root.clone());
            config.tools.push(
                loccle::core::read_files_tool_with_options(
                    loccle::core::FsToolOptions::workspace_only(),
                )
                .arced(),
            );
            config
                .tool_policies
                .insert("read_files".into(), ToolPolicy::require_approval());
            let events = tx.clone();
            let stop = stop_approval.clone();
            config.request_tool_approval = Some(loccle::approval_handler(move |request| {
                let events = events.clone();
                let stop = stop.clone();
                let root = root.clone();
                async move {
                    let preview =
                        coding::preview_approval(&request.tool_name, &request.input, &root);
                    let (reply, decision) = oneshot::channel();
                    if events
                        .try_send(Update::Approval(Approval {
                            request,
                            preview,
                            reply,
                        }))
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
        RunTools::Coding(job) => {
            coding_mode = true;
            let root = job
                .root
                .canonicalize()
                .map_err(|e| format!("Cannot access project folder: {e}"))?;
            if !root.is_dir() {
                return Err("Project folder unavailable.".into());
            }
            config.cwd = Some(root.clone());
            config.system_prompt = Some(format!(
                "{}\n\n{}\n\n{}",
                crate::skills::coding_instructions()?,
                job.mode.system_prompt_addon(),
                coding::workspace_context(&root)
            ));
            config.max_iterations = Some(coding_max_iterations());
            let fs_opts = loccle::core::FsToolOptions::workspace_only();
            config
                .tools
                .push(loccle::core::read_files_tool_with_options(fs_opts.clone()).arced());
            config
                .tools
                .push(loccle::core::search_codebase_tool().arced());
            if job.mode != CodingMode::Plan {
                config
                    .tools
                    .push(loccle::core::apply_patch_tool_with_options(fs_opts).arced());
                config.tools.push(loccle::core::run_commands_tool().arced());
            }
            config.tool_policies = job.mode.tool_policies();
            if job.mode != CodingMode::Plan {
                if let Some(page) = job.review_page {
                    crate::design_review::configure(&mut config, root.clone(), page, tx.clone());
                }
                if let Some(store) = job.visual_review {
                    crate::design_review::visual::configure(
                        &mut config,
                        root.clone(),
                        &prompt,
                        Some((store, tx.clone())),
                    );
                }
            }

            // Capture exact pre-edit diffs right before apply_patch runs (works in AUTO, VIBE, and SAFE modes).
            let hook_diffs = Arc::clone(&pending_diffs);
            let hook_root = root.clone();
            config.hooks = Some(AgentRuntimeHooks::new().on_before_tool(move |ctx| {
                let hook_diffs = Arc::clone(&hook_diffs);
                let hook_root = hook_root.clone();
                async move {
                    if ctx.tool.name() == "apply_patch" {
                        let diffs = coding::preview_apply_patch(&ctx.input, &hook_root);
                        hook_diffs
                            .lock()
                            .unwrap()
                            .insert(ctx.tool_call.tool_call_id.clone(), diffs);
                    }
                    None
                }
            }));

            if job.checkpoints
                && coding::is_git_repo(&root)
                && let Ok(record) = coding::create_checkpoint(&root)
            {
                let _ = tx.try_send(Update::Coding(CodingActivity::Checkpoint(record)));
            }

            let events = tx.clone();
            let stop = stop_approval.clone();
            let diffs_map = Arc::clone(&pending_diffs);
            let rejected_set = Arc::clone(&rejected_calls);
            config.request_tool_approval = Some(loccle::approval_handler(move |request| {
                let events = events.clone();
                let stop = stop.clone();
                let root = root.clone();
                let diffs_map = Arc::clone(&diffs_map);
                let rejected_set = Arc::clone(&rejected_set);
                async move {
                    let call_id = request.tool_call_id.clone();
                    let tool_name = request.tool_name.clone();
                    let preview = coding::preview_approval(&tool_name, &request.input, &root);
                    let saved_diffs = match &preview {
                        ApprovalPreview::ApplyPatch { diffs, .. } => Some(diffs.clone()),
                        _ => None,
                    };
                    let patch_paths = (tool_name == "apply_patch")
                        .then(|| coding::extract_patch_paths(&request.input));
                    let cmd_list = (tool_name == "run_commands")
                        .then(|| coding::extract_run_commands(&request.input));

                    let (reply, decision) = oneshot::channel();
                    if events
                        .try_send(Update::Approval(Approval {
                            request,
                            preview,
                            reply,
                        }))
                        .is_err()
                    {
                        return ToolApprovalResult::reject("Approval dialog is unavailable.");
                    }
                    let result = tokio::select! {
                        biased;
                        _ = stop.cancelled() => ToolApprovalResult::reject("Run stopped."),
                        answer = decision => answer.unwrap_or_else(|_| ToolApprovalResult::reject("Approval dismissed.")),
                    };
                    if result.approved {
                        if let Some(diffs) = saved_diffs {
                            diffs_map.lock().unwrap().insert(call_id, diffs);
                        }
                    } else if !stop.is_cancelled() {
                        rejected_set.lock().unwrap().insert(call_id);
                        if let Some(paths) = patch_paths {
                            let _ = events
                                .try_send(Update::Coding(CodingActivity::PatchRejected { paths }));
                        } else if let Some(commands) = cmd_list {
                            let _ =
                                events.try_send(Update::Coding(CodingActivity::CommandRejected {
                                    commands,
                                }));
                        }
                    }
                    result
                }
            }));
        }
        RunTools::Browser(job) => {
            browser_mode = true;
            browser_image_store = job.image_store.clone();
            config.system_prompt = Some(crate::skills::browser_instructions()?);
            config.max_iterations = Some(crate::browser::max_iterations());
            if job.screenshots {
                config
                    .tool_context_metadata
                    .get_or_insert_with(serde_json::Map::new)
                    .insert("modelSupportsImages".into(), true.into());
            }
            config.tools.push(
                loccle::core::browser_action_tool_with_options(loccle::core::BrowserOptions {
                    executable_path: job.executable_path.clone(),
                    headless: job.headless,
                    timeout: crate::browser::default_timeout(),
                })
                .arced(),
            );
            config.tool_policies.insert(
                "browser_action".into(),
                if job.auto_approve {
                    ToolPolicy::auto_approved()
                } else {
                    ToolPolicy::require_approval()
                },
            );
            if !job.auto_approve {
                let events = tx.clone();
                let stop = stop_approval.clone();
                let rejected_set = Arc::clone(&rejected_calls);
                config.request_tool_approval = Some(loccle::approval_handler(move |request| {
                    let events = events.clone();
                    let stop = stop.clone();
                    let rejected_set = Arc::clone(&rejected_set);
                    async move {
                        let call_id = request.tool_call_id.clone();
                        let (action, detail) = crate::browser::describe_action(&request.input);
                        let preview = coding::preview_approval(
                            &request.tool_name,
                            &request.input,
                            std::path::Path::new(""),
                        );
                        let (reply, decision) = oneshot::channel();
                        if events
                            .try_send(Update::Approval(Approval {
                                request,
                                preview,
                                reply,
                            }))
                            .is_err()
                        {
                            return ToolApprovalResult::reject("Approval dialog is unavailable.");
                        }
                        let result = tokio::select! {
                            biased;
                            _ = stop.cancelled() => ToolApprovalResult::reject("Run stopped."),
                            answer = decision => answer.unwrap_or_else(|_| ToolApprovalResult::reject("Approval dismissed.")),
                        };
                        if !result.approved && !stop.is_cancelled() {
                            rejected_set.lock().unwrap().insert(call_id);
                            let _ = events.try_send(Update::Browser(
                                crate::browser::BrowserActivity::Rejected { action, detail },
                            ));
                        }
                        result
                    }
                }));
            }
        }
    }
    if let Some(image_job) = attached_image {
        configure_attached_image(&mut config, image_job);
    }
    if let Some(notes_ctx) = design_notes {
        configure_design_notes(&mut config, notes_ctx);
    }
    let mut agent = Agent::new(config).map_err(|_| "Check provider configuration".to_string())?;
    let sub_diffs = Arc::clone(&pending_diffs);
    let sub_rejected = Arc::clone(&rejected_calls);
    agent.subscribe(move |event| match event {
        AgentEvent::AssistantTextDelta { text, .. } => {
            let _ = tx.try_send(Update::Text(text.clone()));
        }
        AgentEvent::ToolStarted { tool_call, .. } => {
            let stage = match tool_call.tool_name.as_str() {
                "read_files" => "Reading project files…",
                "search_codebase" => "Searching codebase…",
                "apply_patch" => "Applying patch…",
                "run_commands" => "Running command…",
                "open_web_preview" => "Opening Browser…",
                "verify_web_design" => "Checking web design in Chrome…",
                "browser_action" => crate::browser::progress_label(&tool_call.input),
                "edit_image" => "Editing image…",
                "edit_office" => "Updating document…",
                "render_motion" => "Rendering motion clip…",
                "create_presentation" => "Generating PowerPoint deck…",
                "read_attached_image" => "Inspecting attached image…",
                "read_ui_note_snapshots" => "Inspecting UI note snapshots…",
                _ => "Running tool…",
            };
            let _ = tx.try_send(Update::Progress(stage));
        }
        AgentEvent::ToolFinished {
            tool_call, message, ..
        } if browser_mode => {
            if sub_rejected.lock().unwrap().remove(&tool_call.tool_call_id) {
                return;
            }
            if tool_call.tool_name == "browser_action" {
                let result = message.tool_results().next();
                let output = result.map(|r| &r.output);
                let is_error = result.and_then(|r| r.is_error).unwrap_or(false);
                let activity = crate::browser::parse_tool_result(
                    &tool_call.input,
                    output,
                    is_error,
                    browser_image_store.as_ref(),
                );
                let _ = tx.try_send(Update::Browser(activity));
            }
            let _ = tx.try_send(Update::Progress("Thinking…"));
        }
        AgentEvent::ToolFinished {
            tool_call, message, ..
        } if coding_mode => {
            if sub_rejected.lock().unwrap().remove(&tool_call.tool_call_id) {
                return;
            }
            let output = message.tool_results().next().map(|r| &r.output);
            match tool_call.tool_name.as_str() {
                "apply_patch" => {
                    let diffs = sub_diffs
                        .lock()
                        .unwrap()
                        .remove(&tool_call.tool_call_id)
                        .unwrap_or_default();
                    let outcome = output.map_or_else(
                        || Err("Patch produced no result.".to_owned()),
                        coding::parse_patch_outcome,
                    );
                    match outcome {
                        Ok(()) => {
                            let _ =
                                tx.try_send(Update::Coding(CodingActivity::PatchApplied { diffs }));
                        }
                        Err(error) => {
                            let paths = coding::extract_patch_paths(&tool_call.input);
                            let _ = tx.try_send(Update::Coding(CodingActivity::PatchFailed {
                                paths,
                                error,
                            }));
                        }
                    }
                }
                "run_commands" => {
                    if let Some(output) = output {
                        let runs = coding::parse_command_outcomes(output);
                        if !runs.is_empty() {
                            let _ = tx.try_send(Update::Coding(CodingActivity::CommandRuns(runs)));
                        }
                    }
                }
                _ => {}
            }
            let _ = tx.try_send(Update::Progress("Thinking…"));
        }
        _ => {}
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

fn format_failure(raw: &str) -> String {
    if raw.contains("maxIterations") {
        return format!(
            "Reached the maximum step limit ({}). Send a follow-up message to continue.",
            raw.split('(')
                .nth(1)
                .and_then(|s| s.split(')').next())
                .unwrap_or("limit")
        );
    }
    if crate::billing::is_budget_exceeded_error(raw) {
        return "Saldo Loccle Cloud Anda telah habis. Buka Settings → Loccle Cloud untuk Top Up QRIS, atau beralih ke Settings → BYOK.".into();
    }
    match loccle::classify_provider_error(raw) {
        loccle::ProviderErrorClass::Auth => "Provider authentication failed.",
        loccle::ProviderErrorClass::ContextWindowExceeded => {
            "Conversation too long. Start a new chat."
        }
        _ => "Provider request failed. Check the connection, model, and endpoint.",
    }
    .into()
}

fn outcome(result: loccle::AgentRunResult) -> Result<Update, String> {
    match result.status {
        AgentRunStatus::Completed => Ok(Update::Done(result.messages)),
        AgentRunStatus::Aborted => Ok(Update::Stopped),
        _ => Err(format_failure(result.error.as_deref().unwrap_or_default())),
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
                        Update::Text(_) | Update::Progress(_) => {}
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
                loop {
                    match updates.recv_blocking().unwrap() {
                        Update::Progress(_) => {}
                        Update::Stopped => break,
                        other => panic!("Expected Stopped, got {other:?}"),
                    }
                }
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
        let image = loop {
            match updates.recv_blocking().unwrap() {
                Update::Progress(_) => {}
                Update::Image(image) => break image,
                other => panic!("Expected a validated image, got {other:?}"),
            }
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

    struct CodingWorkflowModel {
        patch_target: String,
        run_check: bool,
    }

    impl AgentModel for CodingWorkflowModel {
        fn stream(&self, request: AgentModelRequest) -> BoxStream<'static, AgentModelEvent> {
            let tool_turns = request
                .messages
                .iter()
                .filter(|m| m.role == loccle::AgentMessageRole::Tool)
                .count();
            let (event, reason) = match tool_turns {
                0 => {
                    let patch = format!(
                        "*** Begin Patch\n*** Update File: {}\n@@\n-old value\n+new value\n*** End Patch",
                        self.patch_target
                    );
                    (
                        AgentModelEvent::ToolCallDelta {
                            index: Some(0),
                            tool_call_id: Some("patch-1".into()),
                            tool_name: Some("apply_patch".into()),
                            input_text: None,
                            input: Some(serde_json::json!({ "input": patch })),
                            metadata: None,
                        },
                        AgentModelFinishReason::ToolCalls,
                    )
                }
                1 if self.run_check => (
                    AgentModelEvent::ToolCallDelta {
                        index: Some(0),
                        tool_call_id: Some("cmd-1".into()),
                        tool_name: Some("run_commands".into()),
                        input_text: None,
                        input: Some(serde_json::json!({
                            "commands": [if cfg!(windows) {
                                "type app.txt && echo TESTS PASSED"
                            } else {
                                "cat app.txt && echo TESTS PASSED"
                            }]
                        })),
                        metadata: None,
                    },
                    AgentModelFinishReason::ToolCalls,
                ),
                _ => (
                    AgentModelEvent::TextDelta {
                        text: "Workflow complete.".into(),
                    },
                    AgentModelFinishReason::Stop,
                ),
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
    fn coding_reject_keeps_files_approve_applies_patch_runs_tests_and_restores_checkpoint() {
        use std::process::{Command, Stdio};
        use std::sync::Arc;

        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("repo");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("app.txt"), "old value\n").unwrap();
        std::fs::write(dir.path().join("outside.txt"), "old value\n").unwrap();

        // Initialize Git repo for optional checkpoint testing
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(&project)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@loccle.local")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@loccle.local")
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(status.success());
        };
        git(&["init"]);
        git(&["config", "core.autocrlf", "false"]);
        git(&["add", "."]);
        git(&["commit", "-m", "init"]);

        // 1. Rejecting a patch leaves files unchanged
        let (_stop, updates) = launch(
            AgentConfig {
                model: Some(Arc::new(CodingWorkflowModel {
                    patch_target: "app.txt".into(),
                    run_check: false,
                })),
                ..Default::default()
            },
            "Update app.txt".into(),
            RunTools::Coding(coding::Job {
                root: project.clone(),
                mode: CodingMode::Safe,
                review_page: None,
                visual_review: None,
                checkpoints: false,
            }),
        )
        .unwrap();
        let mut saw_rejected = false;
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Approval(approval) => {
                    assert_eq!(approval.request.tool_name, "apply_patch");
                    assert!(matches!(
                        approval.preview,
                        ApprovalPreview::ApplyPatch {
                            outside_cwd: false,
                            ..
                        }
                    ));
                    approval.respond(false);
                }
                Update::Coding(CodingActivity::PatchRejected { paths }) => {
                    assert_eq!(paths, vec!["app.txt"]);
                    saw_rejected = true;
                }
                Update::Progress(_) | Update::Text(_) => {}
                Update::Done(_) => break,
                other => panic!("Unexpected coding reject update: {other:?}"),
            }
        }
        assert!(saw_rejected);
        assert_eq!(
            std::fs::read_to_string(project.join("app.txt")).unwrap(),
            "old value\n"
        );

        // 2. Approving patch + command applies reviewed changes, captures checkpoint, and shows test results
        let (_stop, updates) = launch(
            AgentConfig {
                model: Some(Arc::new(CodingWorkflowModel {
                    patch_target: "app.txt".into(),
                    run_check: true,
                })),
                ..Default::default()
            },
            "Update app.txt and verify".into(),
            RunTools::Coding(coding::Job {
                root: project.clone(),
                mode: CodingMode::Safe,
                review_page: None,
                visual_review: None,
                checkpoints: true,
            }),
        )
        .unwrap();
        let mut checkpoint = None;
        let mut applied_diffs = Vec::new();
        let mut cmd_outcomes = Vec::new();
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Coding(CodingActivity::Checkpoint(ckpt)) => checkpoint = Some(ckpt),
                Update::Approval(approval) => {
                    match approval.request.tool_name.as_str() {
                        "apply_patch" => {
                            let ApprovalPreview::ApplyPatch {
                                diffs, outside_cwd, ..
                            } = &approval.preview
                            else {
                                panic!("Expected ApplyPatch preview");
                            };
                            assert!(!outside_cwd);
                            assert_eq!(diffs.len(), 1);
                            assert!(diffs[0].unified_diff.contains("+new value"));
                        }
                        "run_commands" => {
                            let ApprovalPreview::RunCommands { commands } = &approval.preview
                            else {
                                panic!("Expected RunCommands preview");
                            };
                            assert_eq!(commands.len(), 1);
                        }
                        other => panic!("Unexpected approval tool: {other}"),
                    }
                    approval.respond(true);
                }
                Update::Coding(CodingActivity::PatchApplied { diffs }) => {
                    applied_diffs = diffs;
                }
                Update::Coding(CodingActivity::CommandRuns(runs)) => {
                    cmd_outcomes = runs;
                }
                Update::Progress(_) | Update::Text(_) => {}
                Update::Done(_) => break,
                other => panic!("Unexpected coding approve update: {other:?}"),
            }
        }
        assert_eq!(
            std::fs::read_to_string(project.join("app.txt")).unwrap(),
            "new value\n"
        );
        assert_eq!(applied_diffs.len(), 1);
        assert_eq!((applied_diffs[0].added, applied_diffs[0].removed), (1, 1));
        assert_eq!(cmd_outcomes.len(), 1);
        assert!(cmd_outcomes[0].success, "{:?}", cmd_outcomes[0]);
        assert!(cmd_outcomes[0].output.contains("new value"));
        assert!(cmd_outcomes[0].output.contains("TESTS PASSED"));

        // Restoring the checkpoint rewinds the workspace back to pre-turn state
        let ckpt = checkpoint.expect("Expected Git checkpoint");
        coding::restore_checkpoint(&project, &ckpt).unwrap();
        assert_eq!(
            std::fs::read_to_string(project.join("app.txt")).unwrap(),
            "old value\n"
        );

        // 3. Patch targeting outside workspace is flagged and blocked by PathScope::WorkspaceOnly
        let (_stop, updates) = launch(
            AgentConfig {
                model: Some(Arc::new(CodingWorkflowModel {
                    patch_target: "../outside.txt".into(),
                    run_check: false,
                })),
                ..Default::default()
            },
            "Edit outside file".into(),
            RunTools::Coding(coding::Job {
                root: project.clone(),
                mode: CodingMode::Safe,
                review_page: None,
                visual_review: None,
                checkpoints: false,
            }),
        )
        .unwrap();
        let mut saw_failed = false;
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Approval(approval) => {
                    assert!(matches!(
                        approval.preview,
                        ApprovalPreview::ApplyPatch {
                            outside_cwd: true,
                            ..
                        }
                    ));
                    approval.respond(true);
                }
                Update::Coding(CodingActivity::PatchFailed { .. }) => saw_failed = true,
                Update::Progress(_) | Update::Text(_) => {}
                Update::Done(_) => break,
                other => panic!("Unexpected outside-cwd update: {other:?}"),
            }
        }
        assert!(saw_failed);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("outside.txt")).unwrap(),
            "old value\n"
        );

        // 4. Standalone Chat coding mode registers zero tools
        struct AssertNoToolsModel;
        impl AgentModel for AssertNoToolsModel {
            fn stream(&self, request: AgentModelRequest) -> BoxStream<'static, AgentModelEvent> {
                assert!(request.tools.is_empty());
                assert!(request.system_prompt.unwrap().contains("standalone Chat"));
                stream::iter([
                    AgentModelEvent::TextDelta {
                        text: "Example code".into(),
                    },
                    AgentModelEvent::Finish {
                        reason: AgentModelFinishReason::Stop,
                        request_id: None,
                        error: None,
                        error_class: None,
                        error_retryable: None,
                    },
                ])
                .boxed()
            }
        }
        let (_stop, updates) = launch(
            AgentConfig {
                model: Some(Arc::new(AssertNoToolsModel)),
                ..Default::default()
            },
            "Explain ownership".into(),
            RunTools::CodingChat,
        )
        .unwrap();
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Text(_) => {}
                Update::Done(_) => break,
                other => panic!("Unexpected chat coding update: {other:?}"),
            }
        }
        // 5. AUTO (default) runs patch and command without prompting, VIBE auto-patches and asks shell, PLAN is read-only
        assert_eq!(CodingMode::default(), CodingMode::Auto);
        let (_stop, updates) = launch(
            AgentConfig {
                model: Some(Arc::new(CodingWorkflowModel {
                    patch_target: "app.txt".into(),
                    run_check: true,
                })),
                ..Default::default()
            },
            "Update app.txt autonomously".into(),
            RunTools::Coding(coding::Job {
                root: project.clone(),
                mode: CodingMode::Auto,
                review_page: None,
                visual_review: None,
                checkpoints: false,
            }),
        )
        .unwrap();
        let mut auto_diffs = Vec::new();
        let mut auto_runs = Vec::new();
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Approval(a) => {
                    panic!("AUTO mode should not prompt for {}", a.request.tool_name)
                }
                Update::Coding(CodingActivity::PatchApplied { diffs }) => auto_diffs = diffs,
                Update::Coding(CodingActivity::CommandRuns(runs)) => auto_runs = runs,
                Update::Progress(_) | Update::Text(_) => {}
                Update::Done(_) => break,
                other => panic!("Unexpected AUTO update: {other:?}"),
            }
        }
        assert_eq!(
            std::fs::read_to_string(project.join("app.txt")).unwrap(),
            "new value\n"
        );
        assert_eq!(auto_diffs.len(), 1);
        assert!(auto_diffs[0].unified_diff.contains("+new value"));
        assert_eq!(auto_runs.len(), 1);
        assert!(auto_runs[0].success);

        // Reset app.txt and verify VIBE auto-patches but asks before run_commands
        std::fs::write(project.join("app.txt"), "old value\n").unwrap();
        let (_stop, updates) = launch(
            AgentConfig {
                model: Some(Arc::new(CodingWorkflowModel {
                    patch_target: "app.txt".into(),
                    run_check: true,
                })),
                ..Default::default()
            },
            "Update in VIBE mode".into(),
            RunTools::Coding(coding::Job {
                root: project.clone(),
                mode: CodingMode::Vibe,
                review_page: None,
                visual_review: None,
                checkpoints: false,
            }),
        )
        .unwrap();
        let mut vibe_asked_shell = false;
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Approval(approval) => {
                    assert_eq!(approval.request.tool_name, "run_commands");
                    vibe_asked_shell = true;
                    approval.respond(true);
                }
                Update::Coding(_) | Update::Progress(_) | Update::Text(_) => {}
                Update::Done(_) => break,
                other => panic!("Unexpected VIBE update: {other:?}"),
            }
        }
        assert!(vibe_asked_shell);

        // PLAN mode exposes only read/search tools (no apply_patch or run_commands)
        struct AssertPlanToolsModel;
        impl AgentModel for AssertPlanToolsModel {
            fn stream(&self, request: AgentModelRequest) -> BoxStream<'static, AgentModelEvent> {
                let names: Vec<&str> = request.tools.iter().map(|t| t.name.as_str()).collect();
                assert!(names.contains(&"read_files"));
                assert!(names.contains(&"search_codebase"));
                assert!(!names.contains(&"apply_patch"));
                assert!(!names.contains(&"run_commands"));
                stream::iter([
                    AgentModelEvent::TextDelta {
                        text: "Plan ready.".into(),
                    },
                    AgentModelEvent::Finish {
                        reason: AgentModelFinishReason::Stop,
                        request_id: None,
                        error: None,
                        error_class: None,
                        error_retryable: None,
                    },
                ])
                .boxed()
            }
        }
        let (_stop, updates) = launch(
            AgentConfig {
                model: Some(Arc::new(AssertPlanToolsModel)),
                ..Default::default()
            },
            "Plan the refactor".into(),
            RunTools::Coding(coding::Job {
                root: project,
                mode: CodingMode::Plan,
                review_page: None,
                visual_review: None,
                checkpoints: false,
            }),
        )
        .unwrap();
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Progress(_) | Update::Text(_) => {}
                Update::Done(_) => break,
                other => panic!("Unexpected PLAN update: {other:?}"),
            }
        }
    }

    #[test]
    fn skill_runs_powerpoint_tool_and_publishes_validated_deck() {
        use crate::presentation::{self, DeckTheme};
        use std::sync::Arc;

        struct DeckModel;
        impl AgentModel for DeckModel {
            fn stream(&self, request: AgentModelRequest) -> BoxStream<'static, AgentModelEvent> {
                assert_eq!(request.tools.len(), 1);
                assert_eq!(request.tools[0].name, "create_presentation");
                assert!(request.system_prompt.unwrap().contains("emerald"));
                let has_output = request
                    .messages
                    .iter()
                    .any(|m| m.role == loccle::AgentMessageRole::Tool);
                let (event, reason) = if has_output {
                    (
                        AgentModelEvent::TextDelta {
                            text: "Created your presentation.".into(),
                        },
                        AgentModelFinishReason::Stop,
                    )
                } else {
                    (
                        AgentModelEvent::ToolCallDelta {
                            index: Some(0),
                            tool_call_id: Some("deck-1".into()),
                            tool_name: Some("create_presentation".into()),
                            input_text: None,
                            input: Some(serde_json::json!({
                                "title": "Launch Overview",
                                "theme": "emerald",
                                "slides": [
                                    { "layout": "title", "title": "Launch Overview", "subtitle": "2026" },
                                    { "layout": "bullets", "title": "Highlights", "bullets": ["Fast", "Local"] }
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

        let dir = tempfile::tempdir().unwrap();
        let store = presentation::Store(dir.path().join("presentations"));
        let (_stop, updates) = launch(
            AgentConfig {
                model: Some(Arc::new(DeckModel)),
                ..Default::default()
            },
            "Create a 2-slide overview".into(),
            RunTools::Presentation(presentation::Job {
                store: store.clone(),
                preferred_theme: DeckTheme::Emerald,
            }),
        )
        .unwrap();
        let mut published = None;
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Progress(_) | Update::Text(_) => {}
                Update::Presentation(pending) => {
                    published = Some(pending.keep(&store).unwrap());
                }
                Update::Done(_) => break,
                other => panic!("Unexpected presentation update: {other:?}"),
            }
        }
        let deck = published.expect("Expected a validated presentation");
        assert_eq!(deck.slides.len(), 2);
        assert_eq!(deck.theme, DeckTheme::Emerald);
        assert!(store.path(deck.id).is_file());
    }

    #[test]
    fn attached_image_exposes_multimodal_read_attached_image_tool() {
        use crate::artifacts::ImageStore;
        use std::sync::Arc;

        struct InspectImageModel;
        impl AgentModel for InspectImageModel {
            fn stream(&self, request: AgentModelRequest) -> BoxStream<'static, AgentModelEvent> {
                assert!(
                    request
                        .tools
                        .iter()
                        .any(|t| t.name == "read_attached_image")
                );
                assert!(
                    request
                        .system_prompt
                        .as_deref()
                        .unwrap_or_default()
                        .contains("read_attached_image")
                );
                let tool_msg = request
                    .messages
                    .iter()
                    .find(|m| m.role == loccle::AgentMessageRole::Tool);
                let (event, reason) = if let Some(msg) = tool_msg {
                    let output = &msg.tool_results().next().unwrap().output;
                    assert_eq!(output[1]["type"], "image");
                    assert_eq!(output[1]["mediaType"], "image/png");
                    assert!(!output[1]["data"].as_str().unwrap_or_default().is_empty());
                    (
                        AgentModelEvent::TextDelta {
                            text: "I see the red square.".into(),
                        },
                        AgentModelFinishReason::Stop,
                    )
                } else {
                    (
                        AgentModelEvent::ToolCallDelta {
                            index: Some(0),
                            tool_call_id: Some("img-read-1".into()),
                            tool_name: Some("read_attached_image".into()),
                            input_text: None,
                            input: Some(serde_json::json!({})),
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

        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("shot.png");
        image::RgbaImage::from_pixel(16, 16, image::Rgba([220, 30, 30, 255]))
            .save(&source)
            .unwrap();
        let store = ImageStore::new(dir.path().join("artifacts"));
        let input = store.import(&source).unwrap();
        let (_stop, updates) = launch_with_image(
            AgentConfig {
                model: Some(Arc::new(InspectImageModel)),
                ..Default::default()
            },
            "What is in this screenshot?".into(),
            RunTools::CodingChat,
            Some(ImageJob { store, input }),
            None,
        )
        .unwrap();
        let mut reply = String::new();
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Progress(_) => {}
                Update::Text(s) => reply.push_str(&s),
                Update::Done(_) => break,
                other => panic!("Unexpected attached image update: {other:?}"),
            }
        }
        assert!(reply.contains("red square"));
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
    fn outcome_reports_max_iterations_separately_from_provider_errors() {
        let err = format_failure("Agent runtime exceeded maxIterations (200)");
        assert!(err.contains("200"));
        assert!(!err.contains("Provider request failed"));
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

    struct BrowserWorkflowModel;

    impl AgentModel for BrowserWorkflowModel {
        fn stream(&self, request: AgentModelRequest) -> BoxStream<'static, AgentModelEvent> {
            assert_eq!(request.tools.len(), 1);
            assert_eq!(request.tools[0].name, "browser_action");
            let has_tool = request
                .messages
                .iter()
                .any(|m| m.role == loccle::AgentMessageRole::Tool);
            let (event, reason) = if has_tool {
                (
                    AgentModelEvent::TextDelta {
                        text: "Browser action was declined by the user.".into(),
                    },
                    AgentModelFinishReason::Stop,
                )
            } else {
                (
                    AgentModelEvent::ToolCallDelta {
                        index: Some(0),
                        tool_call_id: Some("browser-1".into()),
                        tool_name: Some("browser_action".into()),
                        input_text: None,
                        input: Some(serde_json::json!({
                            "action": "launch",
                            "url": "https://example.com"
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
    fn browser_skill_requests_approval_and_records_rejection() {
        let (_stop, updates) = launch(
            AgentConfig {
                model: Some(Arc::new(BrowserWorkflowModel)),
                ..Default::default()
            },
            "Open https://example.com".into(),
            RunTools::Browser(crate::browser::Job {
                headless: true,
                auto_approve: false,
                screenshots: true,
                executable_path: None,
                image_store: None,
            }),
        )
        .unwrap();

        let approval = loop {
            match updates.recv_blocking().unwrap() {
                Update::Progress(_) => {}
                Update::Approval(approval) => break approval,
                other => panic!("Expected browser approval request, got {other:?}"),
            }
        };
        assert_eq!(approval.request.tool_name, "browser_action");
        assert!(matches!(
            approval.preview,
            ApprovalPreview::BrowserAction {
                ref action,
                ref detail,
                ..
            } if action == "launch" && detail == "https://example.com"
        ));

        approval.respond(false);

        let mut saw_rejected = false;
        let mut reply = String::new();
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Progress(_) => {}
                Update::Browser(crate::browser::BrowserActivity::Rejected { action, detail }) => {
                    assert_eq!(action, "launch");
                    assert_eq!(detail, "https://example.com");
                    saw_rejected = true;
                }
                Update::Text(s) => reply.push_str(&s),
                Update::Done(_) => break,
                other => panic!("Unexpected browser update: {other:?}"),
            }
        }
        assert!(saw_rejected);
        assert!(reply.contains("declined"));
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
