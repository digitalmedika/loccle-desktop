mod billing;
mod browser;
mod coding;
mod images;
mod login;
mod motion;
mod office;
mod presentation;
mod qa;

pub use login::Startup;

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use crate::{
    artifacts::{ImageFile, ImageJob},
    media::{ImageProvider, ImageSize, MediaJob},
    skills::Skill,
    storage::{CURRENT_WORKSPACE_VERSION, LoadOutcome, Storage},
};
use gpui_kit::{
    base::Disableable,
    component::{
        Sizable as _,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
        shimmer::ShimmerText,
        spinner::Spinner,
        text::TextView,
    },
    prelude::FluentBuilder as _,
    *,
};
use loccle::{AgentMessage, AgentMessagePart, AgentMessageRole};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::provider::{Profile, Provider};
use crate::runtime::{self, Approval, RunTools, Update};

const INK: u32 = 0x242532;
const MUTED: u32 = 0x6b7081;
const ACCENT: u32 = 0x6155cc;
const PALE: u32 = 0xebe9fc;
const LINE: u32 = 0xe5e6ec;

gpui_kit::actions!(
    loccle_desktop,
    [
        NewChat,
        FocusSearch,
        ToggleSidebar,
        ToggleSettings,
        ToggleSkillMenu,
        SubmitMessage,
        DismissOverlay,
    ]
);

pub fn register_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-n", NewChat, None),
        KeyBinding::new("ctrl-k", FocusSearch, None),
        KeyBinding::new("ctrl-b", ToggleSidebar, None),
        KeyBinding::new("ctrl-,", ToggleSettings, None),
        KeyBinding::new("ctrl-/", ToggleSkillMenu, None),
        KeyBinding::new("ctrl-enter", SubmitMessage, None),
        KeyBinding::new("escape", DismissOverlay, None),
    ]);
}

fn is_supported_image_path(path: &std::path::Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "webp" | "gif"
                )
            })
}

fn extract_pasted_image_paths(text: &str) -> Vec<PathBuf> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return Vec::new();
    }
    let mut paths = Vec::with_capacity(lines.len());
    for line in lines {
        let candidate = if let Ok(url) = url::Url::parse(line) {
            if url.scheme() != "file" {
                return Vec::new();
            }
            match url.to_file_path() {
                Ok(path) => path,
                Err(()) => return Vec::new(),
            }
        } else {
            let path = PathBuf::from(line);
            if !path.is_absolute() {
                return Vec::new();
            }
            path
        };
        if !is_supported_image_path(&candidate) {
            return Vec::new();
        }
        paths.push(candidate);
    }
    paths
}

fn icon(name: &'static str, color: u32, width: f32) -> impl IntoElement {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(width))
        .text_color(rgb(color))
        .flex_none()
}

fn brand_logo(width: f32) -> impl IntoElement {
    img("loccle.svg")
        .size(px(width))
        .object_fit(ObjectFit::Contain)
        .flex_none()
}

fn row() -> Div {
    div().flex().items_center().gap_2()
}

fn column() -> Div {
    div().flex().flex_col()
}

#[derive(Serialize, Deserialize)]
struct Turn {
    messages: Vec<AgentMessage>,
    status: TurnStatus,
    #[serde(default)]
    attachment: Option<ImageFile>,
    #[serde(
        default,
        deserialize_with = "crate::design_review::deserialize_design_notes"
    )]
    design_notes: Vec<crate::design_review::DesignNote>,
    #[serde(default)]
    hide_prompt: bool,
    #[serde(default)]
    images: Vec<ImageFile>,
    #[serde(default)]
    motions: Vec<crate::motion::MotionClip>,
    #[serde(default)]
    remote_image: bool,
    #[serde(default)]
    office_skill: Option<Skill>,
    #[serde(default)]
    documents: Vec<crate::office::Output>,
    #[serde(default)]
    decks: Vec<crate::presentation::DeckOutput>,
    #[serde(default)]
    coding_events: Vec<crate::coding::CodingActivity>,
    #[serde(default)]
    browser_events: Vec<crate::browser::BrowserActivity>,
    #[serde(skip)]
    streaming: String,
}

#[derive(Serialize, Deserialize)]
enum TurnStatus {
    Running,
    Complete,
    Incomplete(String),
}

fn truncate_for_history(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let kept: String = trimmed.chars().take(max_chars).collect();
    format!("{kept}…")
}

impl Turn {
    fn prompt(&self) -> String {
        if self.hide_prompt {
            return String::new();
        }
        self.messages
            .first()
            .map(AgentMessage::text)
            .unwrap_or_default()
    }

    fn history_user_prompt(&self) -> String {
        let base = self.prompt();
        if self.design_notes.is_empty() {
            return base;
        }
        let notes = crate::design_review::format_notes_for_agent(&self.design_notes);
        if base.trim().is_empty() {
            notes
        } else {
            format!("{base}\n\n{notes}")
        }
    }

    fn answer(&self) -> String {
        if matches!(self.status, TurnStatus::Running) {
            return self.streaming.trim_start_matches(['\r', '\n']).to_owned();
        }
        self.messages
            .iter()
            .filter(|m| m.role == AgentMessageRole::Assistant)
            .map(|m| m.text().trim().to_owned())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn activity_summary(&self) -> Option<String> {
        let mut lines = Vec::new();
        for event in &self.coding_events {
            match event {
                crate::coding::CodingActivity::Checkpoint(record) => {
                    if record.restored {
                        lines.push(format!("Restored git checkpoint {}.", record.short_ref));
                    } else {
                        lines.push(format!("Created git checkpoint {}.", record.short_ref));
                    }
                }
                crate::coding::CodingActivity::PatchApplied { diffs } => {
                    let files: Vec<String> = diffs
                        .iter()
                        .map(|d| {
                            format!(
                                "{} {} (+{} -{})",
                                d.action.tag(),
                                d.path,
                                d.added,
                                d.removed
                            )
                        })
                        .collect();
                    if !files.is_empty() {
                        lines.push(format!("Applied patch: {}", files.join(", ")));
                    }
                }
                crate::coding::CodingActivity::PatchRejected { paths } => {
                    if !paths.is_empty() {
                        lines.push(format!("Patch rejected by user: {}", paths.join(", ")));
                    }
                }
                crate::coding::CodingActivity::PatchFailed { paths, error } => {
                    let label = if paths.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", paths.join(", "))
                    };
                    lines.push(format!(
                        "Patch failed{label}: {}",
                        truncate_for_history(error, 240)
                    ));
                }
                crate::coding::CodingActivity::CommandRuns(runs) => {
                    for run in runs {
                        let status = if run.success { "passed" } else { "failed" };
                        let mut entry = format!("Ran `{}` ({status})", run.command);
                        if let Some(err) = &run.error
                            && !err.trim().is_empty()
                        {
                            entry.push_str(": ");
                            entry.push_str(&truncate_for_history(err, 320));
                        } else if !run.output.trim().is_empty() {
                            entry.push_str(": ");
                            entry.push_str(&truncate_for_history(&run.output, 320));
                        }
                        lines.push(entry);
                    }
                }
                crate::coding::CodingActivity::CommandRejected { commands } => {
                    if !commands.is_empty() {
                        lines.push(format!("Command rejected by user: {}", commands.join("; ")));
                    }
                }
            }
        }
        for event in &self.browser_events {
            match event {
                crate::browser::BrowserActivity::Step(step) => {
                    let status = match step.status {
                        crate::browser::BrowserStepStatus::Completed => "ok",
                        crate::browser::BrowserStepStatus::Failed => "failed",
                    };
                    let mut entry = format!("Browser {} {} ({status})", step.action, step.detail);
                    if let Some(url) = &step.url {
                        entry.push_str(&format!(" -> {url}"));
                    }
                    if let Some(err) = &step.error
                        && !err.trim().is_empty()
                    {
                        entry.push_str(": ");
                        entry.push_str(&truncate_for_history(err, 240));
                    }
                    lines.push(entry);
                }
                crate::browser::BrowserActivity::Rejected { action, detail } => {
                    lines.push(format!(
                        "Browser action rejected by user: {action} ({detail})"
                    ));
                }
            }
        }
        for deck in &self.decks {
            lines.push(format!(
                "Generated PowerPoint deck: {} ({} slides).",
                deck.name,
                deck.slides.len()
            ));
        }
        for image in &self.images {
            lines.push(format!(
                "Generated image: {} ({}x{}).",
                image.name, image.width, image.height
            ));
        }
        for clip in &self.motions {
            lines.push(format!(
                "Rendered motion clip: {} ({}x{}, {}ms).",
                clip.name, clip.width, clip.height, clip.duration_ms
            ));
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    fn model_history(&self) -> Vec<AgentMessage> {
        if let TurnStatus::Incomplete(notice) = &self.status {
            let prompt = self.history_user_prompt();
            if prompt.trim().is_empty() {
                return Vec::new();
            }
            let mut assistant_parts = Vec::new();
            let partial = self.answer();
            if !partial.is_empty() {
                assistant_parts.push(partial);
            }
            if let Some(summary) = self.activity_summary() {
                assistant_parts.push(format!("Progress before interruption:\n{summary}"));
            }
            assistant_parts.push(format!("[Turn interrupted before completion: {notice}]"));
            return vec![
                AgentMessage::user(prompt),
                AgentMessage::new(
                    AgentMessageRole::Assistant,
                    vec![AgentMessagePart::text(assistant_parts.join("\n\n"))],
                ),
            ];
        }
        let mut filtered: Vec<AgentMessage> = if !self
            .messages
            .iter()
            .any(|message| message.role == AgentMessageRole::Tool)
        {
            self.messages.clone()
        } else {
            self.messages
                .iter()
                .filter_map(|message| {
                    if message.role == AgentMessageRole::Tool {
                        return None;
                    }
                    let content = message.text();
                    (!content.is_empty()).then(|| {
                        AgentMessage::new(message.role, vec![AgentMessagePart::text(content)])
                    })
                })
                .collect()
        };
        if !self.design_notes.is_empty()
            && let Some(first) = filtered
                .iter_mut()
                .find(|m| m.role == AgentMessageRole::User)
        {
            *first = AgentMessage::user(self.history_user_prompt());
        }
        if filtered
            .iter()
            .any(|message| message.role == AgentMessageRole::Assistant)
        {
            return filtered;
        }
        let prompt = self.history_user_prompt();
        if prompt.trim().is_empty() {
            return Vec::new();
        }
        let summary = self
            .activity_summary()
            .unwrap_or_else(|| "[Completed with no text response]".to_owned());
        vec![
            AgentMessage::user(prompt),
            AgentMessage::new(
                AgentMessageRole::Assistant,
                vec![AgentMessagePart::text(summary)],
            ),
        ]
    }

    fn interrupt(&mut self, notice: String) {
        let partial = std::mem::take(&mut self.streaming);
        if !partial.is_empty() {
            self.messages.push(AgentMessage::new(
                AgentMessageRole::Assistant,
                vec![AgentMessagePart::text(partial)],
            ));
        }
        self.status = TurnStatus::Incomplete(notice);
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Chat {
    project: Option<PathBuf>,
    turns: Vec<Turn>,
    draft: String,
    #[serde(default)]
    skill: Skill,
    #[serde(default)]
    document: Option<crate::office::Input>,
    #[serde(default)]
    image_size: ImageSize,
    #[serde(default)]
    attachment: Option<ImageFile>,
    #[serde(default)]
    motion_images: Vec<ImageFile>,
    #[serde(default)]
    deck_theme: crate::presentation::DeckTheme,
    #[serde(default)]
    coding_mode: crate::coding::CodingMode,
    #[serde(default)]
    coding_checkpoints: bool,
    #[serde(
        default,
        deserialize_with = "crate::design_review::deserialize_design_notes"
    )]
    design_notes: Vec<crate::design_review::DesignNote>,
    #[serde(default)]
    browser_headless: bool,
    #[serde(default)]
    browser_auto_approve: bool,
    #[serde(default)]
    browser_screenshots: bool,
    #[serde(skip)]
    artifact_notice: Option<String>,
    #[serde(skip)]
    scroll: ScrollHandle,
    #[serde(skip)]
    file_tools: bool,
}

#[derive(Serialize, Deserialize)]
struct Workspace {
    version: u32,
    #[serde(default)]
    profile: Option<Profile>,
    chats: Vec<Chat>,
    active: usize,
}

impl Default for Workspace {
    fn default() -> Self {
        Self {
            version: CURRENT_WORKSPACE_VERSION,
            profile: None,
            chats: vec![Chat::default()],
            active: 0,
        }
    }
}

impl Workspace {
    fn migrate(version: u32, mut raw: serde_json::Value) -> Result<Self, String> {
        if version == 1
            && let Some(obj) = raw.as_object_mut()
        {
            obj.insert(
                "version".into(),
                serde_json::Value::from(CURRENT_WORKSPACE_VERSION),
            );
        }
        let mut workspace: Self = serde_json::from_value(raw).map_err(|e| e.to_string())?;
        workspace.version = CURRENT_WORKSPACE_VERSION;
        if workspace.chats.is_empty() {
            workspace.chats.push(Chat::default());
        }
        if workspace.active >= workspace.chats.len() {
            workspace.active = workspace.chats.len() - 1;
        }
        Ok(workspace)
    }
}

impl Chat {
    fn model_history(&self) -> Vec<AgentMessage> {
        self.turns
            .iter()
            .filter(|turn| {
                matches!(
                    turn.status,
                    TurnStatus::Complete | TurnStatus::Incomplete(_)
                ) && !turn.remote_image
                    && turn.office_skill.is_none()
            })
            .flat_map(Turn::model_history)
            .collect()
    }

    fn title(&self) -> String {
        self.turns
            .first()
            .map(|t| {
                let prompt = t.prompt();
                let source = if prompt.trim().is_empty() {
                    t.design_notes
                        .first()
                        .map(|n| n.comment.as_str())
                        .unwrap_or_default()
                } else {
                    prompt.as_str()
                };
                source
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(48)
                    .collect()
            })
            .filter(|s: &String| !s.trim().is_empty())
            .unwrap_or_else(|| "New chat".into())
    }
}

fn remove_chat_with_cleanup(
    chats: &mut Vec<Chat>,
    active: &mut usize,
    index: usize,
    motion_store: Option<&crate::motion::Store>,
) -> Option<(Chat, bool)> {
    if index >= chats.len() {
        return None;
    }
    let removed = chats.remove(index);
    let active_changed = if chats.is_empty() {
        chats.push(Chat::default());
        *active = 0;
        true
    } else if index == *active {
        *active = index.min(chats.len() - 1);
        true
    } else {
        if index < *active {
            *active -= 1;
        }
        false
    };

    if let Some(store) = motion_store {
        for clip in removed.turns.iter().flat_map(|turn| turn.motions.iter()) {
            let still_referenced = chats.iter().any(|chat| {
                chat.turns
                    .iter()
                    .flat_map(|turn| turn.motions.iter())
                    .any(|other| other.id == clip.id)
            });
            if !still_referenced {
                let _ = store.delete(clip);
            }
        }
    }

    Some((removed, active_changed))
}

struct Run {
    chat: usize,
    stop: Option<oneshot::Sender<()>>,
    approval: Option<Approval>,
    progress: Option<&'static str>,
}

struct ProviderForm {
    id: Entity<InputState>,
    model: Entity<InputState>,
    base_url: Entity<InputState>,
    key: Entity<InputState>,
    error: Option<&'static str>,
}

impl ProviderForm {
    fn new(window: &mut Window, cx: &mut App, profile: Option<&Profile>) -> Self {
        let id = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(profile.map_or("openai-compatible", |p| &p.id))
        });
        let model = cx
            .new(|cx| InputState::new(window, cx).default_value(profile.map_or("", |p| &p.model)));
        let base_url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://provider.example/v1")
                .default_value(profile.map_or("", |p| &p.base_url))
        });
        let key = cx.new(|cx| InputState::new(window, cx).masked(true));
        Self {
            id,
            model,
            base_url,
            key,
            error: None,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum SettingsTab {
    #[default]
    LoccleCloud,
    Byok,
}

pub struct Desktop {
    image_provider: Result<ImageProvider, &'static str>,
    provider: Provider,
    environment: Provider,
    profile: Option<Profile>,
    settings: Option<ProviderForm>,
    settings_tab: SettingsTab,
    auth_config: Result<crate::auth::Config, &'static str>,
    billing_config: Result<crate::billing::BillingConfig, &'static str>,
    session: Option<crate::auth::Session>,
    login_pending: Option<tokio_util::sync::DropGuard>,
    billing: billing::BillingState,
    importing: Option<usize>,
    exporting: bool,
    preview: Option<uuid::Uuid>,
    qa: Option<qa::Panel>,
    agent_frame: Option<(String, std::sync::Arc<Image>)>,
    playing_motion: Option<uuid::Uuid>,
    deck_slide: HashMap<uuid::Uuid, usize>,
    expanded_activity: HashSet<usize>,
    expanded_browser_activity: HashSet<usize>,
    expanded_diff: Option<(usize, usize)>,
    restoring_checkpoint: bool,
    skill_menu_open: bool,
    coding_mode_menu_open: bool,
    model_menu_open: bool,
    model_search: Entity<InputState>,
    sidebar_visible: bool,
    compact_drawer_open: bool,
    narrow_window: bool,
    pending_delete_chat: Option<usize>,
    storage: Option<Storage>,
    storage_error: Option<String>,
    draft_save: Option<Task<()>>,
    search: Entity<InputState>,
    chats: Vec<Chat>,
    active: usize,
    run: Option<Run>,
    input: Entity<TextareaState>,
    error: Option<String>,
}

impl Desktop {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        provider: Provider,
        auth_config: Result<crate::auth::Config, &'static str>,
        session: Option<crate::auth::Session>,
    ) -> Self {
        let (storage, workspace, storage_error) = match Storage::open() {
            Ok(storage) => {
                let _ = storage.cleanup_stale_staging();
                match storage.load_or_recover(Workspace::migrate) {
                    Ok(LoadOutcome::Clean) => (Some(storage), Workspace::default(), None),
                    Ok(LoadOutcome::Loaded(workspace)) => (Some(storage), workspace, None),
                    Ok(LoadOutcome::Migrated { workspace, .. }) => (Some(storage), workspace, None),
                    Ok(LoadOutcome::Recovered { backup, reason }) => (
                        Some(storage),
                        Workspace::default(),
                        Some(format!(
                            "Recovered into a fresh workspace ({reason}). Backup saved to {}.",
                            backup.display()
                        )),
                    ),
                    Err(error) => (
                        None,
                        Workspace::default(),
                        Some(format!("History storage unavailable. {error}")),
                    ),
                }
            }
            Err(error) => (
                None,
                Workspace::default(),
                Some(format!("History storage unavailable. {error}")),
            ),
        };
        let mut desktop =
            Self::with_workspace(window, cx, provider, workspace, storage, storage_error);
        desktop.auth_config = auth_config;
        desktop.session = session;
        if desktop.session.is_some() {
            desktop.validate_restored_session(window, cx);
        }
        desktop
    }

    fn with_workspace(
        window: &mut Window,
        cx: &mut Context<Self>,
        provider: Provider,
        mut workspace: Workspace,
        storage: Option<Storage>,
        storage_error: Option<String>,
    ) -> Self {
        for chat in &mut workspace.chats {
            for turn in &mut chat.turns {
                if matches!(turn.status, TurnStatus::Running) {
                    turn.interrupt("Interrupted by application shutdown".into());
                }
            }
        }
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search conversations"));
        cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        let model_search = cx.new(|cx| InputState::new(window, cx).placeholder("Cari model…"));
        cx.subscribe(&model_search, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Ask Loccle anything…")
                .auto_grow(2, 6)
                .submit_on_enter(true)
        });
        cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. }
                    if this.chats[this.active].skill != Skill::AiImageEdit
                        && !this.chats[this.active].skill.office() =>
                {
                    this.send(window, cx);
                }
                InputEvent::Change => {
                    this.chats[this.active].draft = this.input.read(cx).value().to_string();
                    this.draft_save = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(400))
                            .await;
                        let _ = this.update(cx, |this, cx| this.save(cx));
                    }));
                }
                _ => {}
            },
        )
        .detach();
        input.update(cx, |state, cx| {
            state.set_value(workspace.chats[workspace.active].draft.clone(), window, cx);
            state.focus(window, cx);
        });
        let desktop = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = desktop.update(cx, |this, cx| this.save(cx));
            true
        });
        let environment = provider;
        let provider = workspace.profile.as_ref().map_or_else(
            || environment.clone(),
            |p| match Profile::new(&p.id, &p.model, &p.base_url) {
                Ok(profile) => environment.with_profile(profile, None),
                Err(error) => Provider::Invalid(error),
            },
        );
        let billing = billing::BillingState::new(window, cx);
        Self {
            provider,
            environment,
            profile: workspace.profile,
            settings: None,
            settings_tab: SettingsTab::LoccleCloud,
            auth_config: crate::auth::Config::load(),
            billing_config: crate::billing::BillingConfig::load(),
            session: None,
            login_pending: None,
            billing,
            image_provider: ImageProvider::load(),
            importing: None,
            exporting: false,
            preview: None,
            qa: None,
            agent_frame: None,
            playing_motion: None,
            deck_slide: HashMap::new(),
            expanded_activity: HashSet::new(),
            expanded_browser_activity: HashSet::new(),
            expanded_diff: None,
            restoring_checkpoint: false,
            skill_menu_open: false,
            coding_mode_menu_open: false,
            model_menu_open: false,
            model_search,
            sidebar_visible: true,
            compact_drawer_open: false,
            narrow_window: false,
            pending_delete_chat: None,
            storage,
            storage_error,
            draft_save: None,
            search,
            chats: workspace.chats,
            active: workspace.active,
            run: None,
            input,
            error: None,
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(storage) = &self.storage else {
            return;
        };
        #[derive(Serialize)]
        struct Snapshot<'a> {
            version: u32,
            profile: &'a Option<Profile>,
            chats: &'a [Chat],
            active: usize,
        }
        self.storage_error = storage
            .save(&Snapshot {
                version: CURRENT_WORKSPACE_VERSION,
                profile: &self.profile,
                chats: &self.chats,
                active: self.active,
            })
            .err()
            .map(|e| format!("Could not save history. {e}"));
        cx.notify();
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.skill_menu_open = false;
        self.coding_mode_menu_open = false;
        self.model_menu_open = false;
        self.compact_drawer_open = false;
        self.settings = Some(ProviderForm::new(window, cx, self.provider.profile()));
        self.settings_tab = SettingsTab::LoccleCloud;
        self.billing.error = None;
        cx.notify();
        if self.session.is_some() {
            self.refresh_billing_status(cx);
        }
    }

    fn toggle_model_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.run.is_some() {
            return;
        }
        self.model_menu_open = !self.model_menu_open;
        if self.model_menu_open {
            self.skill_menu_open = false;
            self.coding_mode_menu_open = false;
            self.model_search.update(cx, |state, cx| {
                state.set_value(String::new(), window, cx);
                state.focus(window, cx);
            });
            if self.session.is_some() && self.billing.cloud_models.is_empty() {
                self.refresh_billing_status(cx);
            }
        } else {
            self.input.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        if self.narrow_window {
            self.compact_drawer_open = !self.compact_drawer_open;
        } else {
            self.sidebar_visible = !self.sidebar_visible;
        }
        cx.notify();
    }

    fn dismiss_overlays(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_delete_chat.is_some() {
            self.pending_delete_chat = None;
            cx.notify();
        } else if self.model_menu_open {
            self.model_menu_open = false;
            self.input.update(cx, |state, cx| state.focus(window, cx));
            cx.notify();
        } else if self.skill_menu_open {
            self.skill_menu_open = false;
            cx.notify();
        } else if self.coding_mode_menu_open {
            self.coding_mode_menu_open = false;
            cx.notify();
        } else if self.compact_drawer_open {
            self.compact_drawer_open = false;
            cx.notify();
        } else if self.settings.is_some() {
            self.close_settings(window, cx);
        } else {
            self.cancel_inspect(cx);
        }
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        self.billing.stop_polling();
        self.input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn save_provider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.settings.as_mut() else {
            return;
        };
        let profile = match Profile::new(
            &form.id.read(cx).value(),
            &form.model.read(cx).value(),
            &form.base_url.read(cx).value(),
        ) {
            Ok(profile) => profile,
            Err(error) => {
                form.error = Some(error);
                cx.notify();
                return;
            }
        };
        let key = form.key.read(cx).value().trim().to_owned();
        let fallback = if self
            .provider
            .profile()
            .is_some_and(|p| p.same_endpoint(&profile))
        {
            &self.provider
        } else {
            &self.environment
        };
        self.provider = fallback.with_profile(profile.clone(), (!key.is_empty()).then_some(key));
        self.profile = Some(profile);
        self.close_settings(window, cx);
        self.save(cx);
    }

    fn use_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.billing.prefer_local = true;
        self.provider = self.environment.clone();
        self.profile = None;
        self.close_settings(window, cx);
        self.save(cx);
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.chats[self.active].draft = self.input.read(cx).value().to_string();
        self.active = index;
        self.close_browser_workspace(cx);
        self.agent_frame = None;
        self.preview = None;
        self.playing_motion = None;
        self.expanded_activity.clear();
        self.expanded_browser_activity.clear();
        self.expanded_diff = None;
        self.skill_menu_open = false;
        self.coding_mode_menu_open = false;
        self.model_menu_open = false;
        self.compact_drawer_open = false;
        self.pending_delete_chat = None;
        self.settings = None;
        self.billing.stop_polling();
        self.error = None;
        let draft = self.chats[index].draft.clone();
        self.input.update(cx, |input, cx| {
            input.set_value(draft, window, cx);
            input.focus(window, cx);
        });
        self.save(cx);
        cx.notify();
    }

    fn new_chat(&mut self, project: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.chats.push(Chat {
            project,
            ..Default::default()
        });
        self.select(self.chats.len() - 1, window, cx);
    }

    fn request_delete_chat(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.run.is_some()
            || self.importing.is_some()
            || self.exporting
            || index >= self.chats.len()
        {
            return;
        }
        self.pending_delete_chat = Some(index);
        cx.notify();
    }

    fn cancel_delete_chat(&mut self, cx: &mut Context<Self>) {
        if self.pending_delete_chat.take().is_some() {
            cx.notify();
        }
    }

    fn confirm_delete_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.pending_delete_chat.take() else {
            return;
        };
        self.delete_chat(index, window, cx);
    }

    fn delete_chat(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_delete_chat = None;
        if self.run.is_some()
            || self.importing.is_some()
            || self.exporting
            || index >= self.chats.len()
        {
            return;
        }
        if index != self.active {
            self.chats[self.active].draft = self.input.read(cx).value().to_string();
        }
        let motion_store = self.storage.as_ref().map(Storage::motion);
        let Some((removed, active_changed)) = remove_chat_with_cleanup(
            &mut self.chats,
            &mut self.active,
            index,
            motion_store.as_ref(),
        ) else {
            return;
        };
        if let Some(playing) = self.playing_motion
            && removed
                .turns
                .iter()
                .flat_map(|turn| turn.motions.iter())
                .any(|clip| clip.id == playing)
        {
            self.playing_motion = None;
        }
        if active_changed {
            self.qa = None;
            self.agent_frame = None;
            self.preview = None;
            self.playing_motion = None;
            self.expanded_activity.clear();
            self.expanded_browser_activity.clear();
            self.expanded_diff = None;
            self.skill_menu_open = false;
            self.coding_mode_menu_open = false;
            self.model_menu_open = false;
            self.error = None;
            let draft = self.chats[self.active].draft.clone();
            self.input.update(cx, |input, cx| {
                input.set_value(draft, window, cx);
            });
        }
        self.save(cx);
        cx.notify();
    }

    fn pick_folder(
        &mut self,
        reconnect: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                if reconnect.is_some() {
                    "Reconnect Project"
                } else {
                    "Add Folder"
                }
                .into(),
            ),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = match paths.await {
                Ok(Ok(Some(paths))) if !paths.is_empty() => {
                    let path = paths[0].clone();
                    cx.background_executor()
                        .spawn(async move {
                            path.canonicalize()
                                .and_then(|p| std::fs::read_dir(&p).map(|_| p))
                                .map_err(|e| e.to_string())
                        })
                        .await
                }
                Ok(Err(e)) => Err(e.to_string()),
                _ => return,
            };
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(root) => {
                    if root.to_str().is_none() {
                        this.error = Some("Choose a folder with a valid UTF-8 path.".into());
                        cx.notify();
                        return;
                    }
                    if let Some(previous) = reconnect {
                        if previous != root
                            && this
                                .chats
                                .iter()
                                .any(|chat| chat.project.as_ref() == Some(&root))
                        {
                            this.error = Some("That folder belongs to another project.".into());
                            cx.notify();
                            return;
                        }
                        this.close_browser_workspace(cx);
                        for chat in &mut this.chats {
                            if chat.project.as_ref() == Some(&previous) {
                                chat.project = Some(root.clone());
                            }
                        }
                        this.error = None;
                        this.save(cx);
                        cx.notify();
                        return;
                    }
                    if let Some(id) = this
                        .chats
                        .iter()
                        .rposition(|c| c.project.as_ref() == Some(&root))
                    {
                        this.select(id, window, cx);
                    } else {
                        this.new_chat(Some(root), window, cx);
                    }
                }
                Err(e) => {
                    this.error = Some(format!("Cannot open folder: {e}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn paste_clipboard_image(
        &mut self,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.run.is_some() || self.settings.is_some() {
            return false;
        }
        let skill = self.chats[self.active].skill;
        if !skill.accepts_image_attachment() && skill != Skill::Motion {
            return false;
        }
        if let Some(image) = item.entries().iter().find_map(|entry| match entry {
            ClipboardEntry::Image(image) => Some(image),
            _ => None,
        }) {
            if skill == Skill::Motion {
                self.attach_motion_images(
                    motion::MotionImageSource::Clipboard(image.bytes.clone()),
                    window,
                    cx,
                );
            } else {
                self.attach_image(
                    images::ImageSource::Clipboard(image.bytes.clone()),
                    window,
                    cx,
                );
            }
            return true;
        }
        let paths: Vec<PathBuf> = item
            .entries()
            .iter()
            .find_map(|entry| match entry {
                ClipboardEntry::ExternalPaths(external) => {
                    let matched: Vec<PathBuf> = external
                        .paths()
                        .iter()
                        .filter(|path| is_supported_image_path(path))
                        .cloned()
                        .collect();
                    (!matched.is_empty()).then_some(matched)
                }
                _ => None,
            })
            .or_else(|| {
                item.entries().iter().find_map(|entry| match entry {
                    ClipboardEntry::String(text) => {
                        let matched = extract_pasted_image_paths(text.text());
                        (!matched.is_empty()).then_some(matched)
                    }
                    _ => None,
                })
            })
            .unwrap_or_default();
        if paths.is_empty() {
            return false;
        }
        if skill == Skill::Motion {
            self.attach_motion_images(motion::MotionImageSource::Files(paths), window, cx);
        } else if paths.len() == 1 {
            self.attach_image(
                images::ImageSource::File(paths.into_iter().next().unwrap()),
                window,
                cx,
            );
        } else {
            self.error = Some("Attach one image at a time.".into());
            cx.notify();
        }
        true
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.run.is_some() || self.settings.is_some() {
            return;
        }
        let raw_prompt = self.input.read(cx).value().trim().to_owned();
        let id = self.active;
        let chat = &mut self.chats[id];
        let skill = chat.skill;
        let can_send_image_only = skill.accepts_image_attachment()
            && !skill.needs_attachment()
            && chat.attachment.is_some();
        let has_design_notes = !chat.design_notes.is_empty();
        if raw_prompt.is_empty() && !can_send_image_only && !has_design_notes {
            return;
        }
        let hide_prompt = raw_prompt.is_empty() && has_design_notes;
        let prompt = if raw_prompt.is_empty() {
            if has_design_notes {
                "Review and address the attached UI notes.".to_owned()
            } else {
                "Inspect the attached image.".to_owned()
            }
        } else {
            raw_prompt
        };
        if chat.project.as_ref().is_some_and(|path| !path.is_dir()) {
            self.error = Some("Project folder unavailable.".into());
            cx.notify();
            return;
        }
        let remote_image = skill.uses_image_provider();
        if !remote_image && self.provider.is_managed_pending() {
            if self.billing.activating_cloud {
                self.error =
                    Some("Sedang menghubungkan ke Loccle Cloud… coba kirim lagi sebentar.".into());
                cx.notify();
                return;
            }
            if self
                .billing
                .status
                .as_ref()
                .is_some_and(|s| s.wallet.is_active())
            {
                self.activate_loccle_cloud(cx);
                self.error =
                    Some("Menghubungkan ke Loccle Cloud… coba kirim lagi sebentar.".into());
                cx.notify();
                return;
            }
        }
        let attachment = if skill.accepts_image_attachment() {
            if self.importing == Some(id) {
                return;
            }
            if skill.needs_attachment() {
                let Some(input) = chat.attachment.clone() else {
                    self.error = Some("Attach an image before sending.".into());
                    cx.notify();
                    return;
                };
                Some(input)
            } else {
                chat.attachment.clone()
            }
        } else {
            None
        };
        let resumed_attachment =
            (!skill.needs_attachment() && skill.accepts_image_attachment() && attachment.is_none())
                .then(|| {
                    chat.turns.last().and_then(|last| {
                        matches!(last.status, TurnStatus::Incomplete(_))
                            .then(|| last.attachment.clone())
                            .flatten()
                    })
                })
                .flatten();
        let image_for_model = attachment.clone().or(resumed_attachment);
        let needs_image_store = image_for_model.is_some()
            || matches!(
                skill,
                Skill::EditImage | Skill::GenerateImage | Skill::AiImageEdit | Skill::Motion
            );
        let store = if needs_image_store {
            let Some(store) = self.storage.as_ref().map(Storage::artifacts) else {
                self.error = Some("Image attachments need local workspace storage.".into());
                cx.notify();
                return;
            };
            Some(store)
        } else {
            None
        };
        let attached_image = (!skill.needs_attachment())
            .then(|| {
                image_for_model
                    .zip(store.clone())
                    .map(|(input, store)| ImageJob { store, input })
            })
            .flatten();
        let pending_notes = chat.design_notes.clone();
        let notes_context = (!pending_notes.is_empty()).then(|| runtime::DesignNotesContext {
            notes: pending_notes.clone(),
            store: self.storage.as_ref().map(Storage::artifacts),
        });
        let (worker, history_len) = if skill == Skill::PowerPoint {
            let Some(store) = self.storage.as_ref().map(Storage::presentations) else {
                self.error = Some("PowerPoint needs local workspace storage.".into());
                cx.notify();
                return;
            };
            let history = chat.model_history();
            let len = history.len();
            let job = crate::presentation::Job {
                store,
                preferred_theme: chat.deck_theme,
            };
            (
                runtime::start_with_context(
                    self.provider.clone(),
                    history,
                    prompt.clone(),
                    RunTools::Presentation(job),
                    attached_image,
                    notes_context,
                ),
                len,
            )
        } else if skill == Skill::Browser {
            let history = chat.model_history();
            let len = history.len();
            let job = crate::browser::Job {
                headless: chat.browser_headless,
                auto_approve: chat.browser_auto_approve,
                screenshots: chat.browser_screenshots,
                executable_path: crate::browser::configured_chrome_path(),
                image_store: self.storage.as_ref().map(Storage::artifacts),
            };
            (
                runtime::start_with_context(
                    self.provider.clone(),
                    history,
                    prompt.clone(),
                    RunTools::Browser(job),
                    attached_image,
                    notes_context,
                ),
                len,
            )
        } else if skill == Skill::Coding {
            let history = chat.model_history();
            let len = history.len();
            let tools = match chat.project.clone() {
                Some(root) => RunTools::Coding(crate::coding::Job {
                    root,
                    mode: chat.coding_mode,
                    review_page: self.storage.as_ref().map(Storage::design_review),
                    visual_review: self.storage.as_ref().map(Storage::artifacts),
                    checkpoints: chat.coding_checkpoints,
                }),
                None => RunTools::CodingChat,
            };
            (
                runtime::start_with_context(
                    self.provider.clone(),
                    history,
                    prompt.clone(),
                    tools,
                    attached_image,
                    notes_context,
                ),
                len,
            )
        } else if skill == Skill::Motion {
            if self.importing == Some(id) {
                return;
            }
            let Some(motion_store) = self.storage.as_ref().map(Storage::motion) else {
                self.error = Some("Motion needs local workspace storage.".into());
                cx.notify();
                return;
            };
            let history = chat.model_history();
            let len = history.len();
            let job = crate::motion::Job {
                store: motion_store,
                image_store: store.expect("motion skill has an image store"),
                images: chat.motion_images.clone(),
            };
            (
                runtime::start(
                    self.provider.clone(),
                    history,
                    prompt.clone(),
                    RunTools::Motion(job),
                ),
                len,
            )
        } else if skill.office() {
            let Some(input) = chat
                .document
                .clone()
                .filter(|i| i.excel == (skill == Skill::Excel) && self.importing.is_none())
            else {
                self.error = Some("Attach a matching document before sending.".into());
                cx.notify();
                return;
            };
            let Some(store) = self.storage.as_ref().map(Storage::office) else {
                self.error = Some("Office needs workspace storage.".into());
                cx.notify();
                return;
            };
            (
                runtime::start(
                    self.provider.clone(),
                    vec![],
                    prompt.clone(),
                    RunTools::Office(crate::office::Job { input, store }),
                ),
                1, // Omit the preview message injected by the Office tool.
            )
        } else if remote_image {
            let provider = match &self.image_provider {
                Ok(provider) => provider.clone(),
                Err(error) => {
                    self.error = Some((*error).into());
                    cx.notify();
                    return;
                }
            };
            let job = MediaJob {
                provider,
                store: store.expect("image skills have a store"),
                size: chat.image_size,
                attachment: attachment.clone(),
            };
            (runtime::start_media(job, prompt.clone()), 0)
        } else {
            let tools = if skill == Skill::EditImage {
                let store = store.expect("edit image skill has a store");
                let input = attachment
                    .clone()
                    .expect("edit image skill has an attachment");
                RunTools::Image(ImageJob { store, input })
            } else {
                chat.project
                    .clone()
                    .filter(|_| chat.file_tools)
                    .map_or(RunTools::None, RunTools::Project)
            };
            let history = chat.model_history();
            let len = history.len();
            (
                runtime::start_with_context(
                    self.provider.clone(),
                    history,
                    prompt.clone(),
                    tools,
                    attached_image,
                    notes_context,
                ),
                len,
            )
        };
        let (stop, events) = match worker {
            Ok(pair) => pair,
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        self.error = None;
        self.skill_menu_open = false;
        self.coding_mode_menu_open = false;
        self.model_menu_open = false;
        self.run = Some(Run {
            chat: id,
            stop: Some(stop),
            approval: None,
            progress: None,
        });
        if !skill.needs_attachment() {
            chat.attachment = None;
        }
        let sent_notes = std::mem::take(&mut chat.design_notes);
        chat.turns.push(Turn {
            messages: vec![AgentMessage::user(prompt)],
            status: TurnStatus::Running,
            attachment,
            design_notes: sent_notes,
            hide_prompt,
            images: Vec::new(),
            motions: Vec::new(),
            remote_image,
            office_skill: skill.office().then_some(skill),
            documents: vec![],
            decks: vec![],
            coding_events: vec![],
            browser_events: vec![],
            streaming: String::new(),
        });
        chat.scroll.scroll_to_bottom();
        chat.draft.clear();
        chat.artifact_notice = None;
        self.sync_browser_pins();
        self.save(cx);
        self.input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let mut offered_qa = false;
            loop {
                let event = events
                    .recv()
                    .await
                    .unwrap_or_else(|_| Update::Error("Worker disconnected".into()));
                let artifact_ready = matches!(
                    &event,
                    Update::Image(_)
                        | Update::Office(_)
                        | Update::Presentation(_)
                        | Update::Motion(_)
                        | Update::Coding(_)
                        | Update::Browser(_)
                );
                let done = matches!(&event, Update::Done(_) | Update::MediaDone(_) | Update::Stopped | Update::Error(_));
                if this
                    .update_in(cx, |this, window, cx| {
                        let show_qa = this.active == id && this.run.as_ref().is_some_and(|r| r.stop.is_some());
                        if show_qa && !offered_qa && (matches!(&event, Update::OpenPreview(_) | Update::ReviewFrame(..))
                            || matches!(&event, Update::Image(image) if image.file().qa.is_some())) {
                            this.qa.get_or_insert_with(|| qa::Panel::new(window,cx));
                            offered_qa = true;
                        }
                        let chat = &mut this.chats[id];
                        let turn = chat.turns.last_mut().unwrap();
                        match event {
                            Update::OpenPreview(target) => {
                                if show_qa && let Some(panel) = this.qa.as_ref().filter(|p| !p.running()) {
                                    panel.set_target(target, window, cx);
                                    this.open_preview_target(window,cx);
                                }
                                return;
                            }
                            Update::ReviewFrame(label, bytes) => {
                                if show_qa {
                                    this.agent_frame = Some((label, qa::jpeg(bytes)));
                                    if let Some(panel) = &mut this.qa
                                        && !panel.has_active_page()
                                    {
                                        panel.show_checks();
                                    }
                                }
                            }
                            Update::Text(s) => {
                                if !s.trim().is_empty()
                                    && let Some(run) = &mut this.run
                                {
                                    run.progress = None;
                                }
                                turn.streaming.push_str(&s);
                            }
                            Update::Progress(stage) => {
                                if let Some(run) = &mut this.run {
                                    run.progress = Some(stage);
                                }
                            }
                            Update::Approval(approval) => {
                                if let Some(run) =
                                    this.run.as_mut().filter(|run| run.stop.is_some())
                                {
                                    run.approval = Some(approval);
                                }
                            }
                            Update::Office(output) => {
                                if this.run.as_ref().is_some_and(|run|run.stop.is_some()) && let Some(storage)=&this.storage {
                                    match output.keep(&storage.office()){
                                        Ok(file)=>turn.documents.push(file),
                                        Err(e)=>chat.artifact_notice=Some(format!("Could not store document. {e}")),
                                    }
                                }
                            }
                            Update::Image(output) => {
                                if this.active == id && output.file().qa.is_some() {
                                    this.agent_frame = None;
                                    if let Some(panel) = &mut this.qa {
                                        panel.on_qa_capture(output.file().id());
                                    }
                                }
                                if this.run.as_ref().is_some_and(|run| run.stop.is_some()) {
                                    if this.active == id && chat.skill != Skill::Coding {
                                        this.preview = Some(output.file().id());
                                    }
                                    turn.images.push(output.keep());
                                }
                            }
                            Update::Presentation(output) => {
                                if this.run.as_ref().is_some_and(|run| run.stop.is_some())
                                    && let Some(storage) = &this.storage
                                {
                                    match output.keep(&storage.presentations()) {
                                        Ok(deck) => {
                                            this.deck_slide.insert(deck.id, 0);
                                            turn.decks.push(deck);
                                        }
                                        Err(e) => {
                                            chat.artifact_notice = Some(format!(
                                                "Could not store presentation. {e}"
                                            ));
                                        }
                                    }
                                }
                            }
                            Update::Coding(activity) => {
                                if show_qa && let crate::coding::CodingActivity::PatchApplied { diffs } = &activity
                                    && let Some(panel) = &mut this.qa {
                                    panel.after_patch(diffs);
                                }
                                turn.coding_events.push(activity);
                            }
                            Update::Browser(activity) => {
                                turn.browser_events.push(activity);
                            }
                            Update::Motion(output) => {
                                if this.run.as_ref().is_some_and(|run| run.stop.is_some())
                                    && let Some(storage) = &this.storage
                                {
                                    match output.keep(&storage.motion()) {
                                        Ok(clip) => {
                                            if this.active == id {
                                                this.playing_motion = Some(clip.id);
                                            }
                                            turn.motions.push(clip);
                                        }
                                        Err(e) => {
                                            chat.artifact_notice =
                                                Some(format!("Could not store motion clip. {e}"));
                                        }
                                    }
                                }
                            }
                            Update::MediaDone(output) => {
                                if this.run.as_ref().is_some_and(|run| run.stop.is_some()) {
                                    if this.active == id { this.preview = Some(output.file().id()); }
                                    turn.images.push(output.keep());
                                    turn.status = TurnStatus::Complete;
                                } else {
                                    turn.interrupt("Stopped locally. The image provider may still finish the request.".into());
                                }
                            }
                            Update::Stopped => turn.interrupt(if remote_image {
                                "Stopped locally. The image provider may still finish the request."
                            } else { "Stopped" }.into()),
                            Update::Error(e) => {
                                let message = if this.provider.is_managed()
                                    && crate::billing::is_budget_exceeded_error(&e)
                                {
                                    "Saldo Loccle Cloud Anda telah habis. Buka Settings → Loccle Cloud untuk Top Up QRIS, atau beralih ke Settings → BYOK.".to_owned()
                                } else {
                                    e
                                };
                                turn.interrupt(message);
                            }
                            Update::Done(history) => {
                                turn.messages = history.into_iter().skip(history_len).collect();
                                turn.streaming.clear();
                                turn.status = TurnStatus::Complete;
                            }
                        }
                        chat.scroll.scroll_to_bottom();
                        if done {
                            this.agent_frame = None;
                            this.run = None;
                            if this.provider.is_managed() && this.session.is_some() {
                                this.refresh_billing_status(cx);
                            }
                        }
                        if done || artifact_ready {
                            this.save(cx);
                        }
                        cx.notify();
                    })
                    .is_err()
                    || done
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn chat_row(&self, id: usize, cx: &Context<Self>) -> impl IntoElement {
        let active = self.active == id;
        let running = self.run.as_ref().is_some_and(|r| r.chat == id);
        let is_sole_empty_chat = self.chats.len() == 1
            && self.chats[0].turns.is_empty()
            && self.chats[0].project.is_none()
            && self.chats[0].draft.is_empty();
        let can_delete = self.run.is_none()
            && self.importing.is_none()
            && !self.exporting
            && !is_sole_empty_chat;
        row()
            .gap_1()
            .px_2()
            .py(px(1.))
            .rounded_md()
            .when(active, |el| el.bg(rgb(PALE)).text_color(rgb(ACCENT)))
            .when(!active, |el| el.hover(|el| el.bg(rgb(0xeeeef3))))
            .child(
                row()
                    .id(("chat", id))
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .px_1()
                    .py(px(4.))
                    .child(icon(
                        "message-circle",
                        if active { ACCENT } else { MUTED },
                        15.,
                    ))
                    .child(div().flex_1().truncate().child(self.chats[id].title()))
                    .on_click(cx.listener(move |this, _, window, cx| this.select(id, window, cx))),
            )
            .when(running, |el| {
                el.child(Spinner::new().xsmall().color(rgb(ACCENT).into()))
            })
            .when(can_delete, |el| {
                el.child(
                    div()
                        .id(("delete-chat", id))
                        .cursor_pointer()
                        .flex_none()
                        .p(px(3.))
                        .rounded_sm()
                        .hover(|h| h.bg(rgb(0xfde8ea)))
                        .child(icon("trash", MUTED, 14.))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.request_delete_chat(id, cx)),
                        ),
                )
            })
    }

    fn sidebar(&self, cx: &Context<Self>) -> impl IntoElement {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let matches = |chat: &Chat| {
            query.is_empty()
                || chat
                    .project
                    .as_ref()
                    .is_some_and(|path| path.to_string_lossy().to_lowercase().contains(&query))
                || chat.turns.iter().any(|turn| {
                    turn.prompt().to_lowercase().contains(&query)
                        || turn.answer().to_lowercase().contains(&query)
                })
        };
        let section = |name: &'static str| {
            div()
                .px_3()
                .mt_3()
                .mb(px(2.))
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(MUTED))
                .child(name)
        };
        let mut list = column()
            .id("sidebar")
            .overflow_y_scroll()
            .flex_1()
            .gap(px(2.))
            .child(section("CHAT"));
        for (i, chat) in self.chats.iter().enumerate().rev() {
            if chat.project.is_none() && matches(chat) {
                list = list.child(self.chat_row(i, cx));
            }
        }
        list = list.child(section("PROJECTS")).child(
            row()
                .id("add-folder")
                .cursor_pointer()
                .rounded_md()
                .px_3()
                .py(px(5.))
                .hover(|e| e.bg(rgb(PALE)))
                .child(icon("folder-plus", ACCENT, 16.))
                .child("Add Folder")
                .on_click(cx.listener(|this, _, window, cx| this.pick_folder(None, window, cx))),
        );
        let mut roots = std::collections::HashSet::new();
        for (i, chat) in self.chats.iter().enumerate() {
            let Some(path) = &chat.project else { continue };
            if !roots.insert(path)
                || !self
                    .chats
                    .iter()
                    .any(|chat| chat.project.as_ref() == Some(path) && matches(chat))
            {
                continue;
            }
            let root = path.clone();
            list = list.child(
                row()
                    .id(("project", i))
                    .cursor_pointer()
                    .rounded_md()
                    .px_3()
                    .py(px(5.))
                    .hover(|el| el.bg(rgb(PALE)))
                    .child(icon("folder", MUTED, 16.))
                    .child(
                        div().flex_1().truncate().child(
                            path.file_name()
                                .unwrap_or(path.as_os_str())
                                .to_string_lossy()
                                .to_string(),
                        ),
                    )
                    .child(icon("plus", MUTED, 15.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.new_chat(Some(root.clone()), window, cx)
                    })),
            );
            for (id, _) in self
                .chats
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, c)| c.project.as_ref() == Some(path) && matches(c))
            {
                list = list.child(div().pl_4().child(self.chat_row(id, cx)));
            }
        }
        column()
            .w(px(242.))
            .h_full()
            .flex_none()
            .bg(rgb(0xf7f7fa))
            .border_r_1()
            .border_color(rgb(LINE))
            .p_3()
            .child(
                row()
                    .px_3()
                    .py_2()
                    .text_xl()
                    .font_weight(FontWeight::BOLD)
                    .child(brand_logo(26.))
                    .child("Loccle"),
            )
            .child(
                row()
                    .id("new-chat")
                    .cursor_pointer()
                    .mt_2()
                    .bg(gpui_kit::white())
                    .rounded_lg()
                    .px_3()
                    .py(px(6.))
                    .border_1()
                    .border_color(rgb(LINE))
                    .hover(|el| el.border_color(rgb(ACCENT)))
                    .child(icon("square-pen", ACCENT, 16.))
                    .child("New chat")
                    .on_click(cx.listener(|this, _, window, cx| this.new_chat(None, window, cx))),
            )
            .child(
                div()
                    .mt_2()
                    .child(Input::new(&self.search).aria_label("Search conversations")),
            )
            .child(list.when(
                !query.is_empty() && !self.chats.iter().any(matches),
                |list| {
                    list.child(
                        div()
                            .px_3()
                            .py_2()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("No matching conversations"),
                    )
                },
            ))
            .child(
                div()
                    .mt_2()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(
                        row()
                            .id("settings")
                            .px_3()
                            .py_2()
                            .rounded_lg()
                            .when(self.settings.is_some(), |el| {
                                el.bg(rgb(PALE))
                                    .text_color(rgb(ACCENT))
                                    .font_weight(FontWeight::MEDIUM)
                            })
                            .when(self.settings.is_none() && self.run.is_none(), |el| {
                                el.cursor_pointer().hover(|h| h.bg(rgb(0xeeeef3)))
                            })
                            .when(self.run.is_some(), |el| el.text_color(rgb(MUTED)))
                            .child(icon(
                                "sliders-horizontal",
                                if self.settings.is_some() {
                                    ACCENT
                                } else {
                                    MUTED
                                },
                                15.,
                            ))
                            .child(div().flex_1().child("Settings"))
                            .when(self.run.is_none(), |el| {
                                el.on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.open_settings(window, cx)
                                    }),
                                )
                            }),
                    ),
            )
            .when_some(self.storage_error.clone(), |sidebar, error| {
                sidebar.child(div().p_2().text_xs().text_color(rgb(0xac3640)).child(error))
            })
    }

    fn settings_panel(&self, form: &ProviderForm, cx: &Context<Self>) -> impl IntoElement {
        fn field(
            label: &'static str,
            hint: Option<&'static str>,
            input: &Entity<InputState>,
        ) -> impl IntoElement {
            column()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(INK))
                        .child(label),
                )
                .child(Input::new(input).aria_label(label))
                .when_some(hint, |col, text| {
                    col.child(div().text_xs().text_color(rgb(MUTED)).child(text))
                })
        }

        let current_provider_id = form.id.read(cx).value().trim().to_owned();
        let source_badge = if self.provider.is_cloud() {
            "Loccle Cloud"
        } else if self.profile.is_some() {
            "Saved profile"
        } else if self.provider.profile().is_some() {
            "Environment"
        } else {
            "Demo mode"
        };

        let status_row = |title: &'static str, ok: bool, detail: String| {
            row()
                .py_1()
                .items_start()
                .gap_2()
                .child(icon(
                    if ok { "circle-check" } else { "circle-alert" },
                    if ok { 0x16803c } else { MUTED },
                    15.,
                ))
                .child(
                    column()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(INK))
                                .child(title),
                        )
                        .child(div().text_xs().text_color(rgb(MUTED)).child(detail)),
                )
        };

        let (img_ok, img_detail) = match &self.image_provider {
            Ok(p) => (true, format!("{} · {}", p.model(), p.destination())),
            Err(err) => (false, (*err).to_owned()),
        };
        let local_deps = crate::diagnostics::collect_local_dependencies();
        let shortcuts: [(&str, &str); 8] = [
            ("Ctrl + N", "New standalone chat"),
            ("Ctrl + K", "Search conversations"),
            ("Ctrl + B", "Toggle sidebar"),
            ("Ctrl + ,", "Open or close Provider settings"),
            ("Ctrl + /", "Toggle skill picker"),
            ("Ctrl + V", "Paste image from clipboard"),
            ("Ctrl + Enter", "Send message (any skill)"),
            ("Esc", "Close active menu, drawer, or settings"),
        ];

        let form_id_entity = form.id.clone();

        column()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(rgb(0xfafafd))
            .child(
                row()
                    .w_full()
                    .h_16()
                    .px_6()
                    .bg(white())
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .flex_none()
                    .child(
                        row()
                            .gap_3()
                            .child(
                                row()
                                    .id("back-from-settings")
                                    .cursor_pointer()
                                    .gap_1()
                                    .px_2()
                                    .py_1()
                                    .rounded_lg()
                                    .border_1()
                                    .border_color(rgb(LINE))
                                    .bg(rgb(0xfafafd))
                                    .hover(|h| h.bg(rgb(0xf0f0f5)))
                                    .text_xs()
                                    .text_color(rgb(INK))
                                    .child(icon("arrow-left", MUTED, 14.))
                                    .child("Back")
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.close_settings(window, cx)
                                    })),
                            )
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Settings"),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(ACCENT))
                            .bg(rgb(PALE))
                            .rounded_full()
                            .px_3()
                            .py_1()
                            .child(source_badge),
                    ),
            )
            .child({
                let cloud_active = self.settings_tab == SettingsTab::LoccleCloud;
                let byok_active = self.settings_tab == SettingsTab::Byok;
                let cloud_sub = self.cloud_sub_label();
                let byok_sub = if self.profile.is_some() {
                    "Saved profile"
                } else if self.provider.profile().is_some() {
                    "Environment"
                } else {
                    "Custom provider"
                };

                let nav_item = |id: &'static str,
                                label: &'static str,
                                subtitle: String,
                                icon_name: &'static str,
                                active: bool,
                                tab: SettingsTab| {
                    row()
                        .id(id)
                        .cursor_pointer()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .gap_2()
                        .when(active, |el| {
                            el.bg(rgb(PALE))
                                .text_color(rgb(ACCENT))
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(!active, |el| {
                            el.text_color(rgb(INK)).hover(|h| h.bg(rgb(0xf2f2f7)))
                        })
                        .child(icon(icon_name, if active { ACCENT } else { MUTED }, 15.))
                        .child(
                            column()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().truncate().child(label))
                                .child(
                                    div()
                                        .text_xs()
                                        .truncate()
                                        .text_color(if active { rgb(ACCENT) } else { rgb(MUTED) })
                                        .child(subtitle),
                                ),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.settings_tab = tab;
                            if tab == SettingsTab::LoccleCloud && view.session.is_some() {
                                view.refresh_billing_status(cx);
                            }
                            cx.notify();
                        }))
                };

                let sub_sidebar = if self.narrow_window {
                    row()
                        .w_full()
                        .px_4()
                        .py_2()
                        .bg(white())
                        .border_b_1()
                        .border_color(rgb(LINE))
                        .gap_2()
                        .child(
                            div().flex_1().child(nav_item(
                                "settings-tab-cloud",
                                "Loccle Cloud",
                                cloud_sub,
                                "cpu",
                                cloud_active,
                                SettingsTab::LoccleCloud,
                            )),
                        )
                        .child(
                            div().flex_1().child(nav_item(
                                "settings-tab-byok",
                                "BYOK",
                                byok_sub.to_owned(),
                                "sliders-horizontal",
                                byok_active,
                                SettingsTab::Byok,
                            )),
                        )
                        .into_any_element()
                } else {
                    column()
                        .w(px(210.))
                        .flex_none()
                        .h_full()
                        .p_3()
                        .gap_1()
                        .bg(white())
                        .border_r_1()
                        .border_color(rgb(LINE))
                        .child(nav_item(
                            "settings-tab-cloud",
                            "Loccle Cloud",
                            cloud_sub,
                            "cpu",
                            cloud_active,
                            SettingsTab::LoccleCloud,
                        ))
                        .child(nav_item(
                            "settings-tab-byok",
                            "BYOK",
                            byok_sub.to_owned(),
                            "sliders-horizontal",
                            byok_active,
                            SettingsTab::Byok,
                        ))
                        .into_any_element()
                };

                let body = if cloud_active {
                    self.billing_tab_content(cx).into_any_element()
                } else {
                    column()
                        .id("provider-settings")
                        .flex_1()
                        .min_w_0()
                        .overflow_y_scroll()
                        .items_center()
                        .py_8()
                        .px_6()
                        .gap_5()
                        .child(
                            column()
                                .w_full()
                                .max_w(px(600.))
                                .bg(white())
                                .rounded_xl()
                                .border_1()
                                .border_color(rgb(LINE))
                                .shadow_xs()
                                .p_5()
                                .gap_4()
                                .child(
                                    row()
                                        .gap_3()
                                        .child(
                                            div()
                                                .p_2()
                                                .rounded_lg()
                                                .bg(rgb(PALE))
                                                .child(icon("cpu", ACCENT, 18.)),
                                        )
                                        .child(
                                            column()
                                                .child(
                                                    div()
                                                        .text_base()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .child("BYOK · Chat model provider"),
                                                )
                                                .child(div().text_xs().text_color(rgb(MUTED)).child(
                                                    "Use your own API key or local provider for chat, local image edits, Motion, Office, and Coding.",
                                                )),
                                        ),
                                )
                                .child(
                                    column()
                                        .gap_2()
                                        .child(field("Provider ID", None, &form.id))
                                        .child(row().flex_wrap().gap_1().children(
                                            loccle::llms::SUPPORTED_PROVIDERS.iter().map(|&pid| {
                                                let selected = current_provider_id == pid;
                                                let id_input = form_id_entity.clone();
                                                div()
                                                    .id(SharedString::from(format!("pid-{pid}")))
                                                    .cursor_pointer()
                                                    .px_2()
                                                    .py_0p5()
                                                    .rounded_md()
                                                    .border_1()
                                                    .text_xs()
                                                    .when(selected, |el| {
                                                        el.bg(rgb(PALE))
                                                            .border_color(rgb(ACCENT))
                                                            .text_color(rgb(ACCENT))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                    })
                                                    .when(!selected, |el| {
                                                        el.bg(rgb(0xfafafd))
                                                            .border_color(rgb(LINE))
                                                            .text_color(rgb(MUTED))
                                                            .hover(|h| h.bg(rgb(0xf2f2f7)))
                                                    })
                                                    .child(pid)
                                                    .on_click(cx.listener(
                                                        move |_, _, window, cx| {
                                                            id_input.update(cx, |state, cx| {
                                                                state.set_value(pid, window, cx);
                                                            });
                                                            cx.notify();
                                                        },
                                                    ))
                                            }),
                                        )),
                                )
                                .child(field(
                                    "API base URL",
                                    Some("Base endpoint URL without /chat/completions. Prefer HTTPS."),
                                    &form.base_url,
                                ))
                                .child(field("Model ID", None, &form.model))
                                .child(field(
                                    "API key for this launch",
                                    Some("Leave blank to keep an existing key for this provider and URL. Set PROVIDER_API_KEY in .env to keep it across launches."),
                                    &form.key,
                                ))
                                .when_some(form.error, |panel, error| {
                                    panel.child(
                                        div()
                                            .px_3()
                                            .py_2()
                                            .rounded_lg()
                                            .bg(rgb(0xffeeee))
                                            .text_xs()
                                            .text_color(rgb(0x991b1b))
                                            .child(error),
                                    )
                                })
                                .child(
                                    row()
                                        .pt_3()
                                        .border_t_1()
                                        .border_color(rgb(0xf0f0f5))
                                        .justify_between()
                                        .flex_wrap()
                                        .gap_2()
                                        .child(
                                            row()
                                                .gap_2()
                                                .child(
                                                    row()
                                                        .id("save-provider")
                                                        .cursor_pointer()
                                                        .gap_1()
                                                        .px_3()
                                                        .py_1()
                                                        .rounded_lg()
                                                        .border_1()
                                                        .border_color(rgb(ACCENT))
                                                        .bg(rgb(ACCENT))
                                                        .hover(|h| {
                                                            h.bg(rgb(0x5146b8))
                                                                .border_color(rgb(0x5146b8))
                                                        })
                                                        .text_xs()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(white())
                                                        .child(icon("check", 0xffffff, 14.))
                                                        .child("Save profile")
                                                        .on_click(cx.listener(
                                                            |view, _, window, cx| {
                                                                view.save_provider(window, cx)
                                                            },
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .id("cancel-settings")
                                                        .cursor_pointer()
                                                        .px_3()
                                                        .py_1()
                                                        .rounded_lg()
                                                        .border_1()
                                                        .border_color(rgb(LINE))
                                                        .bg(rgb(0xfafafd))
                                                        .hover(|h| h.bg(rgb(0xf0f0f5)))
                                                        .text_xs()
                                                        .text_color(rgb(INK))
                                                        .child("Cancel")
                                                        .on_click(cx.listener(
                                                            |view, _, window, cx| {
                                                                view.close_settings(window, cx)
                                                            },
                                                        )),
                                                ),
                                        )
                                        .child(
                                            row()
                                                .id("use-environment")
                                                .cursor_pointer()
                                                .gap_1()
                                                .px_2()
                                                .py_1()
                                                .rounded_lg()
                                                .hover(|h| h.bg(rgb(0xf0f0f5)))
                                                .text_xs()
                                                .text_color(rgb(MUTED))
                                                .child(icon("rotate-ccw", MUTED, 13.))
                                                .child("Use environment")
                                                .on_click(cx.listener(|view, _, window, cx| {
                                                    view.use_environment(window, cx)
                                                })),
                                        ),
                                ),
                        )
                        .child(
                            column()
                                .w_full()
                                .max_w(px(600.))
                                .bg(white())
                                .rounded_xl()
                                .border_1()
                                .border_color(rgb(LINE))
                                .p_5()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .mb_1()
                                        .child("Services & local capabilities"),
                                )
                                .child(status_row("Image provider", img_ok, img_detail))
                                .children(local_deps.into_iter().map(|dep| {
                                    let detail = match dep.guidance {
                                        Some(guide) => format!("{} — {guide}", dep.detail),
                                        None => dep.detail,
                                    };
                                    status_row(dep.name, dep.available, detail)
                                })),
                        )
                        .child(
                            column()
                                .w_full()
                                .max_w(px(600.))
                                .bg(white())
                                .rounded_xl()
                                .border_1()
                                .border_color(rgb(LINE))
                                .p_5()
                                .gap_2()
                                .child(
                                    row()
                                        .gap_2()
                                        .mb_1()
                                        .child(icon("keyboard", ACCENT, 15.))
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child("Keyboard shortcuts"),
                                        ),
                                )
                                .children(shortcuts.into_iter().map(|(keys, desc)| {
                                    row()
                                        .justify_between()
                                        .py_0p5()
                                        .text_xs()
                                        .child(div().text_color(rgb(MUTED)).child(desc))
                                        .child(
                                            div()
                                                .px_2()
                                                .py_0p5()
                                                .rounded_md()
                                                .bg(rgb(0xf6f6fa))
                                                .border_1()
                                                .border_color(rgb(LINE))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(INK))
                                                .child(keys),
                                        )
                                })),
                        )
                        .into_any_element()
                };

                div()
                    .flex()
                    .when(self.narrow_window, |el| el.flex_col())
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(sub_sidebar)
                    .child(body)
            })
    }

    fn respond_to_approval(&mut self, allowed: bool, cx: &mut Context<Self>) {
        if let Some(run) = self
            .run
            .as_mut()
            .filter(|run| run.chat == self.active && run.stop.is_some())
            && let Some(approval) = run.approval.take()
        {
            approval.respond(allowed);
            cx.notify();
        }
    }

    fn skill_picker_panel(&self, active_skill: Skill, cx: &Context<Self>) -> impl IntoElement {
        let cols = if self.narrow_window { 1 } else { 2 };
        let mut grid = column().gap_2();
        for chunk in Skill::ALL.chunks(cols) {
            let mut line = row().gap_2();
            for &skill in chunk {
                let selected = skill == active_skill;
                line = line.child(
                    row()
                        .id(SharedString::from(format!("pick-skill-{}", skill.label())))
                        .flex_1()
                        .min_w_0()
                        .cursor_pointer()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .border_1()
                        .when(selected, |el| el.bg(rgb(PALE)).border_color(rgb(ACCENT)))
                        .when(!selected, |el| {
                            el.bg(rgb(0xfafafd))
                                .border_color(rgb(LINE))
                                .hover(|h| h.bg(rgb(0xf3f3f8)).border_color(rgb(0xcbcad8)))
                        })
                        .child(icon(
                            skill.icon(),
                            if selected { ACCENT } else { MUTED },
                            16.,
                        ))
                        .child(
                            column()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if selected { rgb(ACCENT) } else { rgb(INK) })
                                        .truncate()
                                        .child(skill.label()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .truncate()
                                        .child(skill.summary()),
                                ),
                        )
                        .when(selected, |el| el.child(icon("check", ACCENT, 14.)))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.chats[view.active].skill = skill;
                            view.close_browser_workspace(cx);
                            view.skill_menu_open = false;
                            view.error = None;
                            view.input.update(cx, |state, cx| state.focus(window, cx));
                            view.save(cx);
                        })),
                );
            }
            grid = grid.child(line);
        }
        column()
            .gap_2()
            .p_3()
            .rounded_xl()
            .border_1()
            .border_color(rgb(LINE))
            .bg(white())
            .shadow_md()
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(MUTED))
                            .child("Choose a skill"),
                    )
                    .child(
                        div()
                            .id("close-skill-menu")
                            .cursor_pointer()
                            .p_1()
                            .rounded_md()
                            .hover(|h| h.bg(rgb(0xf0f0f5)))
                            .child(icon("x", MUTED, 14.))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.skill_menu_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(grid)
    }

    fn composer_attach_button(&self, chat: &Chat, cx: &Context<Self>) -> Option<AnyElement> {
        let importing = self.importing == Some(self.active);
        let disabled = self.importing.is_some();
        let pill = |id: &'static str, label: String, disabled: bool| {
            row()
                .id(id)
                .gap_1()
                .px_2()
                .py_1()
                .rounded_lg()
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(0xfafafd))
                .text_xs()
                .text_color(if disabled { rgb(MUTED) } else { rgb(INK) })
                .when(!disabled, |el| {
                    el.cursor_pointer()
                        .hover(|h| h.bg(rgb(0xf2f2f7)).border_color(rgb(ACCENT)))
                })
                .child(icon("paperclip", MUTED, 14.))
                .child(label)
        };
        if chat.skill.accepts_image_attachment() {
            let has_attachment = chat.attachment.is_some();
            return Some(
                row()
                    .id("attach-image")
                    .px_2()
                    .py_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(if has_attachment {
                        rgb(ACCENT)
                    } else {
                        rgb(LINE)
                    })
                    .bg(if has_attachment {
                        rgb(PALE)
                    } else {
                        rgb(0xfafafd)
                    })
                    .when(!disabled, |el| {
                        el.cursor_pointer()
                            .hover(|h| h.bg(rgb(0xf2f2f7)).border_color(rgb(ACCENT)))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.attach_image(images::ImageSource::Picker, window, cx)
                            }))
                    })
                    .child(icon(
                        "paperclip",
                        if importing {
                            MUTED
                        } else if has_attachment {
                            ACCENT
                        } else {
                            MUTED
                        },
                        14.,
                    ))
                    .into_any_element(),
            );
        }
        if chat.skill == Skill::Motion {
            let count = chat.motion_images.len();
            let full = count >= crate::motion::MAX_MOTION_IMAGES;
            let disabled = disabled || full;
            let label = if importing {
                "Importing…".into()
            } else if count > 0 {
                format!("Add images ({count}/{})", crate::motion::MAX_MOTION_IMAGES)
            } else {
                "Add images".into()
            };
            return Some(
                pill("attach-motion-images", label, disabled)
                    .when(!disabled, |el| {
                        el.on_click(cx.listener(|view, _, window, cx| {
                            view.attach_motion_images(
                                motion::MotionImageSource::Picker,
                                window,
                                cx,
                            );
                        }))
                    })
                    .into_any_element(),
            );
        }
        if chat.skill.office() {
            let excel = chat.skill == Skill::Excel;
            let label = if importing {
                "Reading…".into()
            } else if excel {
                "Attach .xlsx".into()
            } else {
                "Attach .docx".into()
            };
            return Some(
                pill("choose-office", label, disabled)
                    .when(!disabled, |el| {
                        el.on_click(
                            cx.listener(|view, _, window, cx| view.pick_document(window, cx)),
                        )
                    })
                    .into_any_element(),
            );
        }
        None
    }

    fn composer(&self, cx: &Context<Self>) -> impl IntoElement {
        let chat = &self.chats[self.active];
        let view = cx.weak_entity();
        let busy = self.run.is_some();
        let other = self.run.as_ref().is_some_and(|run| run.chat != self.active);
        let approval = self
            .run
            .as_ref()
            .filter(|run| !other && run.stop.is_some())
            .and_then(|run| run.approval.as_ref());
        let empty_input = !busy
            && !other
            && self.input.read(cx).value().trim().is_empty()
            && chat.design_notes.is_empty()
            && !(chat.skill.accepts_image_attachment()
                && !chat.skill.needs_attachment()
                && chat.attachment.is_some());
        let (action, action_icon, action_bg, action_hover) = if other {
            if self.run.as_ref().is_some_and(|run| run.approval.is_some()) {
                ("Review request", "shield-alert", ACCENT, 0x5146b8)
            } else {
                ("Active chat", "eye", ACCENT, 0x5146b8)
            }
        } else if busy {
            ("Stop", "square", 0xc93b47, 0xb02e3a)
        } else {
            let (label, glyph) = match chat.skill {
                Skill::GenerateImage => ("Generate", "sparkles"),
                Skill::AiImageEdit => ("Upload & edit", "upload"),
                Skill::Motion => ("Render", "clapperboard"),
                Skill::PowerPoint => ("Create deck", "presentation"),
                Skill::Browser => ("Browse", "globe"),
                Skill::Excel | Skill::Word => ("Send preview", "send-horizontal"),
                _ => ("Send", "send-horizontal"),
            };
            if empty_input {
                (label, glyph, 0x9b94d9, 0x9b94d9)
            } else {
                (label, glyph, ACCENT, 0x5146b8)
            }
        };
        column()
            .w_full()
            .max_w(px(760.))
            .when(self.narrow_window, |c| c.px_3())
            .when(!self.narrow_window, |c| c.px_6())
            .pb_5()
            .gap_2()
            .flex_none()
            .when_some(approval, |composer, approval| {
                composer.child(self.approval_panel(approval, cx))
            })
            .when_some(chat.artifact_notice.clone(), |composer, notice| {
                composer.child(div().text_sm().text_color(rgb(MUTED)).child(notice))
            })
            .when_some(self.error.clone(), |el, e| {
                el.child(div().text_color(rgb(0xac3640)).child(e))
            })
            .when(self.skill_menu_open && !busy, |composer| {
                composer.child(self.skill_picker_panel(chat.skill, cx))
            })
            .when(
                self.coding_mode_menu_open
                    && chat.skill == Skill::Coding
                    && chat.project.is_some()
                    && !busy,
                |composer| composer.child(self.coding_mode_picker_panel(chat.coding_mode, cx)),
            )
            .child(
                column()
                    .id("message-composer")
                    .gap_2()
                    .p_3()
                    .rounded_xl()
                    .when(
                        (chat.skill.accepts_image_attachment() || chat.skill == Skill::Motion)
                            && !busy,
                        |composer| {
                            composer.on_drop(cx.listener(
                                |view, paths: &ExternalPaths, window, cx| {
                                    if view.chats[view.active].skill == Skill::Motion {
                                        if !paths.paths().is_empty() {
                                            view.attach_motion_images(
                                                motion::MotionImageSource::Files(
                                                    paths.paths().to_vec(),
                                                ),
                                                window,
                                                cx,
                                            );
                                        }
                                    } else if let [path] = paths.paths() {
                                        view.attach_image(
                                            images::ImageSource::File(path.clone()),
                                            window,
                                            cx,
                                        );
                                    } else {
                                        view.error = Some("Attach one image at a time.".into());
                                        cx.notify();
                                    }
                                },
                            ))
                        },
                    )
                    .border_1()
                    .border_color(rgb(0xd5d4e3))
                    .bg(white())
                    .shadow_sm()
                    .when(!chat.design_notes.is_empty() && !busy, |composer| {
                        composer.child(column().gap_1p5().children(
                            chat.design_notes.iter().enumerate().map(|(i, note)| {
                                self.design_note_card(
                                    i,
                                    note,
                                    true,
                                    SharedString::from(format!("composer-note-{}", self.active)),
                                    cx,
                                )
                            }),
                        ))
                    })
                    .child(
                        Textarea::new(&self.input)
                            .appearance(false)
                            .aria_label("Message")
                            .on_paste(move |item, window, cx| {
                                view.update(cx, |view, cx| {
                                    view.paste_clipboard_image(item, window, cx)
                                })
                                .unwrap_or(false)
                            }),
                    )
                    .when(chat.skill.accepts_image_attachment() && !busy, |composer| {
                        composer.when_some(self.attachment_controls(chat, cx), |c, panel| {
                            c.child(panel)
                        })
                    })
                    .when(chat.skill == Skill::Motion && !busy, |composer| {
                        composer
                            .when_some(self.motion_controls(chat, cx), |c, panel| c.child(panel))
                    })
                    .when(chat.skill == Skill::Coding && !busy, |composer| {
                        composer
                            .when_some(self.coding_controls(chat, cx), |c, panel| c.child(panel))
                    })
                    .when(chat.skill == Skill::Browser && !busy, |composer| {
                        composer
                            .when_some(self.browser_controls(chat, cx), |c, panel| c.child(panel))
                    })
                    .when(chat.skill == Skill::PowerPoint && !busy, |composer| {
                        composer.child(self.presentation_controls(chat, cx))
                    })
                    .when(chat.skill.office() && !busy, |composer| {
                        composer
                            .when_some(self.office_controls(chat, cx), |c, panel| c.child(panel))
                    })
                    .when(chat.skill.uses_image_provider() && !busy, |composer| {
                        composer.child(self.media_controls(chat, cx))
                    })
                    .child(
                        row()
                            .pt_2()
                            .border_t_1()
                            .border_color(rgb(0xf0f0f5))
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .flex_wrap()
                                    .gap_2()
                                    .when(!busy, |toolbar| {
                                        toolbar.when_some(
                                            self.composer_attach_button(chat, cx),
                                            |bar, btn| bar.child(btn),
                                        )
                                    })
                                    .child(
                                        row()
                                            .id("skill-selector")
                                            .gap_1()
                                            .px_2()
                                            .py_1()
                                            .rounded_lg()
                                            .border_1()
                                            .when(self.skill_menu_open, |el| {
                                                el.bg(rgb(PALE))
                                                    .border_color(rgb(ACCENT))
                                                    .text_color(rgb(ACCENT))
                                            })
                                            .when(!self.skill_menu_open, |el| {
                                                el.bg(rgb(0xfafafd))
                                                    .border_color(rgb(LINE))
                                                    .text_color(rgb(INK))
                                            })
                                            .when(!busy, |el| {
                                                el.cursor_pointer()
                                                    .hover(|h| {
                                                        h.bg(rgb(PALE)).border_color(rgb(ACCENT))
                                                    })
                                                    .on_click(cx.listener(|view, _, _, cx| {
                                                        view.skill_menu_open =
                                                            !view.skill_menu_open;
                                                        if view.skill_menu_open {
                                                            view.coding_mode_menu_open = false;
                                                            view.model_menu_open = false;
                                                        }
                                                        cx.notify();
                                                    }))
                                            })
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(icon(chat.skill.icon(), ACCENT, 14.))
                                            .child(chat.skill.label())
                                            .child(icon(
                                                if self.skill_menu_open {
                                                    "chevron-up"
                                                } else {
                                                    "chevron-down"
                                                },
                                                MUTED,
                                                13.,
                                            )),
                                    )
                                    .when(
                                        chat.skill == Skill::Coding && chat.project.is_some(),
                                        |toolbar| {
                                            let has_git = chat
                                                .project
                                                .as_deref()
                                                .is_some_and(crate::coding::is_git_repo);
                                            toolbar
                                                .child(
                                                    row()
                                                        .id("coding-mode-selector")
                                                        .gap_1()
                                                        .px_2()
                                                        .py_1()
                                                        .rounded_lg()
                                                        .border_1()
                                                        .when(self.coding_mode_menu_open, |el| {
                                                            el.bg(rgb(PALE))
                                                                .border_color(rgb(ACCENT))
                                                                .text_color(rgb(ACCENT))
                                                        })
                                                        .when(!self.coding_mode_menu_open, |el| {
                                                            el.bg(rgb(0xfafafd))
                                                                .border_color(rgb(LINE))
                                                                .text_color(rgb(INK))
                                                        })
                                                        .when(!busy, |el| {
                                                            el.cursor_pointer()
                                                                .hover(|h| {
                                                                    h.bg(rgb(PALE))
                                                                        .border_color(rgb(ACCENT))
                                                                })
                                                                .on_click(cx.listener(
                                                                    |view, _, _, cx| {
                                                                        view.coding_mode_menu_open =
                                                                            !view
                                                                                .coding_mode_menu_open;
                                                                        if view
                                                                            .coding_mode_menu_open
                                                                        {
                                                                            view.skill_menu_open =
                                                                                false;
                                                                            view.model_menu_open =
                                                                                false;
                                                                        }
                                                                        cx.notify();
                                                                    },
                                                                ))
                                                        })
                                                        .text_xs()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(icon(
                                                            chat.coding_mode.icon(),
                                                            ACCENT,
                                                            13.,
                                                        ))
                                                        .child(chat.coding_mode.label())
                                                        .child(icon(
                                                            if self.coding_mode_menu_open {
                                                                "chevron-up"
                                                            } else {
                                                                "chevron-down"
                                                            },
                                                            MUTED,
                                                            13.,
                                                        )),
                                                )
                                                .when(has_git && !busy, |bar| {
                                                    let enabled = chat.coding_checkpoints;
                                                    bar.child(
                                                        row()
                                                            .id("coding-checkpoints")
                                                            .cursor_pointer()
                                                            .gap_1()
                                                            .px_2()
                                                            .py_1()
                                                            .rounded_lg()
                                                            .border_1()
                                                            .text_xs()
                                                            .when(enabled, |el| {
                                                                el.bg(rgb(PALE))
                                                                    .border_color(rgb(ACCENT))
                                                                    .text_color(rgb(ACCENT))
                                                                    .font_weight(
                                                                        FontWeight::SEMIBOLD,
                                                                    )
                                                            })
                                                            .when(!enabled, |el| {
                                                                el.bg(rgb(0xfafafd))
                                                                    .border_color(rgb(LINE))
                                                                    .text_color(rgb(MUTED))
                                                                    .hover(|h| h.bg(rgb(0xf2f2f7)))
                                                            })
                                                            .child(icon(
                                                                "git-branch",
                                                                if enabled { ACCENT } else { MUTED },
                                                                13.,
                                                            ))
                                                            .child(if enabled {
                                                                "Checkpoints: On"
                                                            } else {
                                                                "Checkpoints"
                                                            })
                                                            .on_click(cx.listener(
                                                                |view, _, _, cx| {
                                                                    let chat = &mut view.chats
                                                                        [view.active];
                                                                    chat.coding_checkpoints =
                                                                        !chat.coding_checkpoints;
                                                                    view.save(cx);
                                                                },
                                                            )),
                                                    )
                                                })
                                        },
                                    )
                                    .when(chat.skill == Skill::Browser && !busy, |toolbar| {
                                        let headless = chat.browser_headless;
                                        let auto_approve = chat.browser_auto_approve;
                                        let screenshots = chat.browser_screenshots;
                                        toolbar
                                            .child(
                                                row()
                                                    .id("browser-headless")
                                                    .cursor_pointer()
                                                    .gap_1()
                                                    .px_2()
                                                    .py_1()
                                                    .rounded_lg()
                                                    .border_1()
                                                    .text_xs()
                                                    .when(headless, |el| {
                                                        el.bg(rgb(PALE))
                                                            .border_color(rgb(ACCENT))
                                                            .text_color(rgb(ACCENT))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                    })
                                                    .when(!headless, |el| {
                                                        el.bg(rgb(0xfafafd))
                                                            .border_color(rgb(LINE))
                                                            .text_color(rgb(INK))
                                                            .hover(|h| h.bg(rgb(0xf2f2f7)))
                                                    })
                                                    .child(icon(
                                                        if headless { "eye-off" } else { "eye" },
                                                        if headless { ACCENT } else { MUTED },
                                                        13.,
                                                    ))
                                                    .child(if headless {
                                                        "Headless"
                                                    } else {
                                                        "Visible window"
                                                    })
                                                    .on_click(cx.listener(|view, _, _, cx| {
                                                        let chat = &mut view.chats[view.active];
                                                        chat.browser_headless =
                                                            !chat.browser_headless;
                                                        view.save(cx);
                                                    })),
                                            )
                                            .child(
                                                row()
                                                    .id("browser-approval")
                                                    .cursor_pointer()
                                                    .gap_1()
                                                    .px_2()
                                                    .py_1()
                                                    .rounded_lg()
                                                    .border_1()
                                                    .text_xs()
                                                    .when(auto_approve, |el| {
                                                        el.bg(rgb(PALE))
                                                            .border_color(rgb(ACCENT))
                                                            .text_color(rgb(ACCENT))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                    })
                                                    .when(!auto_approve, |el| {
                                                        el.bg(rgb(0xfafafd))
                                                            .border_color(rgb(LINE))
                                                            .text_color(rgb(INK))
                                                            .hover(|h| h.bg(rgb(0xf2f2f7)))
                                                    })
                                                    .child(icon(
                                                        if auto_approve {
                                                            "zap"
                                                        } else {
                                                            "shield-check"
                                                        },
                                                        if auto_approve { ACCENT } else { MUTED },
                                                        13.,
                                                    ))
                                                    .child(if auto_approve {
                                                        "Auto-approve"
                                                    } else {
                                                        "Ask each step"
                                                    })
                                                    .on_click(cx.listener(|view, _, _, cx| {
                                                        let chat = &mut view.chats[view.active];
                                                        chat.browser_auto_approve =
                                                            !chat.browser_auto_approve;
                                                        view.save(cx);
                                                    })),
                                            )
                                            .child(
                                                row()
                                                    .id("browser-screenshots")
                                                    .cursor_pointer()
                                                    .gap_1()
                                                    .px_2()
                                                    .py_1()
                                                    .rounded_lg()
                                                    .border_1()
                                                    .text_xs()
                                                    .when(screenshots, |el| {
                                                        el.bg(rgb(PALE))
                                                            .border_color(rgb(ACCENT))
                                                            .text_color(rgb(ACCENT))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                    })
                                                    .when(!screenshots, |el| {
                                                        el.bg(rgb(0xfafafd))
                                                            .border_color(rgb(LINE))
                                                            .text_color(rgb(MUTED))
                                                            .hover(|h| h.bg(rgb(0xf2f2f7)))
                                                    })
                                                    .child(icon(
                                                        "image",
                                                        if screenshots { ACCENT } else { MUTED },
                                                        13.,
                                                    ))
                                                    .child(if screenshots {
                                                        "Screenshots: On"
                                                    } else {
                                                        "Screenshots: Off"
                                                    })
                                                    .on_click(cx.listener(|view, _, _, cx| {
                                                        let chat = &mut view.chats[view.active];
                                                        chat.browser_screenshots =
                                                            !chat.browser_screenshots;
                                                        view.save(cx);
                                                    })),
                                            )
                                    })
                                    .when(
                                        chat.skill == Skill::General
                                            && chat.project.is_some()
                                            && self.provider.is_configured()
                                            && !busy,
                                        |toolbar| {
                                            let enabled = self.chats[self.active].file_tools;
                                            toolbar.child(
                                                div()
                                                    .id("file-tools")
                                                    .cursor_pointer()
                                                    .px_2()
                                                    .py_1()
                                                    .rounded_lg()
                                                    .border_1()
                                                    .text_xs()
                                                    .when(enabled, |el| {
                                                        el.bg(rgb(PALE))
                                                            .border_color(rgb(ACCENT))
                                                            .text_color(rgb(ACCENT))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                    })
                                                    .when(!enabled, |el| {
                                                        el.bg(rgb(0xfafafd))
                                                            .border_color(rgb(LINE))
                                                            .text_color(rgb(MUTED))
                                                            .hover(|h| h.bg(rgb(0xf2f2f7)))
                                                    })
                                                    .child(if enabled {
                                                        "File tools: On"
                                                    } else {
                                                        "File tools: Off"
                                                    })
                                                    .on_click(cx.listener(|view, _, _, cx| {
                                                        let chat = &mut view.chats[view.active];
                                                        chat.file_tools = !chat.file_tools;
                                                        cx.notify();
                                                    })),
                                            )
                                        },
                                    )
                                    .child({
                                        let active_label = if self.provider.is_demo()
                                            && self.session.is_some()
                                            && self.billing.is_connecting_cloud()
                                        {
                                            "Loading models…".to_owned()
                                        } else {
                                            self.provider.label().to_owned()
                                        };
                                        row()
                                            .id("model-selector")
                                            .gap_1()
                                            .px_2()
                                            .py_1()
                                            .max_w(px(210.))
                                            .rounded_lg()
                                            .border_1()
                                            .when(self.model_menu_open, |el| {
                                                el.bg(rgb(PALE))
                                                    .border_color(rgb(ACCENT))
                                                    .text_color(rgb(ACCENT))
                                            })
                                            .when(!self.model_menu_open, |el| {
                                                el.bg(rgb(0xfafafd))
                                                    .border_color(rgb(LINE))
                                                    .text_color(rgb(INK))
                                            })
                                            .when(!busy, |el| {
                                                el.cursor_pointer()
                                                    .hover(|h| {
                                                        h.bg(rgb(PALE)).border_color(rgb(ACCENT))
                                                    })
                                                    .on_click(cx.listener(
                                                        |view, _, window, cx| {
                                                            view.toggle_model_menu(window, cx);
                                                        },
                                                    ))
                                            })
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(icon(
                                                "cpu",
                                                if self.model_menu_open
                                                    || self.provider.is_cloud()
                                                {
                                                    ACCENT
                                                } else {
                                                    MUTED
                                                },
                                                13.,
                                            ))
                                            .child(div().flex_1().min_w_0().truncate().child(active_label))
                                            .child(icon(
                                                if self.model_menu_open {
                                                    "chevron-up"
                                                } else {
                                                    "chevron-down"
                                                },
                                                MUTED,
                                                13.,
                                            ))
                                    }),
                            )
                            .child(
                                row()
                                    .id("submit")
                                    .flex_none()
                                    .gap_1()
                                    .px_3()
                                    .py_1()
                                    .rounded_lg()
                                    .border_1()
                                    .border_color(rgb(action_bg))
                                    .bg(rgb(action_bg))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(white())
                                    .when(!empty_input, |el| {
                                        el.cursor_pointer().hover(|h| {
                                            h.bg(rgb(action_hover)).border_color(rgb(action_hover))
                                        })
                                    })
                                    .child(icon(action_icon, 0xffffff, 14.))
                                    .child(action)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if let Some(run) = &mut this.run {
                                            if run.chat != this.active {
                                                let id = run.chat;
                                                this.select(id, window, cx);
                                            } else if let Some(stop) = run.stop.take() {
                                                let _ = stop.send(());
                                                run.approval = None;
                                                cx.notify();
                                            }
                                        } else {
                                            this.send(window, cx);
                                        }
                                    })),
                            ),
                    ),
            )
            .child(div().text_center().text_xs().text_color(rgb(MUTED)).child(
                if chat.skill.office() {
                    "Send preview shares the text above and your prompt with the chat provider"
                } else if chat.skill == Skill::AiImageEdit {
                    "Choose Upload & edit to send the selected image"
                } else if chat.skill.accepts_image_attachment() || chat.skill == Skill::Motion {
                    "Enter to send   ·   Shift + Enter for a new line   ·   Ctrl + V to paste image"
                } else {
                    "Enter to send   ·   Shift + Enter for a new line"
                },
            ))
    }
}

impl Desktop {
    fn sidebar_toggle_button(&self, cx: &Context<Self>) -> impl IntoElement {
        let open = if self.narrow_window {
            self.compact_drawer_open
        } else {
            self.sidebar_visible
        };
        div()
            .id("toggle-sidebar")
            .cursor_pointer()
            .p_1()
            .rounded_md()
            .hover(|h| h.bg(rgb(0xf0f0f5)))
            .child(icon(
                if open {
                    "panel-left-close"
                } else {
                    "panel-left-open"
                },
                MUTED,
                16.,
            ))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
    }

    fn bind_root_actions(&self, root: Div, cx: &Context<Self>) -> Div {
        // Clicks on the native page go straight to the WebView; any click on Loccle's own UI
        // must take keyboard focus back so typing never reaches the page.
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let root = root.capture_any_mouse_down(cx.listener(|this, _, _, _| {
            if let Some(panel) = &this.qa {
                panel.release_native_focus();
            }
        }));
        root.on_action(cx.listener(|this, _: &NewChat, window, cx| {
            this.new_chat(None, window, cx);
        }))
        .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
            if this.narrow_window {
                this.compact_drawer_open = true;
            } else {
                this.sidebar_visible = true;
            }
            this.search.update(cx, |state, cx| state.focus(window, cx));
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
            this.toggle_sidebar(cx);
        }))
        .on_action(cx.listener(|this, _: &ToggleSettings, window, cx| {
            if this.settings.is_some() {
                this.close_settings(window, cx);
            } else if this.run.is_none() {
                this.open_settings(window, cx);
            }
        }))
        .on_action(cx.listener(|this, _: &ToggleSkillMenu, _, cx| {
            if this.run.is_none() && this.settings.is_none() {
                this.skill_menu_open = !this.skill_menu_open;
                cx.notify();
            }
        }))
        .on_action(cx.listener(|this, _: &SubmitMessage, window, cx| {
            if this.settings.is_none() && this.run.is_none() && this.pending_delete_chat.is_none() {
                this.send(window, cx);
            }
        }))
        .on_action(cx.listener(|this, _: &DismissOverlay, window, cx| {
            this.dismiss_overlays(window, cx);
        }))
    }
    fn delete_chat_dialog(&self, index: usize, cx: &Context<Self>) -> impl IntoElement {
        let chat = &self.chats[index];
        let title = chat.title();
        let motion_count = chat
            .turns
            .iter()
            .map(|turn| turn.motions.len())
            .sum::<usize>();
        let detail = if motion_count > 0 {
            format!(
                "Chat “{title}” beserta {motion_count} file video/preview Motion di dalamnya akan dihapus permanen."
            )
        } else {
            format!("Chat “{title}” akan dihapus permanen dari workspace.")
        };

        div()
            .id("delete-chat-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(rgba(0x16182266))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.cancel_delete_chat(cx)),
            )
            .child(
                column()
                    .w(px(380.))
                    .max_w_full()
                    .gap_3()
                    .p_5()
                    .rounded_xl()
                    .bg(white())
                    .border_1()
                    .border_color(rgb(LINE))
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        row()
                            .gap_2()
                            .child(
                                div()
                                    .p_2()
                                    .rounded_lg()
                                    .bg(rgb(0xfde8ea))
                                    .child(icon("trash", 0xc81e1e, 16.)),
                            )
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(INK))
                                    .child("Hapus chat?"),
                            ),
                    )
                    .child(div().text_sm().text_color(rgb(MUTED)).child(detail))
                    .child(
                        row()
                            .mt_1()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("cancel-delete-chat")
                                    .ghost()
                                    .label("Batal")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.cancel_delete_chat(cx)),
                                    ),
                            )
                            .child(
                                div()
                                    .id("confirm-delete-chat")
                                    .cursor_pointer()
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .bg(rgb(0xdc2626))
                                    .hover(|h| h.bg(rgb(0xb91c1c)))
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(white())
                                    .child("Hapus")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_delete_chat(window, cx)
                                    })),
                            ),
                    ),
            )
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.narrow_window =
            window.viewport_size().width < px(if self.qa.is_some() { 1240. } else { 760. });
        let docked_sidebar = !self.narrow_window && self.sidebar_visible;
        let overlay_sidebar = self.narrow_window && self.compact_drawer_open;
        let pending_delete = self
            .pending_delete_chat
            .filter(|&idx| idx < self.chats.len());

        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some(panel) = &self.qa {
            panel.block_native(
                self.settings.is_some()
                    || overlay_sidebar
                    || pending_delete.is_some()
                    || self.model_menu_open
                    || self.skill_menu_open
                    || self.coding_mode_menu_open,
            );
        }
        if let Some(form) = &self.settings {
            let root = div()
                .relative()
                .size_full()
                .flex()
                .bg(white())
                .text_color(rgb(INK))
                .text_sm()
                .when(docked_sidebar, |el| el.child(self.sidebar(cx)))
                .child(self.settings_panel(form, cx))
                .when(overlay_sidebar, |el| {
                    el.child(
                        div()
                            .id("sidebar-backdrop")
                            .absolute()
                            .inset_0()
                            .flex()
                            .bg(rgba(0x16182266))
                            .child(self.sidebar(cx))
                            .child(div().flex_1().h_full().on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.compact_drawer_open = false;
                                    cx.notify();
                                }),
                            )),
                    )
                })
                .when_some(pending_delete, |el, idx| {
                    el.child(self.delete_chat_dialog(idx, cx))
                });
            return self.bind_root_actions(root, cx);
        }
        let chat = &self.chats[self.active];
        let hint = match chat.skill {
            Skill::GenerateImage => "Describe the image you want to generate.",
            Skill::AiImageEdit => "Attach an image and describe what to change.",
            Skill::Motion => "Attach images and describe your timeline, titles, and transitions.",
            Skill::PowerPoint => "Describe the presentation topic, audience, and slide goals.",
            Skill::Coding if chat.project.is_some() => {
                "Ask to inspect files, propose a reviewed patch, or run tests."
            }
            Skill::Coding => "Discuss code and examples, or open a Project folder to edit files.",
            Skill::Browser => {
                "Ask Loccle to open a URL, click, fill forms, or inspect a live web page."
            }
            _ if self.billing.activating_cloud
                || (self.provider.is_demo()
                    && self.session.is_some()
                    && self.billing.is_connecting_cloud()) =>
            {
                "Connecting to Loccle Cloud…"
            }
            _ => self.provider.hint(),
        };
        let title = chat
            .project
            .as_ref()
            .map(|p| format!("{}  /  {}", p.display(), chat.title()))
            .unwrap_or_else(|| chat.title());
        let mut body = column()
            .id(("history", self.active))
            .overflow_y_scroll()
            .track_scroll(&chat.scroll)
            .flex_1()
            .w_full()
            .items_center()
            .py_6()
            .gap_6();
        if chat.turns.is_empty() {
            body = body
                .justify_center()
                .child(
                    div()
                        .p_4()
                        .rounded_2xl()
                        .bg(rgb(PALE))
                        .child(brand_logo(36.)),
                )
                .child(
                    column()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_3xl()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("How can I help?"),
                        )
                        .child(div().text_color(rgb(MUTED)).child(hint)),
                );
        }
        let active_run = self.run.as_ref().filter(|run| run.chat == self.active);
        let approval_pending = active_run.is_some_and(|run| run.approval.is_some());
        let active_progress = active_run
            .filter(|run| run.approval.is_none())
            .and_then(|run| run.progress);
        for (index, turn) in chat.turns.iter().enumerate() {
            let answer = turn.answer();
            let running_label = if matches!(turn.status, TurnStatus::Running) && !approval_pending {
                active_progress.or_else(|| answer.is_empty().then_some("Thinking…"))
            } else {
                None
            };
            body = body.child(
                column()
                    .w_full()
                    .max_w(px(760.))
                    .when(self.narrow_window, |c| c.px_3())
                    .when(!self.narrow_window, |c| c.px_6())
                    .gap_3()
                    .flex_none()
                    .text_sm()
                    .child(
                        div().flex().justify_end().child(
                            column()
                                .max_w(relative(0.85))
                                .bg(rgb(0xf3f3f8))
                                .rounded_xl()
                                .px_4()
                                .py_2()
                                .gap_2()
                                .when_some(turn.attachment.as_ref(), |bubble, attached| {
                                    let thumb_path =
                                        self.storage.as_ref().map(|s| s.artifacts().path(attached));
                                    let w = attached.width.max(1) as f32;
                                    let h = attached.height.max(1) as f32;
                                    let scale = (240.0 / w).min(160.0 / h).min(1.0);
                                    let thumb_w = (w * scale).max(48.0);
                                    let thumb_h = (h * scale).max(48.0);
                                    bubble.child(
                                        column()
                                            .gap_1()
                                            .when_some(thumb_path, |col, path| {
                                                col.child(
                                                    div()
                                                        .w(px(thumb_w))
                                                        .h(px(thumb_h))
                                                        .rounded_lg()
                                                        .overflow_hidden()
                                                        .border_1()
                                                        .border_color(rgb(LINE))
                                                        .bg(rgb(0xe8e8f0))
                                                        .child(
                                                            img(path)
                                                                .size_full()
                                                                .object_fit(ObjectFit::Contain),
                                                        ),
                                                )
                                            })
                                            .child(
                                                row()
                                                    .gap_1()
                                                    .text_xs()
                                                    .text_color(rgb(MUTED))
                                                    .child(icon("image", MUTED, 12.))
                                                    .child(format!(
                                                        "{} · {} × {}",
                                                        attached.name,
                                                        attached.width,
                                                        attached.height
                                                    )),
                                            ),
                                    )
                                })
                                .when(!turn.design_notes.is_empty(), |bubble| {
                                    bubble.child(column().gap_1p5().children(
                                        turn.design_notes.iter().enumerate().map(|(ni, note)| {
                                            self.design_note_card(
                                                ni,
                                                note,
                                                false,
                                                SharedString::from(format!(
                                                    "turn-note-{}-{index}",
                                                    self.active
                                                )),
                                                cx,
                                            )
                                        }),
                                    ))
                                })
                                .when(!turn.prompt().is_empty(), |bubble| bubble.child(turn.prompt())),
                        ),
                    )
                    .when(!turn.coding_events.is_empty(), |turn_col| {
                        turn_col.child(self.coding_activity_group(index, &turn.coding_events, cx))
                    })
                    .when(!turn.browser_events.is_empty(), |turn_col| {
                        turn_col.child(self.browser_activity_group(index, &turn.browser_events, cx))
                    })
                    .when(!answer.is_empty(), |turn_col| {
                        turn_col.child(
                            TextView::markdown(
                                SharedString::from(format!("answer-{}-{index}", self.active)),
                                answer.clone(),
                            )
                            .selectable(true),
                        )
                    })
                    .when(
                        turn.office_skill == Some(Skill::Excel)
                            && matches!(turn.status, TurnStatus::Complete)
                            && !answer.trim().is_empty(),
                        |card| card.child(self.report_button(index, cx)),
                    )
                    .children(
                        turn.documents
                            .iter()
                            .map(|output| self.document_card(output, cx)),
                    )
                    .children(
                        turn.decks
                            .iter()
                            .map(|deck| self.presentation_card(deck, cx)),
                    )
                    .children(turn.images.iter().map(|image| {
                        self.image_card(image, turn.attachment.as_ref(), turn.remote_image, cx)
                    }))
                    .children(turn.motions.iter().map(|clip| self.motion_card(clip, cx)))
                    .when_some(
                        match &turn.status {
                            TurnStatus::Incomplete(notice) => Some(notice.clone()),
                            _ => None,
                        },
                        |e, n| e.child(div().text_sm().text_color(rgb(MUTED)).child(n)),
                    )
                    .when_some(running_label, |turn_col, stage| {
                        turn_col.child(
                            row()
                                .gap_2()
                                .py_1()
                                .child(Spinner::new().small().color(rgb(ACCENT).into()))
                                .child(
                                    ShimmerText::new(stage)
                                        .id(SharedString::from(format!(
                                            "turn-progress-{}-{index}",
                                            self.active
                                        )))
                                        .text_sm()
                                        .text_color(rgb(MUTED)),
                                ),
                        )
                    }),
            );
        }
        let root = div()
            .relative()
            .size_full()
            .flex()
            .bg(white())
            .text_color(rgb(INK))
            .text_sm()
            .when(docked_sidebar, |el| el.child(self.sidebar(cx)))
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .child(
                        row()
                            .w_full()
                            .h_16()
                            .when(self.narrow_window, |r| r.px_3())
                            .when(!self.narrow_window, |r| r.px_6())
                            .justify_between()
                            .border_b_1()
                            .border_color(rgb(LINE))
                            .flex_none()
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.sidebar_toggle_button(cx))
                                    .when(chat.project.is_some(), |r| {
                                        r.child(icon("folder-open", ACCENT, 16.))
                                    })
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(title),
                                    ),
                            )
                            .when(
                                chat.project.is_some() && chat.skill == Skill::Coding,
                                |bar| {
                                    let open = self.qa.is_some();
                                    let checking = self.agent_frame.is_some();
                                    bar.child(
                                        row()
                                            .id("browser-workspace-toggle")
                                            .cursor_pointer()
                                            .gap_1p5()
                                            .px_2p5()
                                            .py_1()
                                            .rounded_md()
                                            .border_1()
                                            .border_color(if open {
                                                rgb(ACCENT)
                                            } else {
                                                rgb(LINE)
                                            })
                                            .bg(if open { rgb(PALE) } else { rgb(0xffffff) })
                                            .hover(|s| {
                                                s.bg(if open { rgb(PALE) } else { rgb(0xf6f6fa) })
                                            })
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if open { rgb(ACCENT) } else { rgb(INK) })
                                            .child(icon(
                                                "globe",
                                                if open { ACCENT } else { MUTED },
                                                14.,
                                            ))
                                            .child("Browser")
                                            .when(!open && checking, |el| {
                                                el.child(
                                                    div()
                                                        .size(px(6.))
                                                        .rounded_full()
                                                        .bg(rgb(ACCENT)),
                                                )
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.toggle_browser_workspace(window, cx);
                                            })),
                                    )
                                },
                            ),
                    )
                    .when_some(
                        chat.project.clone().filter(|path| !path.is_dir()),
                        |pane, path| {
                            pane.child(
                                row()
                                    .w_full()
                                    .px_6()
                                    .py_2()
                                    .bg(rgb(PALE))
                                    .flex_none()
                                    .child(div().flex_1().child("Project folder is unavailable"))
                                    .child(
                                        div()
                                            .id("reconnect")
                                            .cursor_pointer()
                                            .text_color(rgb(ACCENT))
                                            .child("Reconnect")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.pick_folder(Some(path.clone()), window, cx);
                                            })),
                                    ),
                            )
                        },
                    )
                    .child(body)
                    .child(self.composer(cx)),
            )
            .when_some(self.qa.as_ref(), |el, panel| {
                el.child(self.qa_panel(panel, window, cx))
            })
            .when(overlay_sidebar, |el| {
                el.child(
                    div()
                        .id("sidebar-backdrop")
                        .absolute()
                        .inset_0()
                        .flex()
                        .bg(rgba(0x16182266))
                        .child(self.sidebar(cx))
                        .child(div().flex_1().h_full().on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.compact_drawer_open = false;
                                cx.notify();
                            }),
                        )),
                )
            })
            .when_some(pending_delete, |el, idx| {
                el.child(self.delete_chat_dialog(idx, cx))
            })
            .when(self.model_menu_open && self.run.is_none(), |el| {
                el.child(self.model_picker_panel(cx))
            });
        self.bind_root_actions(root, cx)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{Chat, Desktop, Storage, Turn, TurnStatus, Workspace};
    use gpui_kit::{AppContext, WindowOptions};
    use std::time::Duration;

    #[test]
    fn workspace_restores_project_draft_and_sdk_messages() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("project");
        let workspace = Workspace {
            active: 1,
            chats: vec![
                Chat::default(),
                Chat {
                    project: Some(project.clone()),
                    draft: "Draft for next time".into(),
                    turns: vec![Turn {
                        messages: vec![loccle::AgentMessage::user("First message")],
                        status: TurnStatus::Running,
                        attachment: None,
                        design_notes: vec![],
                        hide_prompt: false,
                        images: Vec::new(),
                        motions: Vec::new(),
                        remote_image: false,
                        office_skill: None,
                        documents: vec![],
                        decks: vec![],
                        coding_events: vec![],
                        browser_events: vec![],
                        streaming: "unsaved partial response".into(),
                    }],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        {
            let storage = Storage::in_directory(directory.path().to_owned()).unwrap();
            storage.save(&workspace).unwrap();
            assert!(Storage::in_directory(directory.path().to_owned()).is_err());
        }
        let reopened = Storage::in_directory(directory.path().to_owned()).unwrap();
        let saved: Workspace = reopened.load().unwrap().unwrap();
        assert_eq!(saved.active, 1);
        assert!(saved.chats[0].project.is_none());
        let chat = &saved.chats[1];
        assert_eq!(chat.project.as_ref(), Some(&project));
        assert_eq!(chat.draft, "Draft for next time");
        assert_eq!(chat.turns[0].prompt(), "First message");
        assert!(matches!(chat.turns[0].status, TurnStatus::Running));
        assert!(chat.turns[0].streaming.is_empty());
    }

    #[test]
    fn extract_pasted_image_paths_accepts_existing_images_and_rejects_plain_text() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("screen.png");
        let txt = dir.path().join("notes.txt");
        std::fs::write(&png, b"fake").unwrap();
        std::fs::write(&txt, b"hello").unwrap();

        let uri = url::Url::from_file_path(&png).unwrap();
        assert_eq!(
            super::extract_pasted_image_paths(uri.as_str()),
            vec![png.clone()]
        );
        assert_eq!(
            super::extract_pasted_image_paths(&png.to_string_lossy()),
            vec![png.clone()]
        );
        assert!(super::extract_pasted_image_paths(&txt.to_string_lossy()).is_empty());
        assert!(super::extract_pasted_image_paths("just some normal text").is_empty());
        assert!(super::extract_pasted_image_paths("https://example.com/pic.png").is_empty());
        let mixed = format!("{}\nnot a file", uri);
        assert!(super::extract_pasted_image_paths(&mixed).is_empty());
    }

    #[test]
    fn incomplete_turn_preserves_prompt_and_coding_progress_in_model_history() {
        use crate::coding::{CodingActivity, CommandOutcome, FileDiffAction, FileDiffPreview};
        let chat = Chat {
            turns: vec![
                Turn {
                    messages: vec![
                        loccle::AgentMessage::user("Cek alur order IGD"),
                        loccle::AgentMessage::new(
                            loccle::AgentMessageRole::Assistant,
                            vec![loccle::AgentMessagePart::text("Masuk ke tabel transfer.")],
                        ),
                    ],
                    status: TurnStatus::Complete,
                    attachment: None,
                    design_notes: vec![],
                    hide_prompt: false,
                    images: Vec::new(),
                    motions: Vec::new(),
                    remote_image: false,
                    office_skill: None,
                    documents: vec![],
                    decks: vec![],
                    coding_events: vec![],
                    browser_events: vec![],
                    streaming: String::new(),
                },
                Turn {
                    messages: vec![loccle::AgentMessage::user(
                        "Tambahkan kondisi pasien sebelum ditransfer",
                    )],
                    status: TurnStatus::Incomplete("Provider request failed.".into()),
                    attachment: None,
                    design_notes: vec![],
                    hide_prompt: false,
                    images: Vec::new(),
                    motions: Vec::new(),
                    remote_image: false,
                    office_skill: None,
                    documents: vec![],
                    decks: vec![],
                    coding_events: vec![
                        CodingActivity::PatchApplied {
                            diffs: vec![FileDiffPreview {
                                path: "app/Models/Transfer.php".into(),
                                action: FileDiffAction::Update,
                                unified_diff: String::new(),
                                added: 4,
                                removed: 1,
                            }],
                        },
                        CodingActivity::CommandRuns(vec![CommandOutcome {
                            command: "git diff --check; git status --short".into(),
                            success: true,
                            output: "M app/Models/Transfer.php".into(),
                            error: None,
                        }]),
                    ],
                    browser_events: vec![],
                    streaming: String::new(),
                },
            ],
            ..Default::default()
        };
        let history = chat.model_history();
        assert_eq!(history.len(), 4);
        assert_eq!(history[0].role, loccle::AgentMessageRole::User);
        assert_eq!(history[1].role, loccle::AgentMessageRole::Assistant);
        assert_eq!(history[2].role, loccle::AgentMessageRole::User);
        assert_eq!(
            history[2].text(),
            "Tambahkan kondisi pasien sebelum ditransfer"
        );
        assert_eq!(history[3].role, loccle::AgentMessageRole::Assistant);
        let summary = history[3].text();
        assert!(summary.contains("app/Models/Transfer.php"));
        assert!(summary.contains("git diff --check; git status --short"));
        assert!(summary.contains("Provider request failed."));
    }

    #[test]
    fn turn_answer_skips_empty_tool_call_assistant_messages() {
        let turn = Turn {
            messages: vec![
                loccle::AgentMessage::user("Cek tabel order"),
                loccle::AgentMessage::new(loccle::AgentMessageRole::Assistant, vec![]),
                loccle::AgentMessage::new(loccle::AgentMessageRole::Tool, vec![]),
                loccle::AgentMessage::new(
                    loccle::AgentMessageRole::Assistant,
                    vec![loccle::AgentMessagePart::text("   \n\n  ")],
                ),
                loccle::AgentMessage::new(loccle::AgentMessageRole::Tool, vec![]),
                loccle::AgentMessage::new(
                    loccle::AgentMessageRole::Assistant,
                    vec![loccle::AgentMessagePart::text(
                        "\nDiambil dari tabel `transfer`.",
                    )],
                ),
            ],
            status: TurnStatus::Complete,
            attachment: None,
            design_notes: vec![],
            hide_prompt: false,
            images: Vec::new(),
            motions: Vec::new(),
            remote_image: false,
            office_skill: None,
            documents: vec![],
            decks: vec![],
            coding_events: vec![],
            browser_events: vec![],
            streaming: String::new(),
        };
        assert_eq!(turn.answer(), "Diambil dari tabel `transfer`.");
    }

    #[test]
    fn workspace_migrates_v1_and_recovers_invalid_active_index() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("workspace.json"),
            r#"{"version":1,"profile":null,"chats":[{"project":null,"turns":[],"draft":"legacy draft"}],"active":5}"#,
        )
        .unwrap();
        let storage = Storage::in_directory(directory.path().to_owned()).unwrap();
        let outcome = storage.load_or_recover(Workspace::migrate).unwrap();
        match outcome {
            crate::storage::LoadOutcome::Migrated {
                workspace,
                from_version,
            } => {
                assert_eq!(from_version, 1);
                assert_eq!(workspace.version, crate::storage::CURRENT_WORKSPACE_VERSION);
                assert_eq!(workspace.active, 0);
                assert_eq!(workspace.chats[0].draft, "legacy draft");
            }
            _ => panic!("Expected migrated workspace"),
        }
        // Empty chats list also normalizes cleanly
        let normalized = Workspace::migrate(
            crate::storage::CURRENT_WORKSPACE_VERSION,
            serde_json::json!({"version":2,"chats":[],"active":0}),
        )
        .unwrap();
        assert_eq!(normalized.chats.len(), 1);
        assert_eq!(normalized.active, 0);
    }

    #[test]
    fn workspace_restores_motion_skill_attachments_and_clips() {
        let directory = tempfile::tempdir().unwrap();
        let image_store = crate::artifacts::ImageStore::new(directory.path().join("artifacts"));
        let sample = directory.path().join("slide.png");
        image::RgbaImage::from_pixel(32, 32, image::Rgba([20, 120, 220, 255]))
            .save(&sample)
            .unwrap();
        let attached = image_store.import(&sample).unwrap();
        let clip = crate::motion::MotionClip {
            id: uuid::Uuid::new_v4(),
            name: "promo.mp4".into(),
            width: 640,
            height: 360,
            fps: 24,
            duration_ms: 5000,
            format: crate::motion::VideoFormat::Mp4,
            scenes: vec![crate::motion::SceneSummary {
                start_ms: 0,
                end_ms: 5000,
                image: Some("img-1".into()),
                title: Some("Promo".into()),
                transition: "cut".into(),
            }],
            overlays: vec![],
        };
        let workspace = Workspace {
            active: 0,
            chats: vec![Chat {
                skill: crate::skills::Skill::Motion,
                motion_images: vec![attached.clone()],
                turns: vec![Turn {
                    messages: vec![loccle::AgentMessage::user("Make a 5s promo")],
                    status: TurnStatus::Complete,
                    attachment: None,
                    design_notes: vec![],
                    hide_prompt: false,
                    images: Vec::new(),
                    motions: vec![clip.clone()],
                    remote_image: false,
                    office_skill: None,
                    documents: vec![],
                    decks: vec![],
                    coding_events: vec![],
                    browser_events: vec![],
                    streaming: String::new(),
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let storage = Storage::in_directory(directory.path().to_owned()).unwrap();
        storage.save(&workspace).unwrap();
        let restored: Workspace = storage.load().unwrap().unwrap();
        assert_eq!(restored.chats[0].skill, crate::skills::Skill::Motion);
        assert_eq!(restored.chats[0].motion_images.len(), 1);
        assert_eq!(restored.chats[0].motion_images[0].id(), attached.id());
        assert_eq!(restored.chats[0].turns[0].motions.len(), 1);
        assert_eq!(restored.chats[0].turns[0].motions[0].id, clip.id);
        assert_eq!(restored.chats[0].turns[0].motions[0].duration_ms, 5000);
    }

    #[test]
    fn workspace_restores_coding_skill_and_activity_cards() {
        use crate::coding::{
            CheckpointRecord, CodingActivity, CommandOutcome, FileDiffAction, FileDiffPreview,
        };
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("repo");
        let events = vec![
            CodingActivity::Checkpoint(CheckpointRecord {
                id: "ckpt1".into(),
                ref_name: "refs/loccle-desktop/checkpoints/ckpt1".into(),
                head_commit: "abc1234567890".into(),
                short_ref: "abc1234".into(),
                restored: false,
            }),
            CodingActivity::PatchApplied {
                diffs: vec![FileDiffPreview {
                    path: "src/lib.rs".into(),
                    action: FileDiffAction::Update,
                    unified_diff: "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-old\n+new\n"
                        .into(),
                    added: 1,
                    removed: 1,
                }],
            },
            CodingActivity::CommandRuns(vec![CommandOutcome {
                command: "cargo test".into(),
                success: true,
                output: "test result: ok.".into(),
                error: None,
            }]),
        ];
        let workspace = Workspace {
            active: 0,
            chats: vec![Chat {
                project: Some(project.clone()),
                skill: crate::skills::Skill::Coding,
                coding_checkpoints: true,
                turns: vec![Turn {
                    messages: vec![loccle::AgentMessage::user("Fix lib.rs and run tests")],
                    status: TurnStatus::Complete,
                    attachment: None,
                    design_notes: vec![],
                    hide_prompt: false,
                    images: Vec::new(),
                    motions: Vec::new(),
                    remote_image: false,
                    office_skill: None,
                    documents: vec![],
                    decks: vec![],
                    coding_events: events.clone(),
                    browser_events: vec![],
                    streaming: String::new(),
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let storage = Storage::in_directory(directory.path().to_owned()).unwrap();
        storage.save(&workspace).unwrap();
        let restored: Workspace = storage.load().unwrap().unwrap();
        assert_eq!(restored.chats[0].skill, crate::skills::Skill::Coding);
        assert!(restored.chats[0].coding_checkpoints);
        assert_eq!(restored.chats[0].turns[0].coding_events, events);
    }

    #[test]
    fn delete_chat_removes_motion_video_poster_and_preview_files() {
        use crate::motion::{MotionClip, VideoFormat};

        let directory = tempfile::tempdir().unwrap();
        let storage = Storage::in_directory(directory.path().to_owned()).unwrap();
        let motion_store = storage.motion();
        std::fs::create_dir_all(&motion_store.0).unwrap();

        let make_clip = |name: &str, format: VideoFormat| -> MotionClip {
            let clip = MotionClip {
                id: uuid::Uuid::new_v4(),
                name: name.into(),
                width: 640,
                height: 360,
                fps: 24,
                duration_ms: 2000,
                format,
                scenes: vec![],
                overlays: vec![],
            };
            std::fs::write(motion_store.video_path(&clip), b"video").unwrap();
            std::fs::write(motion_store.poster_path(&clip), b"poster").unwrap();
            std::fs::write(motion_store.preview_path(&clip), b"preview").unwrap();
            clip
        };

        let clip_a = make_clip("first.mp4", VideoFormat::Mp4);
        let clip_b = make_clip("second.gif", VideoFormat::Gif);

        let make_chat = |prompt: &str, clip: MotionClip| Chat {
            skill: crate::skills::Skill::Motion,
            turns: vec![Turn {
                messages: vec![loccle::AgentMessage::user(prompt)],
                status: TurnStatus::Complete,
                attachment: None,
                design_notes: vec![],
                hide_prompt: false,
                images: Vec::new(),
                motions: vec![clip],
                remote_image: false,
                office_skill: None,
                documents: vec![],
                decks: vec![],
                coding_events: vec![],
                browser_events: vec![],
                streaming: String::new(),
            }],
            ..Default::default()
        };

        let mut chats = vec![
            make_chat("First motion", clip_a.clone()),
            make_chat("Second motion", clip_b.clone()),
        ];
        let mut active = 1usize;

        // Deleting chat 0 shifts active from 1 -> 0 and deletes clip_a files while preserving clip_b.
        let (_, changed) =
            super::remove_chat_with_cleanup(&mut chats, &mut active, 0, Some(&motion_store))
                .unwrap();
        assert!(!changed);
        assert_eq!(active, 0);
        assert_eq!(chats.len(), 1);
        assert!(!motion_store.video_path(&clip_a).exists());
        assert!(!motion_store.poster_path(&clip_a).exists());
        assert!(!motion_store.preview_path(&clip_a).exists());
        assert!(motion_store.video_path(&clip_b).exists());
        assert!(motion_store.poster_path(&clip_b).exists());

        // Deleting the last remaining chat resets to a fresh empty chat and deletes clip_b files.
        let (_, changed) =
            super::remove_chat_with_cleanup(&mut chats, &mut active, 0, Some(&motion_store))
                .unwrap();
        assert!(changed);
        assert_eq!(active, 0);
        assert_eq!(chats.len(), 1);
        assert!(chats[0].turns.is_empty());
        assert!(!motion_store.video_path(&clip_b).exists());
        assert!(!motion_store.poster_path(&clip_b).exists());
        assert!(!motion_store.preview_path(&clip_b).exists());
    }

    #[test]
    fn workspace_restores_powerpoint_skill_and_decks() {
        use crate::presentation::{DeckOutput, DeckTheme, SlideLayout, SlideSpec};
        let directory = tempfile::tempdir().unwrap();
        let deck = DeckOutput {
            id: uuid::Uuid::new_v4(),
            name: "pitch.pptx".into(),
            title: "Pitch Deck".into(),
            theme: DeckTheme::Dark,
            slides: vec![SlideSpec {
                layout: SlideLayout::Title,
                title: "Pitch Deck".into(),
                subtitle: Some("Series A".into()),
                footer: None,
                bullets: vec![],
                left_heading: None,
                left_bullets: vec![],
                right_heading: None,
                right_bullets: vec![],
                metrics: vec![],
                notes: Some("Keep opening concise.".into()),
            }],
        };
        let workspace = Workspace {
            active: 0,
            chats: vec![Chat {
                skill: crate::skills::Skill::PowerPoint,
                deck_theme: DeckTheme::Dark,
                turns: vec![Turn {
                    messages: vec![loccle::AgentMessage::user("Create a pitch deck")],
                    status: TurnStatus::Complete,
                    attachment: None,
                    design_notes: vec![],
                    hide_prompt: false,
                    images: Vec::new(),
                    motions: Vec::new(),
                    remote_image: false,
                    office_skill: None,
                    documents: vec![],
                    decks: vec![deck.clone()],
                    coding_events: vec![],
                    browser_events: vec![],
                    streaming: String::new(),
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let storage = Storage::in_directory(directory.path().to_owned()).unwrap();
        storage.save(&workspace).unwrap();
        let restored: Workspace = storage.load().unwrap().unwrap();
        assert_eq!(restored.chats[0].skill, crate::skills::Skill::PowerPoint);
        assert_eq!(restored.chats[0].deck_theme, DeckTheme::Dark);
        assert_eq!(restored.chats[0].turns[0].decks, vec![deck]);
    }

    #[test]
    #[ignore = "Requires a Linux desktop session"]
    fn streaming_stays_in_the_original_chat() {
        let directory = tempfile::tempdir().unwrap();
        let storage = Storage::in_directory(directory.path().to_owned()).unwrap();
        gpui_kit::application()
            .with_assets(crate::AppAssets)
            .run(move |cx| {
                gpui_kit::init(cx);
                super::register_keybindings(cx);
                let open = gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                    cx.new(|cx| {
                        Desktop::with_workspace(
                            window,
                            cx,
                            crate::provider::Provider::Demo,
                            Default::default(),
                            Some(storage),
                            None,
                        )
                    })
                });
                cx.spawn(async move |cx| {
                    let (window, desktop) = open.await.unwrap();
                    window
                        .update(cx, |_, window, cx| {
                            desktop.update(cx, |view, cx| {
                                view.input
                                    .update(cx, |input, cx| input.set_value("Preview", window, cx));
                                view.send(window, cx);
                                view.new_chat(None, window, cx);
                            });
                        })
                        .unwrap();
                    for _ in 0..100 {
                        cx.background_executor()
                            .timer(Duration::from_millis(100))
                            .await;
                        if desktop.read_with(cx, |view, _| view.run.is_none()) {
                            break;
                        }
                    }
                    desktop.read_with(cx, |view, _| {
                        assert!(view.run.is_none());
                        assert_eq!(view.active, 1);
                        assert!(view.chats[1].turns.is_empty());
                        assert!(view.chats[0].turns[0].answer().contains("Preview"));
                        let saved: Workspace =
                            view.storage.as_ref().unwrap().load().unwrap().unwrap();
                        assert_eq!(saved.active, 1);
                        assert!(saved.chats[0].turns[0].answer().contains("Preview"));
                        assert!(saved.chats[1].turns.is_empty());
                    });
                    window
                        .update(cx, |_, window, cx| {
                            desktop.update(cx, |view, cx| {
                                view.open_settings(window, cx);
                                let form = view.settings.as_ref().unwrap();
                                for (field, value) in [
                                    (&form.model, "desktop-test-model"),
                                    (&form.base_url, "https://provider.example/v1"),
                                    (&form.key, "fixture-secret"),
                                ] {
                                    field
                                        .update(cx, |field, cx| field.set_value(value, window, cx));
                                }
                                view.save_provider(window, cx);
                                assert_eq!(view.provider.label(), "desktop-test-model");
                                assert_eq!(
                                    view.provider.config().unwrap().api_key.as_deref(),
                                    Some("fixture-secret")
                                );
                                let on_disk = std::fs::read_to_string(
                                    directory.path().join("workspace.json"),
                                )
                                .unwrap();
                                assert!(on_disk.contains("desktop-test-model"));
                                assert!(!on_disk.contains("fixture-secret"));
                                view.use_environment(window, cx);
                                assert_eq!(view.provider.label(), "Demo model");
                                let saved: Workspace =
                                    view.storage.as_ref().unwrap().load().unwrap().unwrap();
                                assert!(saved.profile.is_none());
                            });
                        })
                        .unwrap();
                    let fixture = directory.path().join("preview.png");
                    image::RgbaImage::from_pixel(12, 6, image::Rgba([80, 30, 190, 255]))
                        .save(&fixture)
                        .unwrap();
                    window
                        .update(cx, |_, window, cx| {
                            desktop.update(cx, |view, cx| {
                                view.chats[view.active].skill = crate::skills::Skill::EditImage;
                                view.attach_image(
                                    super::images::ImageSource::File(fixture),
                                    window,
                                    cx,
                                );
                            })
                        })
                        .unwrap();
                    for _ in 0..100 {
                        cx.background_executor()
                            .timer(Duration::from_millis(25))
                            .await;
                        if desktop.read_with(cx, |view, _| view.importing.is_none()) {
                            break;
                        }
                    }
                    desktop.update(cx, |view, cx| {
                        let chat = &mut view.chats[view.active];
                        let input = chat.attachment.clone().expect("image attachment");
                        let store = view.storage.as_ref().unwrap().artifacts();
                        let output = store
                            .edit(
                                &input,
                                serde_json::from_value(serde_json::json!({
                                    "operation":"pad","width":80,"height":80
                                }))
                                .unwrap(),
                            )
                            .unwrap();
                        view.preview = Some(output.id());
                        chat.turns.push(Turn {
                            messages: vec![loccle::AgentMessage::user("Pad the image")],
                            status: TurnStatus::Complete,
                            attachment: Some(input),
                            design_notes: vec![],
                            hide_prompt: false,
                            images: vec![output],
                            motions: Vec::new(),
                            remote_image: false,
                            office_skill: None,
                            documents: vec![],
                            decks: vec![],
                            coding_events: vec![],
                            browser_events: vec![],
                            streaming: String::new(),
                        });
                        view.save(cx);
                        let saved: Workspace =
                            view.storage.as_ref().unwrap().load().unwrap().unwrap();
                        assert_eq!(saved.chats[1].turns[0].images[0].width, 80);
                        assert!(saved.chats[0].turns[0].images.is_empty());
                    });
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    desktop.update(cx, |view, cx| {
                        let chat = &mut view.chats[view.active];
                        chat.skill = crate::skills::Skill::Word;
                        chat.document =
                            Some(crate::office::Input::report("Synthetic summary".into()));
                        view.save(cx);
                        cx.notify();
                    });
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    desktop.update(cx, |view, cx| {
                        let store = view.storage.as_ref().unwrap().artifacts();
                        let motion_store = view.storage.as_ref().unwrap().motion();
                        let f1 = directory.path().join("motion-a.png");
                        let f2 = directory.path().join("motion-b.png");
                        image::RgbaImage::from_pixel(64, 36, image::Rgba([210, 50, 50, 255]))
                            .save(&f1)
                            .unwrap();
                        image::RgbaImage::from_pixel(64, 36, image::Rgba([40, 110, 220, 255]))
                            .save(&f2)
                            .unwrap();
                        let images = vec![store.import(&f1).unwrap(), store.import(&f2).unwrap()];
                        let job = crate::motion::Job {
                            store: motion_store.clone(),
                            image_store: store,
                            images: images.clone(),
                        };
                        let spec: crate::motion::MotionSpec =
                            serde_json::from_value(serde_json::json!({
                                "width": 160,
                                "height": 90,
                                "fps": 12,
                                "format": "mp4",
                                "scenes": [
                                    { "duration_ms": 1000, "image": "img-1", "title": "Preview" },
                                    { "duration_ms": 1000, "image": "img-2", "transition": "fade", "transition_ms": 300 }
                                ]
                            }))
                            .unwrap();
                        let clip = job
                            .render(spec, &tokio_util::sync::CancellationToken::new(), &|_| {})
                            .unwrap()
                            .keep(&motion_store)
                            .unwrap();
                        let chat = &mut view.chats[view.active];
                        chat.skill = crate::skills::Skill::Motion;
                        chat.motion_images = images;
                        view.playing_motion = Some(clip.id);
                        chat.turns.push(Turn {
                            messages: vec![loccle::AgentMessage::user("Render a clip")],
                            status: TurnStatus::Complete,
                            attachment: None,
                            design_notes: vec![],
                            hide_prompt: false,
                            images: Vec::new(),
                            motions: vec![clip],
                            remote_image: false,
                            office_skill: None,
                            documents: vec![],
                            decks: vec![],
                            coding_events: vec![],
                            browser_events: vec![],
                            streaming: String::new(),
                        });
                        view.save(cx);
                        cx.notify();
                    });
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    desktop.update(cx, |view, cx| {
                        let chat = &mut view.chats[view.active];
                        chat.skill = crate::skills::Skill::Coding;
                        let turn_idx = chat.turns.len();
                        chat.turns.push(Turn {
                            messages: vec![loccle::AgentMessage::user("Patch and verify")],
                            status: TurnStatus::Complete,
                            attachment: None,
                            design_notes: vec![],
                            hide_prompt: false,
                            images: Vec::new(),
                            motions: Vec::new(),
                            remote_image: false,
                            office_skill: None,
                            documents: vec![],
                            decks: vec![],
                            coding_events: vec![
                                crate::coding::CodingActivity::PatchApplied {
                                    diffs: vec![crate::coding::FileDiffPreview {
                                        path: "src/lib.rs".into(),
                                        action: crate::coding::FileDiffAction::Update,
                                        unified_diff: "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-old\n+new\n".into(),
                                        added: 1,
                                        removed: 1,
                                    }],
                                },
                                crate::coding::CodingActivity::CommandRuns(vec![
                                    crate::coding::CommandOutcome {
                                        command: "cargo test".into(),
                                        success: true,
                                        output: "test result: ok. 1 passed".into(),
                                        error: None,
                                    },
                                ]),
                            ],
                            browser_events: vec![],
                            streaming: String::new(),
                        });
                        view.expanded_diff = Some((turn_idx, 0));
                        view.skill_menu_open = true;
                        view.narrow_window = true;
                        view.compact_drawer_open = true;
                        view.save(cx);
                        cx.notify();
                    });
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    window
                        .update(cx, |_, window, cx| {
                            desktop.update(cx, |view, cx| {
                                view.dismiss_overlays(window, cx);
                                assert!(!view.skill_menu_open);
                                view.dismiss_overlays(window, cx);
                                assert!(!view.compact_drawer_open);
                            });
                        })
                        .unwrap();
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
    }
}
