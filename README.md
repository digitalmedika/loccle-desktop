# Loccle Desktop

A Rust desktop client for the Loccle SDK, built with GPUI Kit 0.13.
See [PLAN.md](PLAN.md) for the roadmap.

## Run the local preview

Keep the Loccle SDK checkout at `../loccle` relative to this repository.
Install Rust and the [native GPUI Kit prerequisites](https://gpui-kit.com/docs/installation/),
then run the following command from a Linux desktop session.

```sh
cargo run --locked
```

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
`~/.local/share/loccle-desktop/workspace.json` by default on Linux. The app
restores the last selected conversation. Only one instance can write the local
workspace at a time.

- Choose **New chat** for a standalone conversation.
- Choose **Add Folder** to register a project and start its first conversation.
  Click the folder row to start another conversation in the same project.
- Use **Search conversations** to filter chats by message text or project path.
  If a folder has moved, open one of its conversations and choose **Reconnect**.
- Press **Enter** to send a message or **Shift + Enter** to insert a line break.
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

Loccle uses the GPT Image-compatible API with inline PNG results. An
authentication-free compatible server can omit `IMAGE_PROVIDER_API_KEY`.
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
attachment. Chat history and chat credentials stay out of these requests.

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
