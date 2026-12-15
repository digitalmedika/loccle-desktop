mod render;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::artifacts::{ImageFile, ImageStore, export_copy};

pub(super) type BoxError = Box<dyn std::error::Error + Send + Sync>;

pub const MAX_MOTION_IMAGES: usize = 8;
const MIN_DIMENSION: u32 = 64;
const MAX_WIDTH: u32 = 1920;
const MAX_HEIGHT: u32 = 1080;
const MIN_FPS: u32 = 1;
const MAX_FPS: u32 = 30;
const MIN_SCENE_MS: u32 = 200;
const MAX_SCENE_MS: u32 = 30_000;
const MIN_TOTAL_MS: u32 = 500;
const MAX_TOTAL_MS: u32 = 60_000;
const MAX_SCENES: usize = 12;
const MAX_OVERLAYS: usize = 16;
const MAX_FRAMES: u32 = 1800;
const MAX_TEXT_CHARS: usize = 240;
pub(super) const MAX_OUTPUT_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Store(pub PathBuf);

impl Store {
    pub fn video_path(&self, clip: &MotionClip) -> PathBuf {
        self.0
            .join(format!("{}.{}", clip.id, clip.format.extension()))
    }

    pub fn poster_path(&self, clip: &MotionClip) -> PathBuf {
        self.0.join(format!("{}-poster.png", clip.id))
    }

    pub fn preview_path(&self, clip: &MotionClip) -> PathBuf {
        match clip.format {
            VideoFormat::Mp4 => self.0.join(format!("{}-preview.gif", clip.id)),
            VideoFormat::Gif => self.video_path(clip),
        }
    }

    pub fn export(
        &self,
        clip: &MotionClip,
        destination: &Path,
        project: Option<&Path>,
    ) -> Result<(), BoxError> {
        export_copy(
            &self.video_path(clip),
            clip.format.extension(),
            destination,
            project,
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoFormat {
    #[default]
    Mp4,
    Gif,
}

impl VideoFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Gif => "gif",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4",
            Self::Gif => "GIF",
        }
    }

    fn default_fps(self) -> u32 {
        match self {
            Self::Mp4 => 24,
            Self::Gif => 15,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFit {
    #[default]
    Contain,
    Cover,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextPosition {
    Top,
    #[default]
    Center,
    Bottom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transition {
    #[default]
    None,
    Fade,
    SlideLeft,
    SlideUp,
}

impl Transition {
    fn label(self) -> &'static str {
        match self {
            Self::None => "cut",
            Self::Fade => "fade",
            Self::SlideLeft => "slide left",
            Self::SlideUp => "slide up",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraMotion {
    #[default]
    None,
    ZoomIn,
    ZoomOut,
}

fn default_width() -> u32 {
    1280
}

fn default_height() -> u32 {
    720
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionSpec {
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    pub fps: Option<u32>,
    #[serde(default)]
    pub format: VideoFormat,
    pub background: Option<String>,
    pub scenes: Vec<Scene>,
    #[serde(default)]
    pub overlays: Vec<TextOverlay>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    pub duration_ms: u32,
    pub image: Option<String>,
    #[serde(default)]
    pub fit: ImageFit,
    pub background: Option<String>,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub text_position: Option<TextPosition>,
    pub text_color: Option<String>,
    #[serde(default)]
    pub transition: Transition,
    pub transition_ms: Option<u32>,
    #[serde(default)]
    pub motion: CameraMotion,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextOverlay {
    pub text: String,
    pub start_ms: u32,
    pub end_ms: u32,
    #[serde(default)]
    pub position: TextPosition,
    pub font_size: Option<u32>,
    pub color: Option<String>,
    pub fade_ms: Option<u32>,
}

pub(super) struct ValidatedSpec {
    pub spec: MotionSpec,
    pub fps: u32,
    pub total_duration_ms: u32,
    pub total_frames: u32,
    pub default_bg: [u8; 4],
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SceneSummary {
    pub start_ms: u32,
    pub end_ms: u32,
    pub image: Option<String>,
    pub title: Option<String>,
    pub transition: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OverlaySummary {
    pub start_ms: u32,
    pub end_ms: u32,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MotionClip {
    pub id: Uuid,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub duration_ms: u32,
    pub format: VideoFormat,
    #[serde(default)]
    pub scenes: Vec<SceneSummary>,
    #[serde(default)]
    pub overlays: Vec<OverlaySummary>,
}

impl MotionClip {
    pub(super) fn from_validated(validated: &ValidatedSpec) -> Self {
        let mut cursor = 0u32;
        let scenes = validated
            .spec
            .scenes
            .iter()
            .map(|scene| {
                let start_ms = cursor;
                let end_ms = cursor.saturating_add(scene.duration_ms);
                cursor = end_ms;
                SceneSummary {
                    start_ms,
                    end_ms,
                    image: scene.image.clone(),
                    title: scene
                        .title
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    transition: scene.transition.label().to_owned(),
                }
            })
            .collect();
        let overlays = validated
            .spec
            .overlays
            .iter()
            .map(|overlay| OverlaySummary {
                start_ms: overlay.start_ms,
                end_ms: overlay.end_ms,
                text: overlay.text.trim().to_owned(),
            })
            .collect();
        let label = validated
            .spec
            .scenes
            .iter()
            .find_map(|s| s.title.as_deref().map(str::trim).filter(|t| !t.is_empty()))
            .or_else(|| {
                validated
                    .spec
                    .overlays
                    .first()
                    .map(|o| o.text.trim())
                    .filter(|t| !t.is_empty())
            })
            .map(sanitize_stem)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "motion-clip".into());
        Self {
            id: Uuid::new_v4(),
            name: format!("{label}.{}", validated.spec.format.extension()),
            width: validated.spec.width,
            height: validated.spec.height,
            fps: validated.fps,
            duration_ms: validated.total_duration_ms,
            format: validated.spec.format,
            scenes,
            overlays,
        }
    }
}

#[derive(Debug)]
pub struct PendingMotion {
    pub clip: MotionClip,
    #[allow(dead_code)]
    pub(super) staging: tempfile::TempDir,
    pub(super) video_file: PathBuf,
    pub(super) poster_file: PathBuf,
    pub(super) preview_file: Option<PathBuf>,
}

impl PendingMotion {
    pub fn keep(self, store: &Store) -> Result<MotionClip, BoxError> {
        fs::create_dir_all(&store.0)?;
        let video_dst = store.video_path(&self.clip);
        let poster_dst = store.poster_path(&self.clip);
        let preview_dst = self
            .preview_file
            .as_ref()
            .map(|_| store.preview_path(&self.clip));

        let mut moved = Vec::new();
        let move_file =
            |src: &Path, dst: &Path, moved: &mut Vec<PathBuf>| -> Result<(), BoxError> {
                if dst.exists() {
                    return Err("Motion artifact already exists.".into());
                }
                fs::rename(src, dst)?;
                moved.push(dst.to_path_buf());
                Ok(())
            };

        let result = (|| -> Result<(), BoxError> {
            move_file(&self.video_file, &video_dst, &mut moved)?;
            move_file(&self.poster_file, &poster_dst, &mut moved)?;
            if let (Some(src), Some(dst)) = (&self.preview_file, &preview_dst) {
                move_file(src, dst, &mut moved)?;
            }
            #[cfg(unix)]
            fs::File::open(&store.0)?.sync_all()?;
            Ok(())
        })();

        if let Err(err) = result {
            for path in moved {
                let _ = fs::remove_file(path);
            }
            return Err(err);
        }

        Ok(self.clip)
    }
}

#[derive(Clone)]
pub struct Job {
    pub store: Store,
    pub image_store: ImageStore,
    pub images: Vec<ImageFile>,
}

impl Job {
    pub fn render(
        &self,
        spec: MotionSpec,
        cancel: &CancellationToken,
        on_progress: &(dyn Fn(&'static str) + Send + Sync),
    ) -> Result<PendingMotion, BoxError> {
        let encoder = ffmpeg_status().map_err(BoxError::from)?;
        self.render_with_bins(spec, "ffmpeg", "ffprobe", encoder, cancel, on_progress)
    }

    pub(crate) fn render_with_bins(
        &self,
        spec: MotionSpec,
        ffmpeg_bin: &str,
        ffprobe_bin: &str,
        mp4_encoder: &str,
        cancel: &CancellationToken,
        on_progress: &(dyn Fn(&'static str) + Send + Sync),
    ) -> Result<PendingMotion, BoxError> {
        let validated = spec.validate(self.images.len())?;
        render::render_to_staging(render::RenderContext {
            store: &self.store,
            image_store: &self.image_store,
            images: &self.images,
            spec: validated,
            ffmpeg_bin,
            ffprobe_bin,
            mp4_encoder,
            cancel,
            on_progress,
        })
    }

    pub fn configure(
        self,
        config: &mut loccle::AgentConfig,
        events: async_channel::Sender<crate::runtime::Update>,
    ) -> Result<(), String> {
        let instructions = crate::skills::motion_instructions()?;
        let inventory = if self.images.is_empty() {
            "Attached images: none (you can still create title/text motion clips).".to_owned()
        } else {
            let list = self
                .images
                .iter()
                .enumerate()
                .map(|(idx, img)| {
                    format!(
                        "- img-{}: {} ({} × {} px)",
                        idx + 1,
                        img.name,
                        img.width,
                        img.height
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            format!("Attached images (use exact asset IDs):\n{list}")
        };

        config.system_prompt = Some(format!("{instructions}\n\n{inventory}"));
        config.max_iterations = Some(12);

        let schema = json!({
            "type": "object",
            "required": ["scenes"],
            "additionalProperties": false,
            "properties": {
                "width": { "type": "integer", "minimum": MIN_DIMENSION, "maximum": MAX_WIDTH },
                "height": { "type": "integer", "minimum": MIN_DIMENSION, "maximum": MAX_HEIGHT },
                "fps": { "type": "integer", "minimum": MIN_FPS, "maximum": MAX_FPS },
                "format": { "type": "string", "enum": ["mp4", "gif"] },
                "background": { "type": "string", "description": "Canvas background color in #RRGGBB" },
                "scenes": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_SCENES,
                    "items": {
                        "type": "object",
                        "required": ["duration_ms"],
                        "additionalProperties": false,
                        "properties": {
                            "duration_ms": { "type": "integer", "minimum": MIN_SCENE_MS, "maximum": MAX_SCENE_MS },
                            "image": { "type": "string", "description": "Host-provided asset ID such as img-1" },
                            "fit": { "type": "string", "enum": ["contain", "cover"] },
                            "background": { "type": "string", "description": "Scene background in #RRGGBB" },
                            "title": { "type": "string" },
                            "subtitle": { "type": "string" },
                            "text_position": { "type": "string", "enum": ["top", "center", "bottom"] },
                            "text_color": { "type": "string", "description": "Text color in #RRGGBB" },
                            "transition": { "type": "string", "enum": ["none", "fade", "slide_left", "slide_up"] },
                            "transition_ms": { "type": "integer", "minimum": 0, "maximum": 2000 },
                            "motion": { "type": "string", "enum": ["none", "zoom_in", "zoom_out"] }
                        }
                    }
                },
                "overlays": {
                    "type": "array",
                    "maxItems": MAX_OVERLAYS,
                    "items": {
                        "type": "object",
                        "required": ["text", "start_ms", "end_ms"],
                        "additionalProperties": false,
                        "properties": {
                            "text": { "type": "string" },
                            "start_ms": { "type": "integer", "minimum": 0, "maximum": MAX_TOTAL_MS },
                            "end_ms": { "type": "integer", "minimum": 1, "maximum": MAX_TOTAL_MS },
                            "position": { "type": "string", "enum": ["top", "center", "bottom"] },
                            "font_size": { "type": "integer", "minimum": 12, "maximum": 160 },
                            "color": { "type": "string", "description": "Text color in #RRGGBB" },
                            "fade_ms": { "type": "integer", "minimum": 0, "maximum": 2000 }
                        }
                    }
                }
            }
        });

        let tool = loccle::create_tool(
            "render_motion",
            "Render a local MP4 video or animated GIF from structured scenes, attached images, text, and transitions.",
            schema,
            move |spec: MotionSpec, ctx| {
                let job = self.clone();
                let events = events.clone();
                async move {
                    let cancel = ctx.cancellation_token.clone();
                    let progress_events = events.clone();
                    let task = tokio::task::spawn_blocking(move || {
                        job.render(spec, &cancel, &|stage| {
                            let _ =
                                progress_events.try_send(crate::runtime::Update::Progress(stage));
                        })
                        .map_err(|e| e.to_string())
                    });
                    let pending = task.await.map_err(|e| e.to_string())??;
                    let summary = json!({
                        "id": pending.clip.id,
                        "name": pending.clip.name,
                        "format": pending.clip.format.extension(),
                        "width": pending.clip.width,
                        "height": pending.clip.height,
                        "fps": pending.clip.fps,
                        "duration_ms": pending.clip.duration_ms,
                    });
                    events
                        .try_send(crate::runtime::Update::Motion(pending))
                        .map_err(|_| "Motion preview is unavailable.")?;
                    Ok::<_, String>(summary)
                }
            },
        );

        config.tools.push(tool.arced());
        Ok(())
    }
}

impl MotionSpec {
    pub(super) fn validate(self, image_count: usize) -> Result<ValidatedSpec, BoxError> {
        if self.width < MIN_DIMENSION
            || self.width > MAX_WIDTH
            || self.height < MIN_DIMENSION
            || self.height > MAX_HEIGHT
        {
            return Err(format!(
                "Use dimensions between {MIN_DIMENSION}×{MIN_DIMENSION} and {MAX_WIDTH}×{MAX_HEIGHT}."
            )
            .into());
        }
        if !self.width.is_multiple_of(2) || !self.height.is_multiple_of(2) {
            return Err("Width and height must be even numbers.".into());
        }

        let fps = self.fps.unwrap_or_else(|| self.format.default_fps());
        if !(MIN_FPS..=MAX_FPS).contains(&fps) {
            return Err(format!("Use an FPS between {MIN_FPS} and {MAX_FPS}.").into());
        }

        if self.scenes.is_empty() || self.scenes.len() > MAX_SCENES {
            return Err(format!("Provide between 1 and {MAX_SCENES} scenes.").into());
        }
        if self.overlays.len() > MAX_OVERLAYS {
            return Err(format!("Provide at most {MAX_OVERLAYS} text overlays.").into());
        }

        let default_bg = self
            .background
            .as_deref()
            .map(parse_color)
            .transpose()?
            .unwrap_or([17, 19, 26, 255]);

        let mut total_duration_ms = 0u32;
        for scene in &self.scenes {
            if !(MIN_SCENE_MS..=MAX_SCENE_MS).contains(&scene.duration_ms) {
                return Err(format!(
                    "Each scene duration must be between {MIN_SCENE_MS} ms and {MAX_SCENE_MS} ms."
                )
                .into());
            }
            total_duration_ms = total_duration_ms.saturating_add(scene.duration_ms);

            if let Some(asset_id) = scene.image.as_deref() {
                let Some(idx) = parse_asset_id(asset_id) else {
                    return Err(format!("Invalid image asset ID '{asset_id}'.").into());
                };
                if idx >= image_count {
                    return Err(format!(
                        "Image asset '{asset_id}' is not attached to this conversation."
                    )
                    .into());
                }
            }
            if let Some(bg) = scene.background.as_deref() {
                parse_color(bg)?;
            }
            if let Some(color) = scene.text_color.as_deref() {
                parse_color(color)?;
            }
            if let Some(title) = scene.title.as_deref() {
                validate_text(title)?;
            }
            if let Some(subtitle) = scene.subtitle.as_deref() {
                validate_text(subtitle)?;
            }
            if let Some(tms) = scene.transition_ms
                && tms > 2000
            {
                return Err("Transition duration cannot exceed 2000 ms.".into());
            }
        }

        if !(MIN_TOTAL_MS..=MAX_TOTAL_MS).contains(&total_duration_ms) {
            return Err(format!(
                "Total duration must be between {MIN_TOTAL_MS} ms and {MAX_TOTAL_MS} ms."
            )
            .into());
        }

        for overlay in &self.overlays {
            let trimmed = overlay.text.trim();
            if trimmed.is_empty() {
                return Err("Overlay text cannot be empty.".into());
            }
            validate_text(trimmed)?;
            if overlay.start_ms >= overlay.end_ms || overlay.end_ms > total_duration_ms {
                return Err(
                    "Overlay start_ms must be less than end_ms and within total clip duration."
                        .into(),
                );
            }
            if let Some(size) = overlay.font_size
                && !(12..=160).contains(&size)
            {
                return Err("Overlay font_size must be between 12 and 160.".into());
            }
            if let Some(color) = overlay.color.as_deref() {
                parse_color(color)?;
            }
            if let Some(fms) = overlay.fade_ms
                && fms > 2000
            {
                return Err("Overlay fade_ms cannot exceed 2000 ms.".into());
            }
        }

        let total_frames = ((u64::from(total_duration_ms) * u64::from(fps) + 500) / 1000) as u32;
        if total_frames == 0 || total_frames > MAX_FRAMES {
            return Err(format!("Clip frame count must be between 1 and {MAX_FRAMES}.").into());
        }

        Ok(ValidatedSpec {
            spec: self,
            fps,
            total_duration_ms,
            total_frames,
            default_bg,
        })
    }
}

pub(super) fn parse_asset_id(value: &str) -> Option<usize> {
    let number = value.strip_prefix("img-")?.parse::<usize>().ok()?;
    number.checked_sub(1)
}

pub(super) fn parse_color(value: &str) -> Result<[u8; 4], BoxError> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Use colors in #RRGGBB format.".into());
    }
    let rgb = u32::from_str_radix(hex, 16)?.to_be_bytes();
    Ok([rgb[1], rgb[2], rgb[3], 255])
}

fn validate_text(value: &str) -> Result<(), BoxError> {
    if value.chars().count() > MAX_TEXT_CHARS {
        return Err(format!("Text entries can be at most {MAX_TEXT_CHARS} characters.").into());
    }
    if value.chars().any(|c| c.is_control() && c != '\n') {
        return Err("Text cannot contain control characters.".into());
    }
    Ok(())
}

fn sanitize_stem(value: &str) -> String {
    let mut out = String::new();
    let mut last_dash = true;
    for ch in value.chars().take(48) {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_end_matches('-').to_owned()
}

pub fn ffmpeg_status() -> Result<&'static str, &'static str> {
    static DETECTED: OnceLock<Result<&'static str, &'static str>> = OnceLock::new();
    *DETECTED.get_or_init(|| detect_ffmpeg("ffmpeg"))
}

fn detect_ffmpeg(bin: &str) -> Result<&'static str, &'static str> {
    let output = Command::new(bin)
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| "FFmpeg is required for Motion. Install ffmpeg and ensure it is on PATH.")?;
    if !output.status.success() {
        return Err("FFmpeg did not respond cleanly. Check your ffmpeg installation.");
    }
    let text = String::from_utf8_lossy(&output.stdout);
    for candidate in ["libx264", "libopenh264", "mpeg4"] {
        if text
            .lines()
            .any(|line| line.split_whitespace().nth(1) == Some(candidate))
        {
            return Ok(candidate);
        }
    }
    Err(
        "FFmpeg was found, but no supported MP4 video encoder (libx264, libopenh264, or mpeg4) is available.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{AnimationDecoder, Rgba, RgbaImage};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    fn fixture_images(dir: &Path) -> (ImageStore, Vec<ImageFile>, Vec<Vec<u8>>) {
        let image_store = ImageStore::new(dir.join("images"));
        let p1 = dir.join("slide1.png");
        let p2 = dir.join("slide2.png");
        RgbaImage::from_pixel(320, 180, Rgba([220, 60, 50, 255]))
            .save(&p1)
            .unwrap();
        RgbaImage::from_pixel(320, 180, Rgba([40, 140, 220, 255]))
            .save(&p2)
            .unwrap();
        let originals = vec![fs::read(&p1).unwrap(), fs::read(&p2).unwrap()];
        let f1 = image_store.import(&p1).unwrap();
        let f2 = image_store.import(&p2).unwrap();
        (image_store, vec![f1, f2], originals)
    }

    #[test]
    fn validates_spec_bounds_and_references() {
        let valid: MotionSpec = serde_json::from_value(json!({
            "width": 640,
            "height": 360,
            "fps": 24,
            "format": "mp4",
            "scenes": [
                { "duration_ms": 2500, "image": "img-1", "title": "Opening" },
                { "duration_ms": 2500, "image": "img-2", "transition": "fade", "transition_ms": 500 }
            ],
            "overlays": [
                { "text": "Title", "start_ms": 0, "end_ms": 5000 }
            ]
        }))
        .unwrap();
        let checked = valid.validate(2).unwrap();
        assert_eq!(checked.total_duration_ms, 5000);
        assert_eq!(checked.total_frames, 120);

        // Odd dimensions rejected
        let odd: MotionSpec = serde_json::from_value(json!({
            "width": 641,
            "height": 360,
            "scenes": [{ "duration_ms": 1000 }]
        }))
        .unwrap();
        assert!(odd.validate(0).is_err());

        // Unknown asset ID rejected
        let missing_asset: MotionSpec = serde_json::from_value(json!({
            "width": 320,
            "height": 180,
            "scenes": [{ "duration_ms": 1000, "image": "img-3" }]
        }))
        .unwrap();
        assert!(missing_asset.validate(2).is_err());

        // Path injection in image ID rejected
        let path_asset: MotionSpec = serde_json::from_value(json!({
            "width": 320,
            "height": 180,
            "scenes": [{ "duration_ms": 1000, "image": "/etc/passwd" }]
        }))
        .unwrap();
        assert!(path_asset.validate(2).is_err());

        // Overlay outside clip duration rejected
        let bad_overlay: MotionSpec = serde_json::from_value(json!({
            "width": 320,
            "height": 180,
            "scenes": [{ "duration_ms": 1000 }],
            "overlays": [{ "text": "Late", "start_ms": 500, "end_ms": 1500 }]
        }))
        .unwrap();
        assert!(bad_overlay.validate(0).is_err());

        // Missing FFmpeg reports clear guidance
        let err = detect_ffmpeg("nonexistent-ffmpeg-binary-loccle-test").unwrap_err();
        assert!(err.contains("FFmpeg"));
    }

    #[test]
    fn two_images_and_title_produce_playable_five_second_mp4_and_gif() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let (image_store, images, originals) = fixture_images(root);
        let motion_store = Store(root.join("motion"));
        let job = Job {
            store: motion_store.clone(),
            image_store,
            images,
        };

        let mp4_spec: MotionSpec = serde_json::from_value(json!({
            "width": 640,
            "height": 360,
            "fps": 24,
            "format": "mp4",
            "scenes": [
                {
                    "duration_ms": 2500,
                    "image": "img-1",
                    "fit": "cover",
                    "title": "Summer Collection",
                    "subtitle": "2026 Preview",
                    "text_position": "bottom",
                    "motion": "zoom_in"
                },
                {
                    "duration_ms": 2500,
                    "image": "img-2",
                    "fit": "cover",
                    "transition": "fade",
                    "transition_ms": 500,
                    "motion": "zoom_out"
                }
            ]
        }))
        .unwrap();

        let cancel = CancellationToken::new();
        let pending = job.render(mp4_spec, &cancel, &|_| {}).unwrap();
        let clip = pending.keep(&motion_store).unwrap();
        assert_eq!(
            (clip.width, clip.height, clip.duration_ms),
            (640, 360, 5000)
        );
        assert_eq!(clip.format, VideoFormat::Mp4);
        assert!(motion_store.video_path(&clip).is_file());
        assert!(motion_store.poster_path(&clip).is_file());
        assert!(motion_store.preview_path(&clip).is_file());

        // Source images untouched
        assert_eq!(fs::read(root.join("slide1.png")).unwrap(), originals[0]);
        assert_eq!(fs::read(root.join("slide2.png")).unwrap(), originals[1]);

        // No leftover staging directories
        let entries: Vec<_> = fs::read_dir(&motion_store.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!entries.iter().any(|name| name.starts_with("staging-")));

        // Verify poster decodes cleanly and contains both slide and rendered title text pixels
        let poster = image::open(motion_store.poster_path(&clip))
            .unwrap()
            .into_rgba8();
        assert_eq!(poster.dimensions(), (640, 360));
        // Top-left corner reflects red slide 1 (allowing slight zoom/resampling variance)
        let top_left = poster.get_pixel(10, 10).0;
        assert!(top_left[0] > 180 && top_left[1] < 90 && top_left[2] < 90);
        // Bottom region contains bright white rendered text pixels inside the title banner
        let bright_text_pixels = poster
            .enumerate_pixels()
            .filter(|(_, y, p)| *y > 220 && p.0[0] > 230 && p.0[1] > 230 && p.0[2] > 230)
            .count();
        assert!(
            bright_text_pixels > 50,
            "Expected visible white title glyphs in poster (found {bright_text_pixels})"
        );
        // Preview GIF decodes to multiple animated frames
        let preview_frames = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(
            fs::File::open(motion_store.preview_path(&clip)).unwrap(),
        ))
        .unwrap()
        .into_frames()
        .collect_frames()
        .unwrap();
        assert!(preview_frames.len() >= 10);

        // Verify export rules for chat and project
        let chat_export = root.join("clip.mp4");
        let project_export = project.join("clip.mp4");
        motion_store.export(&clip, &chat_export, None).unwrap();
        motion_store
            .export(&clip, &project_export, Some(&project))
            .unwrap();
        assert!(motion_store.export(&clip, &chat_export, None).is_err());
        assert!(
            motion_store
                .export(&clip, &root.join("outside.mp4"), Some(&project))
                .is_err()
        );
        assert!(
            motion_store
                .export(&clip, &root.join("wrong.gif"), None)
                .is_err()
        );

        // Also test animated GIF with slide_left and timed overlay
        let gif_spec: MotionSpec = serde_json::from_value(json!({
            "width": 320,
            "height": 180,
            "fps": 10,
            "format": "gif",
            "scenes": [
                { "duration_ms": 1000, "image": "img-1", "fit": "contain" },
                { "duration_ms": 1000, "image": "img-2", "fit": "cover", "transition": "slide_left", "transition_ms": 400 }
            ],
            "overlays": [
                { "text": "Two Slides", "start_ms": 100, "end_ms": 1900, "position": "top" }
            ]
        }))
        .unwrap();
        let gif_clip = job
            .render(gif_spec, &cancel, &|_| {})
            .unwrap()
            .keep(&motion_store)
            .unwrap();
        assert_eq!(gif_clip.format, VideoFormat::Gif);
        assert_eq!(
            motion_store.preview_path(&gif_clip),
            motion_store.video_path(&gif_clip)
        );
        let gif_export = root.join("anim.gif");
        motion_store.export(&gif_clip, &gif_export, None).unwrap();
        assert!(gif_export.is_file());
    }

    #[test]
    fn stop_cancels_render_and_removes_partial_files() {
        let dir = tempfile::tempdir().unwrap();
        let (image_store, images, _) = fixture_images(dir.path());
        let motion_store = Store(dir.path().join("motion"));
        let job = Job {
            store: motion_store.clone(),
            image_store,
            images,
        };

        let spec: MotionSpec = serde_json::from_value(json!({
            "width": 640,
            "height": 360,
            "fps": 30,
            "format": "mp4",
            "scenes": [
                { "duration_ms": 5000, "image": "img-1", "motion": "zoom_in", "title": "Long Clip" },
                { "duration_ms": 5000, "image": "img-2", "motion": "zoom_out", "transition": "fade", "transition_ms": 500 }
            ]
        }))
        .unwrap();

        let cancel = CancellationToken::new();
        let triggered = Arc::new(AtomicBool::new(false));
        let cancel_clone = cancel.clone();
        let triggered_clone = triggered.clone();

        let err = job
            .render(spec, &cancel, &move |stage| {
                if stage.contains("Rendering") && !triggered_clone.swap(true, Ordering::SeqCst) {
                    cancel_clone.cancel();
                }
            })
            .unwrap_err();
        assert!(err.to_string().contains("stopped"));
        assert!(triggered.load(Ordering::SeqCst));
        assert_eq!(fs::read_dir(&motion_store.0).unwrap().count(), 0);
    }

    #[test]
    #[ignore = "Sends a synthetic motion prompt to the configured chat provider"]
    fn configured_motion_skill_smoke() {
        use crate::{
            provider::Provider,
            runtime::{RunTools, Update, start},
        };
        let provider = Provider::load();
        assert!(provider.profile().is_some(), "Set provider configuration");
        let dir = tempfile::tempdir().unwrap();
        let (image_store, images, _) = fixture_images(dir.path());
        let motion_store = Store(dir.path().join("motion"));
        let job = Job {
            store: motion_store.clone(),
            image_store,
            images,
        };
        let (_stop, updates) = start(
            provider,
            vec![],
            "Use render_motion to create a 5-second 640x360 MP4 clip combining img-1 and img-2 with a fade transition and the title 'Product Showcase'.".into(),
            RunTools::Motion(job),
        )
        .unwrap();
        let mut rendered = false;
        loop {
            match updates.recv_blocking().unwrap() {
                Update::Motion(pending) => {
                    let clip = pending.keep(&motion_store).unwrap();
                    assert_eq!((clip.width, clip.height), (640, 360));
                    assert_eq!(clip.duration_ms, 5000);
                    assert!(motion_store.video_path(&clip).is_file());
                    rendered = true;
                }
                Update::Text(_) | Update::Progress(_) => {}
                Update::Done(_) => break,
                other => panic!("Unexpected motion update: {other:?}"),
            }
        }
        assert!(rendered, "Provider did not call render_motion");
    }
}
