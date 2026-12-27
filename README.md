# Loccle Desktop

A Rust desktop client for the Loccle SDK, built with GPUI Kit 0.13.
See [PLAN.md](PLAN.md) for the roadmap.

## Run the local preview

Keep the Loccle SDK checkout at `../loccle` relative to this repository.
Install Rust and the [native GPUI Kit prerequisites](https://gpui-kit.com/docs/installation/),
then run the following command from a Linux or Windows desktop session.

```sh
cargo run --locked
```

### Optional Appwrite login

Loccle shows a welcome screen at startup. Choose **Skip** to open the local
workspace without an account, or **Login** to sign in through Appwrite in the
default browser and return to Loccle.

Login uses the built-in Loccle Appwrite project with Google by default; no `.env`
file is required. To use your own Appwrite project:

1. In your Appwrite project, register a **Web** platform with hostname
   `127.0.0.1`. Loccle uses a temporary loopback port for the browser callback.
2. Enable the OAuth provider in **Auth → Settings**. Register the redirect
   URI shown by Appwrite with the OAuth provider (not the loopback URL).
3. Add the following to `.env` and restart Loccle:

   ```dotenv
   APPWRITE_ENDPOINT=https://<region>.cloud.appwrite.io/v1
   APPWRITE_PROJECT_ID=your-project-id
   APPWRITE_OAUTH_PROVIDER=google
   ```

Process environment variables take precedence over `.env`. Each missing or
blank setting uses its built-in default.

No Appwrite API key is needed. Once signed in, the session is saved in your OS
keyring (falling back to a private `session.json` file with `0600` permissions
when no keyring daemon is available) and restored automatically on the next
launch until you click **Logout** in **Settings → Loccle Cloud**. Signing in
does not sync or upload your local workspace.

If the browser returns to `127.0.0.1` but sign-in fails, check the message in
Loccle or on that page. For an OAuth provider rejection, verify the provider's
client ID, client secret, and the exact redirect URI shown by Appwrite. If your
Google OAuth app is in testing mode, make sure the account is a test user. If
Appwrite rejects the one-time token, start a fresh login from Loccle rather than
reloading the callback tab. Do not share callback URLs or secrets.

### Model provider

Open **Provider settings** in the sidebar to choose a provider ID, API base
URL, and model. The profile saves locally. An API key entered in that screen
lasts until the app closes. A blank key keeps an existing key for the same
provider and base URL.

**Use environment** clears the saved profile. The app reads the environment
and the working directory's `.env` file at startup. Environment variables
take precedence over the file. Restart after changing `.env`.

```dotenv
PROVIDER_ID=openai-compatible
PROVIDER_BASE_URL=https://your-provider.example/v1
PROVIDER_MODEL=your-model
PROVIDER_API_KEY=your-key
```

The provider ID defaults to `openai-compatible`. Use the API base URL without
`/chat/completions`. Credentials and messages are unencrypted over HTTP.
Prefer HTTPS for remote endpoints.

With no provider settings, the demo model echoes part of the prompt offline.
With a configured provider, sending a message includes the completed turns
from that chat. In a project, select **Enable file tools** to let the model
request a workspace file read. Each request shows the target paths and the
provider destination. Choose **Allow once** or **Deny**. **Stop** cancels a
pending request.

Approved reads can store file contents in the local conversation history.
Later requests include conversation text and omit raw tool results.
Chats, drafts, and project folders are saved to
`$XDG_DATA_HOME/loccle-desktop/workspace.json`, or
`~/.local/share/loccle-desktop/workspace.json` by default on Linux. On Windows,
they are saved to `%LOCALAPPDATA%\loccle-desktop\workspace.json`. The app restores
the last selected conversation. Only one instance can write the local workspace
at a time.

- Choose **New chat** for a standalone conversation.
- Choose **Add Folder** to register a project and start its first conversation.
  Click the folder row to start another conversation in the same project.
- Use **Search conversations** to filter chats by message text or project path.
  If a folder has moved, open one of its conversations and choose **Reconnect**.
- Press **Enter** to send a message or **Shift + Enter** to insert a line break.
- Keyboard shortcuts: `Ctrl + N` (new chat), `Ctrl + K` (search conversations),
  `Ctrl + B` (toggle sidebar / drawer), `Ctrl + ,` (Provider settings),
  `Ctrl + /` (skill picker), `Ctrl + V` (paste image from clipboard),
  `Ctrl + Enter` (send in any skill), `Esc` (close menus, drawer, or settings).
- Attach an image via **Attach image**, drag-and-drop, or `Ctrl + V` from the
  clipboard in **General**, **Coding**, **PowerPoint**, **Edit Image**,
  **AI Edit**, and **Motion**. Vision-capable chat models inspect attached
  screenshots or images directly via the `read_attached_image` tool.
- Select **Stop** to cancel a response. One response can run at a time.
  If you switch chats, **View active chat** takes you back to the running one.

## Edit a local image

1. Open Chat or a conversation under Projects and select **Edit Image**.
2. Choose **Attach image**, drop an image onto the composer, or paste an image
   into the message field. Attach one PNG, JPEG, or WebP at a time.
3. Send a request such as `Fit this on a white 1080 × 1080 canvas without cropping.`
4. Use **Compare** to review the original and result, **Save as…** to export a
   new file, or **Use as input** to start an edit from the result.

The skill supports resize, padding, crop by coordinates, and conversion to PNG
or JPEG. A chat model with tool calling interprets the prompt. It receives the
request and image dimensions, while the app processes the pixels locally.
Attachments and results stay in the app data directory and reopen from the
conversation history. Projects export inside the registered folder. Export
requires a new file name.

## Generate or edit with an image provider

Configure the image service separately in `.env`, then restart Loccle.

```dotenv
IMAGE_PROVIDER_BASE_URL=https://api.openai.com/v1
IMAGE_PROVIDER_MODEL=gpt-image-2
IMAGE_PROVIDER_API_KEY=your-image-api-key
```

Loccle uses the GPT Image-compatible API with inline PNG results. If
`IMAGE_PROVIDER_BASE_URL`, `IMAGE_PROVIDER_MODEL`, or `IMAGE_PROVIDER_API_KEY`
is omitted or empty, each falls back to the corresponding `PROVIDER_BASE_URL`,
`PROVIDER_MODEL`, or `PROVIDER_API_KEY` value. An authentication-free compatible
server can leave both API keys empty.
See the [image generation API](https://developers.openai.com/api/reference/resources/images/methods/generate)
and [image edits API](https://developers.openai.com/api/reference/resources/images/methods/edit).

- **Generate Image** sends the current prompt and selected size. Choose Auto,
  Square (1024 × 1024), Landscape (1536 × 1024), or Portrait (1024 × 1536).
- **AI Edit** uploads one attachment and the current prompt after you select
  **Upload & edit**. The composer shows the destination. Start a revision
  from an earlier result with **Use as input**.
- **Stop** cancels the local request. The provider may still finish and charge
  for work it already accepted. Timeout and connection failures require a
  fresh user submission.

The image service receives the current prompt and, for edits, the selected
attachment. Chat history stays out of these requests.

## Excel and Word

Excel and Word processing runs in native Rust. Users need neither Python nor LibreOffice.
The chat model must support tool calls. Choose **Excel** or **Word** and
attach a trusted macro-free file up to 12 MB. The worker reads a private
snapshot. It rejects oversized archives, detected protection, embedded
objects and external relationships. Use trusted inputs only. The parser
runs in the app process with limits of 512 entries, 24 MB expanded data and 400,000 XML nodes per part.

1. Review the text and destination in the composer. **Send preview** sends
   the prompt and up to 120 entries or 10,000 characters of attachment text
   to the chat provider. The original archive stays local. Use HTTPS for
   sensitive information. Enter alone does not submit.
2. For Excel, try “Change Sales!B2 to 87 and summarize the visible sales.”
   Existing cells accept numbers and literal text. Formulas are read-only.
   Cached results may remain stale until you recalculate in Excel.
3. Choose **Use answer in Word** under an Excel response. Review the summary
   and ask for a short report. Alternatively, attach a .docx and ask for a
   change to a numbered paragraph, such as “Replace P2 with Approved.”
   Simple paragraphs in headings or tables retain their existing styles.
   Complex runs are read-only. New reports contain plain paragraphs.
4. Review the before and after text. **Save copy as…** requires a new name
   inside the registered folder for projects. Reattach the saved copy to
   build on its changes. Each request starts from the current attachment.

Office turns stay out of subsequent model history. The workspace stores
snapshots, current previews, change lists, responses and output copies
locally without encryption. Removing an attachment clears the selection.

## PowerPoint

Choose **PowerPoint** to generate 16:9 widescreen `.pptx` slide decks natively
in Rust (no Python or LibreOffice required).

1. Select **PowerPoint** in the skill picker and choose a theme (**Indigo**,
   **Slate**, **Emerald**, or **Dark**).
2. Describe the presentation topic, audience, and desired slides (for example,
   `Create a 5-slide Q3 product strategy deck with key metrics and a before/after comparison.`).
3. Loccle generates a validated OOXML `.pptx` supporting cover (`title`),
   `bullets`, `two_column`, `section`, and `summary` (KPI cards) layouts.
4. Flip through the inline slide preview (`← Prev` / `Next →` or slide numbers),
   review optional speaker notes, and choose **Save .pptx as…** to export a copy.

## Motion

Choose **Motion** to create local MP4 videos or animated GIFs from attached
images, titles, and transitions on an explicit timeline. Motion encodes MP4
(H.264 via embedded OpenH264 + native MP4 muxing) and GIF natively in Rust (no
FFmpeg required) and uses a chat model with tool calling.

1. Select **Motion** in the composer. Choose **Add images**, drop up to 8 PNG,
   JPEG, or WebP files onto the composer, or paste an image. Reorder attached
   images with `↑` / `↓`; they are referenced as `img-1`, `img-2`, and so on.
2. Describe the clip—for example,
   `Create a 5-second MP4 combining img-1 and img-2 with a fade transition and the title "Summer Collection".`
3. Frames render locally with `cosmic-text` text overlays and encode in-process
   into a staging directory. Select **Stop** at any time to cancel rendering
   and remove partial files.
4. Review the timeline summary and play or pause the inline preview directly in
   the conversation. Choose **Save as…** to export a copy (requiring a new file
   name, inside the registered folder for projects).

## Coding

Choose **Coding** to inspect a registered Project folder, review unified diffs
before writing, and run approved verification commands.

- In standalone **Chat**, Coding discusses code and provides examples without
  filesystem or shell access.
- In a **Project**, Coding registers workspace-scoped SDK tools (`read_files`,
  `search_codebase`, `apply_patch`, and `run_commands`). File reads and edits
  enforce `PathScope::WorkspaceOnly`.
- **Browser** opens a unified Browser Workspace right panel (overlay in narrow
  windows, resizable via the left divider in wide windows) with up to eight tabs.
  Enter a loopback dev server URL (e.g. `localhost:5173`) or a project HTML path
  (e.g. `index.html`) and press Enter — the workspace automatically selects the
  right engine under the hood with no mode switching:
  - Loopback servers use embedded WKWebView on macOS and WebView2 on Windows
    (with automatic fallback to Chrome if native WebView is unavailable, and
    Chrome on Linux). Navigation stays on the chosen origin; this does not
    isolate network requests by page scripts. Tabs display page titles and
    declared same-origin or inline favicons when available, and debug builds
    offer **DevTools** on native tabs.
  - Project HTML files open in an isolated headless Chrome preview inside the
    same tab and viewport. Click to interact, scroll with the mouse wheel or
    PageUp/PageDown, and type or paste directly. Snapshots update after input
    and periodically while idle (150 ms between captures).
  - **Desktop**, **Tablet** (768px), and **Mobile** (390px) switch viewport size
    across both engines (logical width framing on native tabs; emulated viewport
    dimensions on Chrome tabs).
  - **Auto ↻** (off by default) reloads the active tab after agent frontend
    patches and may reset form data.
  - **Inspect** highlights elements under the pointer across both engines.
    Clicking an element opens a floating note popup right next to it (Enter to
    add, Esc to cancel). Saved notes place clickable numbered pins on the page
    (click a pin to edit or delete; toggle visibility with **Pins**) and attach
    compact visual note cards with cropped element snapshots directly above the
    chat composer. Behind the scenes, semantic element context (route, tag,
    role, text, classes, readable selector, nearby text) and cropped snapshots
    are shared with the agent without cluttering chat bubbles.
  - **Checks** displays live and saved agent visual checks without disrupting
    open browser tabs. Drag across a capture to compare Before / After with the
    previous capture for the same target, dimensions and actions. **Failed**
    indicates overflow, broken images or JS/console errors; **Warning**
    indicates blocked requests or incomplete actions. **Passed** covers only
    these checks, not design quality.
  - **↗** opens the current local URL or static HTML in the default external
    browser (which may use a different signed-in account). Agent
    `open_web_preview` requests open in this workspace without replacing a
    running preview. Use trusted apps and test data.
- Ask for visual verification anywhere in a project Coding message, in any language
  the model understands. For example: `Coba lihat tampilan index.html di HP, apakah teksnya terpotong?`
  The model interprets intent, not keywords. It must quote the current request
  and is instructed to ask if unclear. The agent uses a separate Chrome session,
  not the manual preview's live state. It can inspect screenshots using
  `verify_web_design` outside PLAN. Requires Chrome/Chromium (`CHROME_PATH`)
  and an image-capable model. Screenshots and layout metrics go to the chat
  provider. Screenshots are also saved as chat images. Each fresh Chrome
  profile supports scrolling and up to eight ordered CSS-selector steps:
  fill empty text fields with dummy data, change native dropdowns, click
  non-form buttons, disclosure summaries or fragment links. The agent can
  compare captures before/after changes and with an attached reference.
  Reports include uncaught exception and console error counts. Use only
  trusted projects with test data: even non-submit controls can cause writes.
  Page scripts still run. Request filtering can prevent external assets,
  cross-origin APIs and non-GET/HEAD requests from loading normally.
  `cargo test configured_vision_review -- --ignored` uses the configured
  provider to read a random code from a synthetic screenshot (billable).
- Choose a Coding mode matching `loccle-cli`:
  - **AUTO** *(default)*: auto-approves reads, searches, workspace patches, and
    commands.
  - **VIBE**: auto-approves reads, searches, and workspace patches; asks
    approval before shell commands.
  - **SAFE**: auto-approves reads and searches; asks approval before patches
    (with per-file unified diffs) and shell commands.
  - **PLAN**: read-only planning (`read_files` and `search_codebase` only;
    patches and shell commands disabled).
- In Git repositories with an existing commit, optionally enable **Git
  checkpoints** to capture a private pre-turn snapshot (without touching
  `git stash list`) and restore the workspace to that checkpoint from the turn
  card if `HEAD` has not moved.

## Packaging and diagnostics

Check local dependencies and provider configuration from a terminal without
opening a window:

```sh
cargo run --locked -- --check-deps
```

### Linux

Build a distributable Linux archive (release binary, `.desktop` launcher,
scalable SVG icon, and `install.sh` / `uninstall.sh` for `~/.local`):

```sh
./packaging/linux/build-linux-bundle.sh
```

The archive is written to `dist/loccle-desktop-<version>-linux-<arch>.tar.gz`
with a `.sha256` checksum. Extract it and run `./install.sh` to install under
`~/.local` (or set `PREFIX=/your/prefix`). A clean installation opens directly
in Chat; missing optional tools (`git`) report specific install
guidance in Settings and `--check-deps` while keeping unrelated skills usable.

### Windows x64

On Windows, keep the Loccle SDK checkout at `../loccle`, install the Rust
`x86_64-pc-windows-msvc` target and [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/)
with the **Desktop development with C++** workload and Windows SDK, and meet
the [native GPUI Kit prerequisites](https://gpui-kit.com/docs/installation/).
Run from PowerShell in the repository root:

```powershell
.\packaging\windows\build-windows-bundle.ps1
```

If local scripts are disabled and your policy permits it, run the trusted
build script with `powershell -NoProfile -ExecutionPolicy RemoteSigned -File .\packaging\windows\build-windows-bundle.ps1`.
This applies only to that PowerShell process.

The script builds `dist/loccle-desktop-<version>-windows-x86_64.zip` with a
`.sha256` checksum. Extract the ZIP and open `loccle-desktop.exe`. No installer
or administrator access is needed. From PowerShell in the extracted folder,
run `.\loccle-desktop.exe --check-deps` to check local capabilities. Git for
Windows is optional and only needed for Coding checkpoints.

## Verify

```sh
cargo fmt --check
cargo clippy --locked --all-targets
cargo test --locked
```

Run the native window test separately in a Linux desktop session.

```sh
cargo test --locked streaming_stays_in_the_original_chat -- --ignored
```

To send one test prompt to the provider configured in the environment or
`.env`, run the opt-in test. It uses no saved chat history or project files.

```sh
cargo test --locked configured_provider_smoke -- --ignored
```

Run the optional Edit Image integration test against your configured model.
It sends a synthetic edit request and dimensions while processing the fixture
image locally.

```sh
cargo test --locked configured_image_skill_smoke -- --ignored
```


The optional Office test sends synthetic sales data to the configured chat
model and uses its response to create a Word report.

```sh
cargo test --locked configured_office_smoke -- --ignored
```

Developers with LibreOffice installed can independently check spreadsheet,
document and report compatibility using a temporary LibreOffice profile.

```sh
cargo test --locked libreoffice_round_trip -- --ignored
cargo test --locked libreoffice_converts_generated_pptx_to_pdf -- --ignored
```

Run the optional Motion integration test against your configured chat model. It
sends a synthetic 5-second two-image timeline prompt while rendering frames and
encoding locally in Rust.

```sh
cargo test --locked configured_motion_skill_smoke -- --ignored
```
