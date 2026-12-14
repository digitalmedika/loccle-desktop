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

At startup the app reads provider settings from the environment and the
working directory's `.env` file. Environment variables take precedence. Restart
the app after changing settings. Keep the API key out of version control.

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
from that chat. The app does not attach project files or register file tools.
Chats, drafts, and project registrations live in memory until the window closes.

- Choose **New chat** for a standalone conversation.
- Choose **Add Folder** to register a project and start its first conversation.
  Click the folder row to start another conversation in the same project.
- Press **Enter** to send a message or **Shift + Enter** to insert a line break.
- Select **Stop** to cancel a response. One response can run at a time.
  If you switch chats, **View active chat** takes you back to the running one.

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
