use std::{
    path::PathBuf,
    time::Duration,
};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::artifacts::{ImageFile, ImageStore};

const DEFAULT_BROWSER_MAX_ITERATIONS: u32 = 30;
const DEFAULT_BROWSER_TIMEOUT_SECS: u64 = 30;

#[derive(Clone, Debug)]
pub struct Job {
    pub headless: bool,
    pub auto_approve: bool,
    pub screenshots: bool,
    pub executable_path: Option<PathBuf>,
    pub image_store: Option<ImageStore>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserStepStatus {
    Completed,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserStep {
    pub action: String,
    pub detail: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    pub status: BrowserStepStatus,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub screenshot: Option<ImageFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum BrowserActivity {
    Step(BrowserStep),
    Rejected { action: String, detail: String },
}

pub fn max_iterations() -> u32 {
    crate::provider::environment_values()
        .ok()
        .and_then(|mut get| get("LOCCLE_BROWSER_MAX_ITERATIONS"))
        .or_else(|| std::env::var("LOCCLE_BROWSER_MAX_ITERATIONS").ok())
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_BROWSER_MAX_ITERATIONS)
}

pub fn default_timeout() -> Duration {
    Duration::from_secs(DEFAULT_BROWSER_TIMEOUT_SECS)
}

pub fn configured_chrome_path() -> Option<PathBuf> {
    crate::provider::environment_values()
        .ok()
        .and_then(|mut get| get("CHROME_PATH"))
        .or_else(|| std::env::var("CHROME_PATH").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub fn detect_chrome() -> Result<PathBuf, &'static str> {
    if let Some(path) = configured_chrome_path() {
        return if path.is_file() {
            Ok(path)
        } else {
            Err("CHROME_PATH does not point to an existing Chrome or Chromium executable.")
        };
    }

    #[cfg(target_os = "macos")]
    let candidates = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ];
    #[cfg(windows)]
    let candidates = [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    ];
    #[cfg(not(any(windows, target_os = "macos")))]
    let candidates = [
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/snap/bin/chromium",
    ];

    candidates
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
        .ok_or("Chrome or Chromium was not found in standard locations. Install Chrome or set CHROME_PATH in .env.")
}

fn truncate_chars(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_owned();
    }
    let kept: String = trimmed.chars().take(max).collect();
    format!("{kept}…")
}

pub fn describe_action(input: &Value) -> (String, String) {
    let action = input
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("browser_action")
        .to_owned();
    let detail = match action.as_str() {
        "launch" | "navigate" => input
            .get("url")
            .and_then(Value::as_str)
            .map(|url| truncate_chars(url, 180))
            .unwrap_or_else(|| "(no URL)".into()),
        "click" => input
            .get("coordinate")
            .and_then(Value::as_str)
            .map(|coord| format!("at ({coord})"))
            .unwrap_or_else(|| "Click viewport".into()),
        "type" => input
            .get("text")
            .and_then(Value::as_str)
            .map(|text| format!("“{}”", truncate_chars(text, 80)))
            .unwrap_or_else(|| "Type text".into()),
        "press_key" => input
            .get("key")
            .and_then(Value::as_str)
            .map(|key| format!("Key: {key}"))
            .unwrap_or_else(|| "Press key".into()),
        "scroll_down" => "Scroll down".into(),
        "scroll_up" => "Scroll up".into(),
        "snapshot" => "Capture page snapshot".into(),
        "close" => "Close browser session".into(),
        _ => truncate_chars(&input.to_string(), 120),
    };
    (action, detail)
}

pub fn action_label(action: &str) -> &'static str {
    match action {
        "launch" => "LAUNCH",
        "navigate" => "NAVIGATE",
        "click" => "CLICK",
        "type" => "TYPE",
        "press_key" => "KEY",
        "scroll_down" => "SCROLL DOWN",
        "scroll_up" => "SCROLL UP",
        "snapshot" => "SNAPSHOT",
        "close" => "CLOSE",
        _ => "BROWSER",
    }
}

pub fn progress_label(input: &Value) -> &'static str {
    match input.get("action").and_then(Value::as_str) {
        Some("launch") => "Launching browser…",
        Some("navigate") => "Navigating page…",
        Some("click") => "Clicking on page…",
        Some("type") => "Typing into page…",
        Some("press_key") => "Pressing key…",
        Some("scroll_down" | "scroll_up") => "Scrolling page…",
        Some("snapshot") => "Capturing page snapshot…",
        Some("close") => "Closing browser…",
        _ => "Running browser action…",
    }
}

fn extract_snapshot_meta(value: &Value) -> (Option<String>, Option<String>) {
    let url = value
        .get("currentUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    (url, title)
}

fn extract_error_text(output: &Value) -> String {
    if let Some(s) = output.as_str() {
        return s.to_owned();
    }
    if let Some(msg) = output
        .get("error")
        .and_then(Value::as_str)
        .or_else(|| output.get("message").and_then(Value::as_str))
    {
        return msg.to_owned();
    }
    output.to_string()
}

pub fn parse_tool_result(
    input: &Value,
    output: Option<&Value>,
    is_error: bool,
    image_store: Option<&ImageStore>,
) -> BrowserActivity {
    let (action, detail) = describe_action(input);
    if is_error {
        let error = output.map(extract_error_text).unwrap_or_else(|| {
            "Browser action failed without returning details.".to_owned()
        });
        return BrowserActivity::Step(BrowserStep {
            action,
            detail,
            url: None,
            title: None,
            status: BrowserStepStatus::Failed,
            error: Some(error),
            screenshot: None,
        });
    }

    let Some(output) = output else {
        return BrowserActivity::Step(BrowserStep {
            action,
            detail,
            url: None,
            title: None,
            status: BrowserStepStatus::Failed,
            error: Some("Browser action produced no output.".into()),
            screenshot: None,
        });
    };

    if output.get("closed").and_then(Value::as_bool) == Some(true) {
        return BrowserActivity::Step(BrowserStep {
            action,
            detail,
            url: None,
            title: None,
            status: BrowserStepStatus::Completed,
            error: None,
            screenshot: None,
        });
    }

    let mut url = None;
    let mut title = None;
    let mut screenshot = None;

    if let Some(parts) = output.as_array() {
        for part in parts {
            match part.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(text) = part.get("text").and_then(Value::as_str)
                        && let Ok(parsed) = serde_json::from_str::<Value>(text)
                    {
                        let (u, t) = extract_snapshot_meta(&parsed);
                        if u.is_some() {
                            url = u;
                        }
                        if t.is_some() {
                            title = t;
                        }
                    }
                }
                Some("image") => {
                    if let (Some(store), Some(data)) =
                        (image_store, part.get("data").and_then(Value::as_str))
                        && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data)
                        && let Ok(file) =
                            store.store_provider_png(bytes, format!("browser-{action}.png"))
                    {
                        screenshot = Some(file);
                    }
                }
                _ => {}
            }
        }
    } else if output.is_object() {
        let (u, t) = extract_snapshot_meta(output);
        url = u;
        title = t;
    }

    BrowserActivity::Step(BrowserStep {
        action,
        detail,
        url,
        title,
        status: BrowserStepStatus::Completed,
        error: None,
        screenshot,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn describes_all_browser_actions() {
        assert_eq!(
            describe_action(&json!({"action": "launch", "url": "https://example.com"})),
            ("launch".into(), "https://example.com".into())
        );
        assert_eq!(
            describe_action(&json!({"action": "click", "coordinate": "120,240"})),
            ("click".into(), "at (120,240)".into())
        );
        assert_eq!(
            describe_action(&json!({"action": "type", "text": "hello world"})),
            ("type".into(), "“hello world”".into())
        );
        assert_eq!(
            describe_action(&json!({"action": "press_key", "key": "Enter"})),
            ("press_key".into(), "Key: Enter".into())
        );
        assert_eq!(
            describe_action(&json!({"action": "close"})),
            ("close".into(), "Close browser session".into())
        );
    }

    #[test]
    fn parses_text_snapshot_multimodal_screenshot_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let store = ImageStore::new(dir.path().to_path_buf());
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([30, 60, 90, 255]),
        ))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(&png);

        let text_out = json!({
            "currentUrl": "https://example.com/",
            "title": "Example Domain",
            "elements": [],
            "text": "Example Domain"
        });
        let BrowserActivity::Step(step) = parse_tool_result(
            &json!({"action": "launch", "url": "https://example.com"}),
            Some(&text_out),
            false,
            Some(&store),
        ) else {
            panic!("expected step");
        };
        assert_eq!(step.status, BrowserStepStatus::Completed);
        assert_eq!(step.url.as_deref(), Some("https://example.com/"));
        assert_eq!(step.title.as_deref(), Some("Example Domain"));
        assert!(step.screenshot.is_none());

        let multimodal = json!([
            {"type": "text", "text": text_out.to_string()},
            {"type": "image", "mediaType": "image/png", "data": encoded}
        ]);
        let BrowserActivity::Step(with_shot) = parse_tool_result(
            &json!({"action": "snapshot"}),
            Some(&multimodal),
            false,
            Some(&store),
        ) else {
            panic!("expected step");
        };
        assert_eq!(with_shot.status, BrowserStepStatus::Completed);
        assert_eq!(with_shot.url.as_deref(), Some("https://example.com/"));
        let shot = with_shot.screenshot.expect("screenshot should be stored");
        assert!(store.path(&shot).is_file());

        let err_out = json!("Chrome exited during startup");
        let BrowserActivity::Step(failed) = parse_tool_result(
            &json!({"action": "launch", "url": "https://example.com"}),
            Some(&err_out),
            true,
            None,
        ) else {
            panic!("expected step");
        };
        assert_eq!(failed.status, BrowserStepStatus::Failed);
        assert_eq!(
            failed.error.as_deref(),
            Some("Chrome exited during startup")
        );
    }
}
