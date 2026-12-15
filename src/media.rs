use std::{sync::Arc, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{Client, RequestBuilder, StatusCode, multipart};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{
    artifacts::{ImageFile, ImageStore, PendingImage},
    provider::environment_values,
};

const TIMEOUT: Duration = Duration::from_secs(180);
const MAX_RESPONSE_BYTES: usize = 44 * 1024 * 1024;

#[derive(Clone)]
pub struct ImageProvider(Arc<Profile>);

struct Profile {
    base_url: String,
    model: String,
    key: Option<String>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageSize {
    #[default]
    Auto,
    Square,
    Landscape,
    Portrait,
}

impl ImageSize {
    pub const ALL: [Self; 4] = [Self::Auto, Self::Square, Self::Landscape, Self::Portrait];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Square => "Square",
            Self::Landscape => "Landscape",
            Self::Portrait => "Portrait",
        }
    }

    fn api_value(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Square => "1024x1024",
            Self::Landscape => "1536x1024",
            Self::Portrait => "1024x1536",
        }
    }
}

pub struct MediaJob {
    pub provider: ImageProvider,
    pub store: ImageStore,
    pub size: ImageSize,
    pub attachment: Option<ImageFile>,
}

impl ImageProvider {
    pub fn load() -> Result<Self, &'static str> {
        Self::from_env(environment_values()?)
    }

    fn from_env(mut read: impl FnMut(&str) -> Option<String>) -> Result<Self, &'static str> {
        let mut value = |name| {
            read(name)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let base = value("IMAGE_PROVIDER_BASE_URL")
            .or_else(|| value("PROVIDER_BASE_URL"))
            .ok_or(
                "Set IMAGE_PROVIDER_BASE_URL or PROVIDER_BASE_URL in .env to use an image provider.",
            )?;
        let model = value("IMAGE_PROVIDER_MODEL")
            .or_else(|| value("PROVIDER_MODEL"))
            .ok_or(
                "Set IMAGE_PROVIDER_MODEL or PROVIDER_MODEL in .env to select an image model.",
            )?;
        let key = value("IMAGE_PROVIDER_API_KEY").or_else(|| value("PROVIDER_API_KEY"));
        Self::new(&base, model, key)
    }

    fn new(base: &str, model: String, key: Option<String>) -> Result<Self, &'static str> {
        let url = Url::parse(base).map_err(|_| "Enter a valid image provider base URL.")?;
        if !matches!(url.scheme(), "https" | "http") || url.host().is_none() {
            return Err("Use an HTTP or HTTPS image provider base URL.");
        }
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(
                "The image provider URL cannot contain credentials, a query, or a fragment.",
            );
        }
        let base_url = url.as_str().trim_end_matches('/');
        if base_url.ends_with("/images/generations") || base_url.ends_with("/images/edits") {
            return Err(
                "Set the image API base URL, without /images/generations or /images/edits.",
            );
        }
        if url.host_str() == Some("api.openai.com") && key.is_none() {
            return Err(
                "Set IMAGE_PROVIDER_API_KEY or PROVIDER_API_KEY in .env to use the OpenAI Image API.",
            );
        }
        Ok(Self(Arc::new(Profile {
            base_url: base_url.into(),
            model,
            key,
        })))
    }

    pub fn destination(&self) -> &str {
        &self.0.base_url
    }

    pub fn model(&self) -> &str {
        &self.0.model
    }

    fn request(&self, client: &Client, operation: &str) -> RequestBuilder {
        let endpoint = format!("{}/images/{operation}", self.destination());
        let request = client.post(endpoint);
        match &self.0.key {
            Some(key) => request.bearer_auth(key),
            None => request,
        }
    }
}

impl MediaJob {
    pub async fn execute(
        self,
        prompt: String,
        progress: impl Fn(&'static str),
    ) -> Result<PendingImage, String> {
        self.execute_with_timeout(prompt, progress, TIMEOUT).await
    }

    async fn execute_with_timeout(
        self,
        prompt: String,
        progress: impl Fn(&'static str),
        timeout: Duration,
    ) -> Result<PendingImage, String> {
        if prompt.chars().count() > 32_000 {
            return Err("Use an image prompt of at most 32,000 characters.".into());
        }
        let client = Client::builder()
            .timeout(timeout)
            .connect_timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            // A failed response does not establish whether the provider billed the request.
            .retry(reqwest::retry::never())
            .build()
            .map_err(|_| "Could not initialize the image provider connection.")?;
        let size = self.size.api_value();
        let (request, filename) = if let Some(input) = self.attachment {
            progress("Preparing attachment…");
            let store = self.store.clone();
            let (bytes, mime, name) = tokio::task::spawn_blocking(move || {
                store.read_upload(&input).map_err(|e| e.to_string())
            })
            .await
            .map_err(|_| "Could not prepare the attachment.")??;
            let part = multipart::Part::bytes(bytes)
                .file_name(name)
                .mime_str(mime)
                .map_err(|_| "Could not prepare the image upload.")?;
            let form = multipart::Form::new()
                .part("image[]", part)
                .text("model", self.provider.model().to_owned())
                .text("prompt", prompt)
                .text("size", size)
                .text("output_format", "png")
                .text("n", "1");
            progress("Uploading and waiting for image edit…");
            (
                self.provider.request(&client, "edits").multipart(form),
                "AI edit.png",
            )
        } else {
            progress("Waiting for image generation…");
            (self.provider.request(&client, "generations").json(&serde_json::json!({
                "model": self.provider.model(), "prompt": prompt, "size": size, "n": 1, "output_format": "png"
            })), "Generated image.png")
        };
        let mut response = request.send().await.map_err(connection_error)?;
        let status = response.status();
        if !status.is_success() {
            return Err(match status {
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "Image provider rejected authentication or model access. Check its API key and permissions.".into(),
                StatusCode::TOO_MANY_REQUESTS => "Image provider rate or quota limit reached.".into(),
                StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => "Image provider rejected the request. Check the model, image options, and prompt.".into(),
                _ => format!("Image provider returned HTTP {}.", status.as_u16()),
            });
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(connection_error)? {
            if chunk.len() > MAX_RESPONSE_BYTES - body.len() {
                return Err("Image provider response exceeds the download limit.".into());
            }
            body.extend_from_slice(&chunk);
        }
        progress("Validating and saving image…");
        tokio::task::spawn_blocking(move || {
            let response: ImageResponse = serde_json::from_slice(&body)
                .map_err(|_| "Image provider returned an invalid response.")?;
            let encoded = response.data.first().and_then(|image| image.b64_json.as_deref())
                .ok_or("Image provider did not return an inline image. Use a GPT Image-compatible model.")?;
            let bytes = STANDARD.decode(encoded)
                .map_err(|_| "Image provider returned invalid image data.")?;
            let file = self.store.store_provider_png(bytes, filename.into()).map_err(|error| error.to_string())?;
            Ok(PendingImage::new(self.store, file))
        }).await.map_err(|_| "Could not validate the provider image.")?
    }
}

fn connection_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "Image request timed out. Check the provider before submitting again.".into()
    } else {
        "Could not reach the image provider. Check the connection and endpoint.".into()
    }
}

#[derive(Deserialize)]
struct ImageResponse {
    data: Vec<ResponseImage>,
}

#[derive(Deserialize)]
struct ResponseImage {
    b64_json: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Cursor, Read, Write},
        net::{TcpListener, TcpStream},
    };

    use crate::runtime::{Update, start_media};

    fn read_request(stream: &TcpStream) -> (String, Vec<u8>) {
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let headers = reader
            .by_ref()
            .lines()
            .map(Result::unwrap)
            .take_while(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let length = headers
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length: ")?
                    .parse()
                    .ok()
            })
            .unwrap();
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        (headers, body)
    }

    fn fixture(width: u32, height: u32) -> Vec<u8> {
        let mut output = Cursor::new(Vec::new());
        image::RgbaImage::new(width, height)
            .write_to(&mut output, image::ImageFormat::Png)
            .unwrap();
        output.into_inner()
    }

    fn listen() -> (TcpListener, ImageProvider) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let provider = ImageProvider::new(
            &format!("http://{}/v1", listener.local_addr().unwrap()),
            "fixture-image-model".into(),
            Some("media-fixture-token".into()),
        )
        .unwrap();
        (listener, provider)
    }

    fn write_response(mut stream: TcpStream, status: &str, body: &str) {
        write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    }

    fn result(updates: async_channel::Receiver<Update>) -> ImageFile {
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Progress(_) => {}
                Update::MediaDone(image) => return image.keep(),
                other => panic!("Unexpected media update: {other:?}"),
            }
        }
    }

    #[test]
    fn generation_and_revision_use_one_request_each_and_preserve_the_first_result() {
        let directory = tempfile::tempdir().unwrap();
        let store = ImageStore::new(directory.path().to_owned());
        let (listener, provider) = listen();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let (headers, body) = read_request(&socket);
            assert!(headers.starts_with("POST /v1/images/generations "));
            assert!(
                headers
                    .to_lowercase()
                    .contains("authorization: bearer media-fixture-token")
            );
            let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(request["model"], "fixture-image-model");
            assert_eq!(request["prompt"], "A square illustration");
            assert_eq!(request["size"], "1024x1024");
            assert_eq!(request["n"], 1);
            let response =
                serde_json::json!({"data":[{"b64_json": STANDARD.encode(fixture(10, 10))}]});
            write_response(socket, "200 OK", &response.to_string());

            (socket, _) = listener.accept().unwrap();
            let (headers, body) = read_request(&socket);
            assert!(headers.starts_with("POST /v1/images/edits "));
            assert!(headers.to_lowercase().contains("multipart/form-data"));
            let text = String::from_utf8_lossy(&body);
            assert!(text.contains("name=\"image[]\"; filename=\"attachment.png\""));
            assert!(text.contains("Revise the illustration"));
            assert!(text.contains("1024x1536"));
            assert!(body.windows(8).any(|window| window == b"\x89PNG\r\n\x1a\n"));
            let response =
                serde_json::json!({"data":[{"b64_json": STANDARD.encode(fixture(10, 15))}]});
            write_response(socket, "200 OK", &response.to_string());
        });
        let (_stop, updates) = start_media(
            MediaJob {
                store: store.clone(),
                provider: provider.clone(),
                size: ImageSize::Square,
                attachment: None,
            },
            "A square illustration".into(),
        )
        .unwrap();
        let first = result(updates);
        let first_bytes = std::fs::read(store.path(&first)).unwrap();
        let (_stop, updates) = start_media(
            MediaJob {
                store: store.clone(),
                provider,
                size: ImageSize::Portrait,
                attachment: Some(first.clone()),
            },
            "Revise the illustration".into(),
        )
        .unwrap();
        let second = result(updates);
        assert_ne!(first.id(), second.id());
        assert_eq!(std::fs::read(store.path(&first)).unwrap(), first_bytes);
        assert_eq!((second.width, second.height), (10, 15));
        server.join().unwrap();
    }

    #[test]
    fn timeout_and_stop_do_not_resend_or_publish() {
        for cancel in [false, true] {
            let (listener, provider) = listen();
            let (requested, seen) = std::sync::mpsc::channel();
            let (finish, wait) = std::sync::mpsc::channel();
            let server = std::thread::spawn(move || {
                let (socket, _) = listener.accept().unwrap();
                let _ = read_request(&socket);
                requested.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(4)).unwrap();
                listener.set_nonblocking(true).unwrap();
                assert_eq!(
                    listener.accept().unwrap_err().kind(),
                    std::io::ErrorKind::WouldBlock
                );
            });
            let directory = tempfile::tempdir().unwrap();
            let job = MediaJob {
                provider,
                store: ImageStore::new(directory.path().to_owned()),
                size: ImageSize::Auto,
                attachment: None,
            };
            if cancel {
                let (stop, updates) = start_media(job, "One image".into()).unwrap();
                seen.recv_timeout(Duration::from_secs(3)).unwrap();
                stop.send(()).unwrap();
                loop {
                    match updates.recv_blocking().unwrap() {
                        Update::Progress(_) => {}
                        Update::Stopped => break,
                        other => panic!("Unexpected media update: {other:?}"),
                    }
                }
            } else {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let error = runtime
                    .block_on(job.execute_with_timeout(
                        "One image".into(),
                        |_| {},
                        Duration::from_millis(350),
                    ))
                    .unwrap_err();
                seen.recv_timeout(Duration::from_secs(3)).unwrap();
                assert!(error.contains("timed out"));
            }
            finish.send(()).unwrap();
            server.join().unwrap();
            assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn invalid_provider_images_are_not_published() {
        let directory = tempfile::tempdir().unwrap();
        let (listener, provider) = listen();
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let _ = read_request(&socket);
            write_response(
                socket,
                "200 OK",
                r#"{"data":[{"b64_json":"bm90IGEgcG5n"}]}"#,
            );
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let error = runtime
            .block_on(
                MediaJob {
                    provider,
                    store: ImageStore::new(directory.path().to_owned()),
                    size: ImageSize::Auto,
                    attachment: None,
                }
                .execute("One image".into(), |_| {}),
            )
            .unwrap_err();
        assert!(error.contains("PNG"));
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
        server.join().unwrap();
    }

    #[test]
    fn image_provider_falls_back_to_provider_env_values_when_empty() {
        // Empty IMAGE_PROVIDER_* values fall back to PROVIDER_* values
        let fallback = ImageProvider::from_env(|name| match name {
            "IMAGE_PROVIDER_BASE_URL" => Some("   ".into()),
            "IMAGE_PROVIDER_MODEL" => Some("".into()),
            "IMAGE_PROVIDER_API_KEY" => Some("  ".into()),
            "PROVIDER_BASE_URL" => Some("https://api.openai.com/v1/".into()),
            "PROVIDER_MODEL" => Some("gpt-image-1".into()),
            "PROVIDER_API_KEY" => Some("chat-key".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(fallback.destination(), "https://api.openai.com/v1");
        assert_eq!(fallback.model(), "gpt-image-1");
        assert_eq!(fallback.0.key.as_deref(), Some("chat-key"));

        // Explicit IMAGE_PROVIDER_* values take precedence over PROVIDER_*
        let explicit = ImageProvider::from_env(|name| match name {
            "IMAGE_PROVIDER_BASE_URL" => Some("http://127.0.0.1:9090/v1".into()),
            "IMAGE_PROVIDER_MODEL" => Some("gpt-image-2".into()),
            "IMAGE_PROVIDER_API_KEY" => Some("image-key".into()),
            "PROVIDER_BASE_URL" => Some("http://127.0.0.1:8080/v1".into()),
            "PROVIDER_MODEL" => Some("gpt-4.1".into()),
            "PROVIDER_API_KEY" => Some("chat-key".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(explicit.destination(), "http://127.0.0.1:9090/v1");
        assert_eq!(explicit.model(), "gpt-image-2");
        assert_eq!(explicit.0.key.as_deref(), Some("image-key"));

        // Missing both base URLs or both models returns an error
        let missing_base = ImageProvider::from_env(|name| match name {
            "PROVIDER_MODEL" => Some("gpt-image-1".into()),
            _ => None,
        });
        assert!(missing_base.is_err());

        let missing_model = ImageProvider::from_env(|name| match name {
            "PROVIDER_BASE_URL" => Some("http://127.0.0.1:8080/v1".into()),
            _ => None,
        });
        assert!(missing_model.is_err());
    }
}
