use std::{io::Write, path::PathBuf, time::Duration};

use image::{ImageFormat, Rgb, RgbImage};
use qrcode::{Color, QrCode};
use serde::Deserialize;
use tempfile::NamedTempFile;
use url::Url;

use crate::auth::{self, USER_AGENT};

const DEFAULT_BILLING_API_URL: &str = "https://loccle-billing-api.sgp.appwrite.run";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Clone, Debug)]
pub struct BillingConfig {
    api_url: Url,
}

impl BillingConfig {
    pub fn load() -> Result<Self, &'static str> {
        Self::from_values(crate::provider::environment_values()?)
    }

    fn from_values(mut get: impl FnMut(&str) -> Option<String>) -> Result<Self, &'static str> {
        let raw = get("LOCCLE_BILLING_API_URL")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_BILLING_API_URL.to_owned());
        let url = Url::parse(raw.trim()).map_err(|_| "Invalid LOCCLE_BILLING_API_URL.")?;
        let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
            || !url.has_host()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("LOCCLE_BILLING_API_URL must be an HTTPS URL (HTTP only on loopback).");
        }
        Ok(Self { api_url: url })
    }

    fn endpoint(&self, path: &str) -> String {
        let base = self.api_url.as_str().trim_end_matches('/');
        let suffix = path.trim_start_matches('/');
        format!("{base}/{suffix}")
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[allow(dead_code)]
pub struct WalletSummary {
    #[serde(default)]
    pub has_wallet: bool,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub total_credited_usd: f64,
    #[serde(default)]
    pub spend_usd: f64,
    #[serde(default)]
    pub remaining_usd: f64,
    #[serde(default)]
    pub remaining_idr_est: i64,
    #[serde(default)]
    pub key_prefix: Option<String>,
    #[serde(default)]
    pub last_synced_at: Option<String>,
}

impl WalletSummary {
    pub fn is_active(&self) -> bool {
        self.has_wallet && self.status == "active" && self.remaining_usd > 0.0
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct TopUpConfig {
    pub min_topup_idr: i64,
    pub max_topup_idr: i64,
    pub step_idr: i64,
    pub presets_idr: Vec<i64>,
    pub fx_rate_idr_per_usd: f64,
    pub margin_rate: f64,
    pub qris_mdr_rate: f64,
}

impl Default for TopUpConfig {
    fn default() -> Self {
        Self {
            min_topup_idr: 10_000,
            max_topup_idr: 5_000_000,
            step_idr: 1_000,
            presets_idr: vec![25_000, 50_000, 100_000, 250_000],
            fx_rate_idr_per_usd: 16_500.0,
            margin_rate: 0.25,
            qris_mdr_rate: 0.007,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[allow(dead_code)]
pub struct OrderSummary {
    pub order_id: String,
    pub amount_idr: i64,
    pub credit_usd: f64,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub late_payment: bool,
    #[serde(default)]
    pub paid_at: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[allow(dead_code)]
pub struct CloudModel {
    pub id: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub input_cost_per_1m_usd: Option<f64>,
    #[serde(default)]
    pub output_cost_per_1m_usd: Option<f64>,
    #[serde(default)]
    pub max_input_tokens: Option<u64>,
    #[serde(default)]
    pub max_output_tokens: Option<u64>,
}

impl CloudModel {
    pub fn from_id(id: String) -> Self {
        Self {
            id,
            mode: None,
            input_cost_per_1m_usd: None,
            output_cost_per_1m_usd: None,
            max_input_tokens: None,
            max_output_tokens: None,
        }
    }

    pub fn pricing_summary(&self) -> String {
        let mut parts = Vec::new();
        match (self.input_cost_per_1m_usd, self.output_cost_per_1m_usd) {
            (Some(inp), Some(out)) => {
                parts.push(format!(
                    "In {} · Out {} / 1M tok",
                    format_usd_rate(inp),
                    format_usd_rate(out),
                ));
            }
            (Some(inp), None) => {
                parts.push(format!("In {} / 1M tok", format_usd_rate(inp)));
            }
            (None, Some(out)) => {
                parts.push(format!("Out {} / 1M tok", format_usd_rate(out)));
            }
            (None, None) => {
                parts.push("Harga per token mengikuti Loccle Cloud".to_owned());
            }
        }
        if let Some(ctx) = self.max_input_tokens.filter(|&n| n >= 1_000) {
            parts.push(format_context_window(ctx));
        }
        parts.join(" · ")
    }
}

pub fn format_usd_rate(usd: f64) -> String {
    if !usd.is_finite() || usd <= 0.0 {
        return "$0.00".to_owned();
    }
    if usd < 0.01 {
        let s = format!("{usd:.4}");
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        format!("${trimmed}")
    } else if usd < 10.0 {
        let s = format!("{usd:.3}");
        let trimmed = s.trim_end_matches('0');
        let formatted = if trimmed.ends_with('.') {
            format!("{trimmed}00")
        } else if trimmed
            .split_once('.')
            .is_some_and(|(_, frac)| frac.len() == 1)
        {
            format!("{trimmed}0")
        } else {
            trimmed.to_owned()
        };
        format!("${formatted}")
    } else {
        format!("${usd:.2}")
    }
}

pub fn format_context_window(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        let m = tokens as f64 / 1_000_000.0;
        if (m - m.round()).abs() < 0.05 {
            format!("{}M ctx", m.round() as u64)
        } else {
            format!("{m:.1}M ctx")
        }
    } else {
        format!("{}K ctx", tokens / 1_000)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[allow(dead_code)]
pub struct BillingStatus {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub wallet: WalletSummary,
    #[serde(default)]
    pub synced: bool,
    #[serde(default)]
    pub topup_config: TopUpConfig,
    #[serde(default)]
    pub models: Vec<CloudModel>,
    #[serde(default)]
    pub recent_orders: Vec<OrderSummary>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RuntimeCredentials {
    pub base_url: String,
    pub api_key: String,
    pub wallet: WalletSummary,
    #[serde(default)]
    pub models: Vec<CloudModel>,
}

#[derive(Clone, Debug, Deserialize)]
#[allow(dead_code)]
pub struct QrisOrder {
    pub order_id: String,
    #[serde(default)]
    pub doit_payment_id: Option<String>,
    pub amount_idr: i64,
    pub credit_usd: f64,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub qr_content: Option<String>,
    #[serde(default)]
    pub hosted_url: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[allow(dead_code)]
pub struct RegenerateQrResponse {
    pub order_id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub qr_content: Option<String>,
    #[serde(default)]
    pub hosted_url: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[allow(dead_code)]
pub struct OrderCheckResult {
    pub order_id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub credit_applied: bool,
    #[serde(default)]
    pub wallet: Option<WalletSummary>,
    #[serde(default)]
    pub qr_content: Option<String>,
    #[serde(default)]
    pub hosted_url: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
}

#[derive(Deserialize)]
struct ApiErrorBody {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    code: Option<String>,
}

#[derive(Deserialize)]
struct ModelsListResponse {
    #[serde(default)]
    data: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    id: String,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct ApiError {
    pub status: u16,
    pub code: Option<String>,
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

fn http_client() -> Result<reqwest::Client, ApiError> {
    reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .user_agent(USER_AGENT)
        .build()
        .map_err(|e| ApiError {
            status: 0,
            code: None,
            message: format!("Could not build HTTP client: {e}"),
        })
}

async fn authed_request<T: for<'de> Deserialize<'de>>(
    billing: &BillingConfig,
    auth_config: &auth::Config,
    session: &auth::Session,
    method: reqwest::Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> Result<T, ApiError> {
    let client = http_client()?;
    let url = billing.endpoint(path);

    for attempt in 0..2 {
        let jwt = session
            .create_jwt(auth_config)
            .await
            .map_err(|message| ApiError {
                status: 401,
                code: Some("auth_error".into()),
                message,
            })?;

        let mut send_err = None;
        let mut resp = None;
        for retry in 0..2u64 {
            let mut req = client
                .request(method.clone(), &url)
                .bearer_auth(&jwt)
                .header(reqwest::header::ACCEPT, "application/json");
            if let Some(payload) = &body {
                req = req.json(payload);
            }
            match req.send().await {
                Ok(r) => {
                    resp = Some(r);
                    break;
                }
                Err(e) => {
                    send_err = Some(e);
                    if retry == 0 {
                        tokio::time::sleep(Duration::from_millis(350)).await;
                    }
                }
            }
        }
        let resp = resp.ok_or_else(|| ApiError {
            status: 0,
            code: Some("network_error".into()),
            message: format!(
                "Could not reach Loccle billing server: {}",
                send_err.map(|e| e.to_string()).unwrap_or_default()
            ),
        })?;

        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED && attempt == 0 {
            session.invalidate_jwt();
            continue;
        }

        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let parsed = serde_json::from_str::<ApiErrorBody>(&text).ok();
            let message = parsed
                .as_ref()
                .and_then(|p| p.error.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("Billing API returned HTTP {status}."));
            return Err(ApiError {
                status: status.as_u16(),
                code: parsed.and_then(|p| p.code),
                message,
            });
        }

        return serde_json::from_str::<T>(&text).map_err(|e| ApiError {
            status: status.as_u16(),
            code: Some("decode_error".into()),
            message: format!("Invalid billing API response: {e}"),
        });
    }

    Err(ApiError {
        status: 401,
        code: Some("unauthorized".into()),
        message: "Authentication failed. Please sign in again.".into(),
    })
}

pub fn run_blocking<F, T>(future: F) -> Result<T, ApiError>
where
    F: std::future::Future<Output = Result<T, ApiError>>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| ApiError {
            status: 0,
            code: None,
            message: format!("Could not start async runtime: {e}"),
        })?;
    rt.block_on(future)
}

pub async fn fetch_status(
    billing: &BillingConfig,
    auth_config: &auth::Config,
    session: &auth::Session,
) -> Result<BillingStatus, ApiError> {
    authed_request(
        billing,
        auth_config,
        session,
        reqwest::Method::GET,
        "/status",
        None,
    )
    .await
}

pub async fn fetch_runtime_credentials(
    billing: &BillingConfig,
    auth_config: &auth::Config,
    session: &auth::Session,
) -> Result<RuntimeCredentials, ApiError> {
    authed_request(
        billing,
        auth_config,
        session,
        reqwest::Method::POST,
        "/runtime-credentials",
        Some(serde_json::json!({})),
    )
    .await
}

pub async fn create_qris_order(
    billing: &BillingConfig,
    auth_config: &auth::Config,
    session: &auth::Session,
    amount_idr: i64,
) -> Result<QrisOrder, ApiError> {
    authed_request(
        billing,
        auth_config,
        session,
        reqwest::Method::POST,
        "/orders/qris",
        Some(serde_json::json!({ "amount_idr": amount_idr })),
    )
    .await
}

pub async fn regenerate_qr(
    billing: &BillingConfig,
    auth_config: &auth::Config,
    session: &auth::Session,
    order_id: &str,
) -> Result<RegenerateQrResponse, ApiError> {
    authed_request(
        billing,
        auth_config,
        session,
        reqwest::Method::POST,
        &format!("/orders/{order_id}/regenerate-qr"),
        Some(serde_json::json!({})),
    )
    .await
}

pub async fn check_order_status(
    billing: &BillingConfig,
    auth_config: &auth::Config,
    session: &auth::Session,
    order_id: &str,
) -> Result<OrderCheckResult, ApiError> {
    authed_request(
        billing,
        auth_config,
        session,
        reqwest::Method::POST,
        &format!("/orders/{order_id}/check"),
        Some(serde_json::json!({})),
    )
    .await
}

pub async fn fetch_available_models(
    base_url: &str,
    api_key: &str,
) -> Result<Vec<String>, ApiError> {
    let client = http_client()?;
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let resp = client
        .get(&url)
        .bearer_auth(api_key)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| ApiError {
            status: 0,
            code: Some("network_error".into()),
            message: format!("Could not load Loccle Cloud models: {e}"),
        })?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(ApiError {
            status: status.as_u16(),
            code: None,
            message: format!("Could not fetch model list (HTTP {status})."),
        });
    }
    let parsed: ModelsListResponse = serde_json::from_str(&text).map_err(|e| ApiError {
        status: status.as_u16(),
        code: Some("decode_error".into()),
        message: format!("Could not parse model list: {e}"),
    })?;
    let mut models: Vec<String> = parsed.data.into_iter().map(|m| m.id).collect();
    models.sort();
    models.dedup();
    Ok(models)
}

/// Keeps the rendered QRIS PNG file alive on disk while the QRIS payment UI is open.
pub struct QrImageHandle {
    _file: NamedTempFile,
    pub path: PathBuf,
}

pub fn render_qris_png_bytes(qr_content: &str) -> Result<Vec<u8>, String> {
    let trimmed = qr_content.trim();
    if trimmed.is_empty() {
        return Err("QRIS payload is empty.".into());
    }
    let code = QrCode::new(trimmed.as_bytes()).map_err(|e| format!("Invalid QRIS data: {e}"))?;
    let width = code.width();
    let quiet = 4usize;
    let total_modules = width + quiet * 2;
    let scale = (320 / total_modules).max(4);
    let img_size = (total_modules * scale) as u32;

    let white = Rgb([255u8, 255, 255]);
    let black = Rgb([17u8, 17, 23]);
    let mut img = RgbImage::from_pixel(img_size, img_size, white);

    for y in 0..width {
        for x in 0..width {
            if code[(x, y)] == Color::Dark {
                let px0 = ((x + quiet) * scale) as u32;
                let py0 = ((y + quiet) * scale) as u32;
                for dy in 0..scale as u32 {
                    for dx in 0..scale as u32 {
                        img.put_pixel(px0 + dx, py0 + dy, black);
                    }
                }
            }
        }
    }

    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png)
        .map_err(|e| format!("Failed encoding QRIS PNG: {e}"))?;
    Ok(out.into_inner())
}

pub fn write_qris_temp_png(qr_content: &str) -> Result<QrImageHandle, String> {
    let bytes = render_qris_png_bytes(qr_content)?;
    let mut file = tempfile::Builder::new()
        .prefix("loccle-qris-")
        .suffix(".png")
        .tempfile()
        .map_err(|e| format!("Could not create temp QR file: {e}"))?;
    file.write_all(&bytes)
        .map_err(|e| format!("Could not write QR image: {e}"))?;
    let path = file.path().to_path_buf();
    Ok(QrImageHandle { _file: file, path })
}

pub fn format_idr(amount: i64) -> String {
    let negative = amount < 0;
    let digits = amount.unsigned_abs().to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            grouped.push('.');
        }
        grouped.push(ch);
    }
    let formatted: String = grouped.chars().rev().collect();
    if negative {
        format!("-Rp {formatted}")
    } else {
        format!("Rp {formatted}")
    }
}

pub fn estimate_credit_usd(amount_idr: i64, cfg: &TopUpConfig) -> f64 {
    if amount_idr <= 0 || cfg.fx_rate_idr_per_usd <= 0.0 {
        return 0.0;
    }
    let mdr = (amount_idr as f64 * cfg.qris_mdr_rate).round();
    let net = (amount_idr as f64 - mdr).max(0.0);
    let raw = net / cfg.fx_rate_idr_per_usd / (1.0 + cfg.margin_rate);
    (raw * 10_000.0 + 1e-9).floor() / 10_000.0
}

pub fn is_budget_exceeded_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("budget_exceeded")
        || lower.contains("budget has been exceeded")
        || lower.contains("exceeded your budget")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_idr_with_dot_thousands_separators() {
        assert_eq!(format_idr(0), "Rp 0");
        assert_eq!(format_idr(10_000), "Rp 10.000");
        assert_eq!(format_idr(50_000), "Rp 50.000");
        assert_eq!(format_idr(1_250_000), "Rp 1.250.000");
    }

    #[test]
    fn estimates_usd_credit_matching_backend_formula() {
        let cfg = TopUpConfig {
            fx_rate_idr_per_usd: 16_000.0,
            margin_rate: 0.25,
            qris_mdr_rate: 0.007,
            ..Default::default()
        };
        assert_eq!(estimate_credit_usd(100_000, &cfg), 4.965);
    }

    #[test]
    fn renders_valid_png_from_qris_string() {
        let sample = "00020101021226620014ID.CO.QRIS.WWW01189360050300000898245204549953033605802ID5912LOCCLE CLOUD6007JAKARTA6304ABCD";
        let bytes = render_qris_png_bytes(sample).unwrap();
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert!(decoded.width() >= 200);
        assert_eq!(decoded.width(), decoded.height());
    }

    #[test]
    fn detects_litellm_budget_exceeded_errors() {
        assert!(is_budget_exceeded_error(
            r#"{"error":{"message":"Budget has been exceeded! Current cost: 1.00, Max budget: 1.00"}}"#
        ));
        assert!(is_budget_exceeded_error("HTTP 422 budget_exceeded"));
        assert!(!is_budget_exceeded_error("Connection refused"));
    }

    #[test]
    fn rejects_insecure_remote_billing_url() {
        assert!(
            BillingConfig::from_values(
                |k| (k == "LOCCLE_BILLING_API_URL").then(|| "http://evil.example".into())
            )
            .is_err()
        );
        assert!(
            BillingConfig::from_values(
                |k| (k == "LOCCLE_BILLING_API_URL").then(|| "http://127.0.0.1:3000".into())
            )
            .is_ok()
        );
        assert!(BillingConfig::from_values(|_| None).is_ok());
    }

    #[test]
    fn formats_cloud_model_pricing_and_context_cleanly() {
        let model = CloudModel {
            id: "deepseek-v4.1-flash:netra".into(),
            mode: Some("chat".into()),
            input_cost_per_1m_usd: Some(0.31),
            output_cost_per_1m_usd: Some(1.21),
            max_input_tokens: Some(1_000_000),
            max_output_tokens: Some(65_535),
        };
        assert_eq!(
            model.pricing_summary(),
            "In $0.31 · Out $1.21 / 1M tok · 1M ctx"
        );

        let tiny = CloudModel {
            id: "nano".into(),
            mode: None,
            input_cost_per_1m_usd: Some(0.0075),
            output_cost_per_1m_usd: Some(0.03),
            max_input_tokens: Some(128_000),
            max_output_tokens: None,
        };
        assert_eq!(
            tiny.pricing_summary(),
            "In $0.0075 · Out $0.03 / 1M tok · 128K ctx"
        );
    }

    #[test]
    fn fetches_and_sorts_models_from_litellm_endpoint() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}/v1", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap();
                let req = std::str::from_utf8(&buf[..n]).unwrap().to_ascii_lowercase();
                assert!(req.starts_with("get /v1/models http/1.1\r\n"));
                assert!(req.contains("\r\nauthorization: bearer sk-virt-test\r\n"));
                let body = r#"{"data":[{"id":"claude-sonnet"},{"id":"gpt-4.1-mini"},{"id":"claude-sonnet"}],"object":"list"}"#;
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            });
            let models = fetch_available_models(&base, "sk-virt-test").await.unwrap();
            server.await.unwrap();
            assert_eq!(models, vec!["claude-sonnet", "gpt-4.1-mini"]);
        });
    }
}
