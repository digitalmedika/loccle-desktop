# Loccle Desktop — Development Plan

**Status** · December 15, 2026. Phases 0–7 are implemented.

The Linux preview uses the Loccle SDK with a saved provider profile or
environment settings. An unconfigured installation uses the local demo.
The app restores chat history, project folders, drafts, and the last selected
chat, migrating `v1` workspaces to `v2`, cleaning up stale staging directories
after abrupt exits, and backing up damaged workspace files for clean recovery.
Sidebar search, project reconnection, keyboard shortcuts, and narrow-window
drawer/overlay layouts are available. Users can enable workspace file reads per
project conversation and approve or deny each read.
Keys entered in the profile screen are held for the current launch.
Built-in General, Edit Image, Generate Image, AI Edit, Motion, Excel, Word,
PowerPoint, and Coding skills are selectable per conversation from a compact
skill picker.
Edit Image processes one attachment locally through the SDK tool interface,
with a before-and-after preview in the conversation and export to a new file.
Generate Image and AI Edit use a separate GPT Image-compatible provider.
The app sends one request per user submission, reports its stage, and validates
the returned PNG before displaying it. A live image provider still needs
dedicated configuration.
Excel and Word use a bounded native Rust OOXML worker for inspecting previews,
editing existing cell values and simple paragraphs, and creating new Word
reports with diff review before export.
Motion renders structured timelines with attached images, `cosmic-text` titles
and overlays, camera motion, and transitions locally into `ffmpeg` in a staging
directory, validates outputs with container/codec checks and `ffprobe`, plays
inline previews in the conversation, exports MP4 or GIF copies, and cleans up
partial files on Stop.
Coding provides workspace-scoped project tools (`read_files`,
`search_codebase`, `apply_patch`, `run_commands`) with unified diff previews,
mandatory patch and command approvals, pass/fail command output cards, and
optional Git checkpoints with restore when inside a Git repository. Standalone
Chat keeps filesystem and shell tools disabled.
Distribution scripts package Linux (`packaging/linux/`) and Windows x64
(`packaging/windows/`). The `--check-deps` diagnostics and in-app capability
status show specific guidance for missing optional tools without blocking
unrelated skills.
See [README.md](README.md) for startup, packaging, and verification instructions.

Loccle Desktop is a general-purpose AI assistant built with Rust, GPUI Kit, and
the Loccle SDK. Users can start a **Chat** immediately or add a folder under
**Projects**. The conversation determines which files the assistant can access.
The selected **skill** determines which instructions, tools, and previews apply
to each request.

The first end-to-end milestone is a practical image edit. A user attaches a
photo in Chat, selects **Edit Image**, requests a square image, reviews the
preview, and saves a copy. The same workflow must work in a project folder,
including one without a Git repository.

## 1. User experience

### Window layout

```text
┌─────────────────────────┬───────────────────────────────────┬──────────────────────┐
│ Loccle         [Search] │ Catalog / Product photos          │ Output          [×]  │
│                         │                                   │                      │
│ CHAT             [+]    │ You                               │ product-1080.png     │
│   Campaign ideas        │ Make this 1080 × 1080. Keep the   │                      │
│   Meeting notes         │ whole product in the frame.       │   [Before | After]   │
│                         │ [product.jpg]                     │                      │
│ PROJECTS  [+ Add Folder]│                                   │   [Preview]          │
│ ▾ Catalog          [+]  │ Loccle                            │                      │
│   ● Product photos      │ I added white padding on both     │ 1080 × 1080 · PNG    │
│     Price list          │ sides to keep the product intact. │                      │
│ ▸ Website               │ [product-1080.png]  [View output] │ [Save as…]           │
│                         │                                   │ [Open file]          │
│                         │ ┌───────────────────────────────┐ │                      │
│                         │ │ Write a message…              │ │                      │
│ Settings                │ │ [+] [Edit Image ▾] [Model]  ↑ │ │                      │
│                         │ └───────────────────────────────┘ │                      │
└─────────────────────────┴───────────────────────────────────┴──────────────────────┘
```

- **Chat** starts a standalone conversation without asking for a folder. The
  `+` button in this section always starts a standalone chat, even when the
  user is viewing a project.
- **Projects** initially shows **Add Folder** as its only action. Open the
  native directory picker, check access, and register the canonical path.
  Canceling creates no project or conversation. Selecting an existing folder
  focuses its entry. Enforce the folder requirement in the runtime as well as
  the sidebar.
- Each folder has its own conversation list and `+` button. Show the folder
  name in the conversation header and the full path on hover. Keep drafts,
  the last selected skill, and scroll position separate for each conversation.
- If a folder goes missing, keep history readable, disable sending, and offer
  **Reconnect**. **Remove from Projects** archives the entry and its history
  without deleting the user's folder or files.
- The **conversation** shows Markdown, progress, questions, approval requests,
  and output cards. The send button becomes **Stop** during a run. Users can
  browse another conversation and return to the active run.
- The **composer** supports multiline text, a file picker, drag-and-drop,
  pasted images, a skill selector, and a model selector. New conversations
  start with **General**. Unavailable skills explain what is missing.
- The **output panel** opens when the user selects a result. Show a before
  and after image comparison, a video preview, changed cells, revised
  paragraphs, or a code diff. Use an overlay on narrow windows.

### File access by conversation type

| Behavior | Chat | Project |
| --- | --- | --- |
| Starting a session | Available immediately | Requires a registered, accessible folder |
| Agent working directory | Private directory unique to the session | Canonical root of the selected folder |
| Inputs | Explicit attachments and outputs from the same session | Files under the root allowed by the skill, plus explicit attachments |
| Saving outputs | Keep a private copy and offer **Save as…** | Preview privately, then save inside the root after approval |
| Coding | Discuss code and provide examples | Read, search, review diffs, apply patches, and run approved checks |

**Example across skills.** In the Catalog project, a user selects **Excel**
and asks for a sales summary from `sales.xlsx`. After reviewing the table, the
user selects **Word** and attaches the summary from its output card to create a
report. Conversation history stays available. The new request receives the Word
tools. The original workbook and previous outputs remain available for review.

## 2. Existing code and integration decisions

| Source | Findings and decisions |
| --- | --- |
| [Desktop](Cargo.toml) | Rust edition 2024 with `gpui-kit = "0.13.0"`. [main.rs](src/main.rs) still prints Hello World. Follow the [GPUI Kit setup guide](https://gpui-kit.com/docs/getting-started/) and [0.13.0 API reference](https://docs.rs/gpui-kit/0.13.0/gpui_kit/) for windows, assets, components, and UI tests. |
| [Loccle SDK](../loccle/src/lib.rs) · `119cf24` | Integrate directly with `loccle = { path = "../loccle", features = ["sqlite"] }`. Use `AgentConfig`, `ManagedSession`, `AgentEvent`, `AgentTool`, tool policies, and cancellation. |
| [Loccle CLI](../loccle-cli/src/agent/controller.rs) · `af15328` | Adapt the Tokio worker, session, and approval patterns. [bridge.rs](../loccle-cli/src/agent/bridge.rs) batches text updates, [plugin.rs](../loccle-cli/src/agent/plugin.rs) maps events, and [diff_preview.rs](../loccle-cli/src/agent/diff_preview.rs) prepares change previews. Build the desktop UI in GPUI Kit independently of OpenTUI and the CLI binary. |

The SDK already supports [SKILL.md discovery](../loccle/src/core/skills.rs)
and [image input](../loccle/src/core/read_image.rs) for vision-capable models.
Image generation, pixel editing, animation rendering, and Office editing each
need a tool that performs the operation. Keep the default assistant prompt
general. Load repository instructions, Git context, and coding tools only
when relevant to the selected task.

## 3. Skills and expected outputs

| Skill | Initial tasks | Proposed implementation | Acceptance criteria |
| --- | --- | --- | --- |
| General | Answer questions, summarize text, ask for clarification | SDK model and `ask_question` | Responses stream, the user can stop a run, and history survives a restart |
| Edit Image | Crop, resize, pad, convert formats, then edit from a prompt | Rust `image` for local operations and an AI image editing adapter for semantic changes | Compare versions, verify dimensions and format, and preserve the source |
| Generate Image | Create an image from a prompt, aspect ratio, and size | Image provider adapter configured independently from the chat model | The PNG or JPEG decodes, reopens, and exports successfully |
| Motion | Arrange images, text, and transitions on a timeline with explicit timing | Structured scene data, local frame rendering, and FFmpeg encoding | Play a preview and export MP4 or GIF at the requested duration and resolution |
| Excel | Open `.xlsx`, inspect ranges, and edit selected values, formulas, and formatting | Local OOXML worker. Formula and formatting edits remain follow-up work | Show changed cells, reopen the workbook, and verify untouched sheets and formulas |
| Word | Open `.docx` and revise paragraphs, headings, and tables | Local OOXML worker for single-run text. Rich text and structural edits remain follow-up work | Review text changes, reopen the document, and verify unrelated styles, images, and tables |
| Coding | Understand a repository, propose patches, and run tests | SDK tools `read_files`, `search_codebase`, `apply_patch`, and `run_commands` | Review diffs before writing and display verification results in the project conversation |

**Initial product assumptions.** Motion covers motion graphics built from
assets and text. A future adapter could support AI video generation. Office
editing focuses on targeted changes through conversation. Evaluate document
fidelity before committing to a library. Start with `.xlsx` and `.docx`. If
macros, protection, or unsupported objects create a risk of data loss, explain
the limitation and stop the write. Distinguish saving a formula from
recalculating its value.

### How skill selection works

1. Package built-in instructions under `skills/<id>/SKILL.md`. Use the SDK
   parser and `discover_configured_skills` with explicit `SkillsOptions`.
   Separate built-in, user, and project sources. Scan project skills only
   with permission in the active folder. Show the origin of each skill and
   prevent duplicate names from silently replacing built-ins.
2. Map each skill ID to accepted inputs, permitted tools, model capabilities,
   local dependencies, and preview types. Start with one skill per request.
   Lock that choice until the run ends.
3. On send, validate the folder, attachments, model, and tool availability.
   Supply the selected instructions through `prepare_turn`. Register only tools
   allowed by both the conversation and the skill. File instructions cannot
   grant additional permissions. When the skill changes, rebuild `AgentConfig`
   and call `ManagedSession::resume` with the same session ID. Record the
   selected skill and model in user message metadata for accurate history.
4. Tools accept structured arguments and file IDs validated by the host. They
   report progress and return summaries with output IDs. Display an output
   card only after the host validates the file. A model's claim of success
   alone cannot mark an output ready.
5. If the model lacks tool calling, keep text chat available and explain how
   to switch models. Local operations such as resizing remain available when
   an image provider is missing. Never switch providers silently.

## 4. Implementation architecture

```text
GPUI Kit   sidebar · conversation · composer · output panel · settings
    │ UI commands                                   ▲ session and run events
    ▼                                               │
Tokio worker ───── session controller ────────────────┘
    ├── Loccle SDK → ManagedSession → model, events, approvals
    ├── Skill registry → AgentTool → images, motion, Office, coding
    └── Storage → desktop index, SDK history, attachments, outputs
```

| Proposed module | Responsibility |
| --- | --- |
| `src/main.rs`, `src/app.rs`, `src/ui/` | Assets, windows, GPUI state, navigation, components, shortcuts, dialogs |
| `src/runtime/` | Commands and events, Tokio worker, agent configuration, sessions, cancellation, approvals |
| `src/projects/`, `src/storage/` | Folder identity, path validation, local index, migrations, session recovery |
| `src/skills/`, `skills/` | Skill registry, instructions, capability checks, per-skill policies |
| `src/tools/`, `workers/` | Local and network adapters, request and response formats, timeouts, progress |
| `src/artifacts/` | Imports, output versions, previews, validation, export, temporary file cleanup |

### Request lifecycle

- **Send** carries the session ID, context, skill, model, text, and attachment
  IDs. The worker checks the context against the stored session before creating
  or resuming it. Start with one active run across the app. Users can edit
  other drafts and follow a link back to the active run.
- **Stream** events with `session_id` and `run_id`. Batch text deltas before
  updating GPUI. Preserve the ordering of tool events, progress, approvals,
  outputs, and final status. Switching sessions must never redirect output.
- **Wait for input** using `approval_handler` and `ask_question_tool` with
  one-shot response channels. Show the target, action, and impact. Route
  Stop through a separate `AbortHandle` so cancellation still works while
  the worker awaits an answer. Cancel child workers and clean up partial files.
- **Finish** by checking `AgentRunResult.status` separately from persistence
  errors. If saving fails after a tool succeeds, retry the save without
  repeating a paid operation. After a crash, reconcile sessions through
  `ManagedSession::reconcile_stale_sessions` and flag interrupted work.

### Storage and permissions

- The current preview atomically saves a versioned workspace file with SDK
  messages, project paths, drafts, and the active chat. This keeps those
  records consistent during restart without making a separate transcript copy.
  When integrating managed sessions for tool-enabled runs, evaluate migration
  to [SessionStore](../loccle/src/core/session_store.rs) and
  [SqliteSessionPersistence](../loccle/src/core/sqlite_session_persistence.rs)
  for SDK session records. The SDK keeps transcripts and related files on disk.
  Use `read_display_messages` to render saved history.
- The desktop index stores `Project(id, root, name, archived)`,
  `Conversation(session_id, project_id?, title, last_skill, model)`, and
  `Artifact(id, session_id, run_id?, parent_id?, type, path, hash, status)`.
  An empty `project_id` identifies a standalone Chat. Keep IDs stable when
  reconnecting a moved folder. Avoid duplicating transcripts in the index.
- Import external attachments as private copies per session. In projects,
  expose those copies through an ID-based attachment tool so the agent needs
  no extra filesystem root. Keep each revision as a new version. Before
  replacing a source file, recheck its hash, surface conflicts, and require
  confirmation before an atomic write.
- Apply [PathScope::WorkspaceOnly](../loccle/src/core/edit_fs.rs) to SDK file
  tools. Check custom tools, searches, symlinks, and export destinations
  separately. Keep shell access disabled in Chat. For Coding, preview the
  command and working directory before execution. The working directory
  alone cannot restrict the OS resources a command can access. Enable Git
  checkpoints only where available and appropriate.
- Run bounded native Office tasks and launch FFmpeg with validated arguments,
  size limits, and timeouts. Keep model-generated scripts out of the execution
  path. Inspect files in a staging directory before making them available.
- Configure chat models and media services separately. Use the OS keyring for
  credentials or environment variables during development. Explain which data
  goes to the provider, request permission before uploading files, and exclude
  file content and secrets from logs. The SDK's visual `read_files` path can
  persist image bytes in transcripts. Explain this retention and include
  transcripts in session deletion.

### When to extend the SDK

Start with the existing public API. Implement desktop tools through
`create_tool` or `AgentTool` and send progress through the desktop event
channel. If multiple hosts need a common progress API or direct multimodal
input without an extra `read_files` call, first add a test demonstrating the
gap. Preserve compatibility with old sessions, add local provider tests,
and rerun CLI tests. Keep GPUI and Office processing dependencies outside
the SDK.

## 5. Delivery phases and acceptance criteria

Deliver a complete image editing workflow early to validate the general-purpose
design. All skills in section 3 are part of the product roadmap.

| Phase | Work | Exit criteria |
| --- | --- | --- |
| [x] 0 · Foundation | Build GPUI Kit 0.13.0 with the local SDK on Linux. Open a window with a sidebar, composer, and mock model. | `cargo run` opens a responsive UI. Text streams and Stop works. |
| [x] 1 · Chat and Projects | Add provider settings, persistent sessions, Add Folder, navigation, history, search, and approvals. | Chat starts immediately. Projects require a folder. Two folders stay isolated. Restart restores lists and history. |
| [x] 2 · Skills and attachments | Build the registry, imports, output IDs, local Edit Image operations, preview panel, and export. | The 1080 × 1080 example works in both contexts. The original hash is unchanged. The output reopens after restart. |
| [x] 3 · AI images | Integrate one provider for generation and editing. Handle progress, errors, and cancellation. | Generate an image, revise it with a prompt, and compare versions. A timeout never causes a duplicate submission. |
| [x] 4 · Excel and Word | Use a bounded local OOXML worker for existing cell values, simple paragraphs and new reports. Review text changes before export. | Complete the Excel-to-Word example. Reopen both files, preserve unrelated content, and reject unsafe edits. |
| [x] 5 · Motion | Implement a simple timeline, rendering, preview, export, and cancellation. | Two images and a title produce a playable five-second clip. Stop removes partial files. |
| [x] 6 · Coding | Add project tools, diffs, patch and command approvals, and optional checkpoints. | Rejecting a patch leaves files unchanged. Approving it applies the reviewed changes and shows test results. |
| [x] 7 · Distribution (Linux) | Package for Linux. Check dependencies, migrations, recovery, keyboard access, and small windows. | A clean installation opens Chat. Missing dependencies show specific guidance and leave unrelated skills available. |
| [ ] Windows x64 distribution validation | Build a portable ZIP with a SHA-256 checksum using the native MSVC toolchain. | On a clean Windows machine, the extracted app opens Chat, restores the local workspace after restart, and reports optional dependencies with Windows-specific guidance. |

### Testing throughout development

- **Unit tests** cover folder validation, cross-session access, duplicate skill
  IDs, permission changes after switching skills, event mapping, file versions,
  and hash conflicts.
- **Integration tests** use a mock `AgentModel`, local HTTP servers, temporary
  folders, and mock workers. Cover denied approvals, cancellation while waiting,
  connection loss, save failures, and restart recovery without an API key.
- **File tests** use sample images, videos, workbooks, and documents. Compare
  source hashes, reopen outputs with an independent reader, and check structure
  and appearance. Include corrupt files and unsupported formats.
- **UI tests** cover starting Chat without a folder, canceling Add Folder,
  duplicate directories, switching sessions while streaming, switching skills,
  saving outputs, and reopening them.
- **Code checks** include `cargo fmt --check`, `cargo clippy --all-targets`,
  and `cargo test`. When the SDK changes, also run `cargo test --all-features`
  in `../loccle` and `cargo test` in `../loccle-cli`.

### Open decisions

- **Image provider** — The first adapter supports GPT Image-compatible
  generation and edits with inline PNG responses. A deployed provider still
  needs its own endpoint, model, and credentials.
- **Office processing** — Use native Rust with `zip` and `roxmltree` to edit
  targeted XML ranges and preserve unrelated package contents. No Python
  runtime is required. Expand compatibility testing before adding rich edits.
- **Platforms** — Linux and Windows x64 have packaging scripts. Set macOS
  priorities before planning the next distribution package.
