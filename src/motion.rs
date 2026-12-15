mod render;

use std::{
    fs,
    path::{Path, PathBuf},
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
const MAX_HEIGHT: u32 = 1920;
const MAX_PIXELS: u64 = 1920 * 1080;
const MIN_FPS: u32 = 1;
const MAX_FPS: u32 = 30;
const MIN_SCENE_MS: u32 = 200;
const MAX_SCENE_MS: u32 = 30_000;
const MIN_TOTAL_MS: u32 = 500;
const MAX_TOTAL_MS: u32 = 60_000;
const MAX_SCENES: usize = 12;
const MAX_OVERLAYS: usize = 16;
const MAX_BULLETS: usize = 5;
const MAX_SHAPES: usize = 16;
const MAX_SVG_BYTES: usize = 16 * 1024;
const MAX_SVG_NODES: usize = 256;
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

    pub fn delete(&self, clip: &MotionClip) -> std::io::Result<()> {
        let mut first_error: Option<std::io::Error> = None;
        let paths = [
            self.video_path(clip),
            self.poster_path(clip),
            self.preview_path(clip),
        ];
        for path in paths {
            if let Err(err) = fs::remove_file(&path)
                && err.kind() != std::io::ErrorKind::NotFound
                && first_error.is_none()
            {
                first_error = Some(err);
            }
        }
        if let Some(err) = first_error {
            return Err(err);
        }
        Ok(())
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
    ScaleThrough,
    Wipe,
}

impl Transition {
    fn label(self) -> &'static str {
        match self {
            Self::None => "cut",
            Self::Fade => "fade",
            Self::SlideLeft => "slide left",
            Self::SlideUp => "slide up",
            Self::ScaleThrough => "scale through",
            Self::Wipe => "wipe",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotionTheme {
    #[default]
    DarkTech,
    WarmEditorial,
    WarmPremium,
    CleanLight,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ThemePalette {
    pub bg: [u8; 4],
    pub bg_end: [u8; 4],
    pub surface: [u8; 4],
    pub surface_border: [u8; 4],
    pub hero: [u8; 4],
    pub accent: [u8; 4],
    pub text: [u8; 4],
    pub muted: [u8; 4],
    pub dark: bool,
}

impl MotionTheme {
    pub(super) fn palette(self) -> ThemePalette {
        match self {
            Self::DarkTech => ThemePalette {
                bg: [10, 10, 15, 255],
                bg_end: [17, 19, 38, 255],
                surface: [22, 25, 42, 218],
                surface_border: [255, 255, 255, 28],
                hero: [124, 58, 237, 255],
                accent: [34, 211, 238, 255],
                text: [244, 244, 245, 255],
                muted: [161, 161, 170, 255],
                dark: true,
            },
            Self::WarmEditorial => ThemePalette {
                bg: [250, 247, 242, 255],
                bg_end: [241, 234, 224, 255],
                surface: [255, 255, 255, 228],
                surface_border: [31, 30, 27, 26],
                hero: [217, 119, 87, 255],
                accent: [180, 83, 9, 255],
                text: [31, 30, 27, 255],
                muted: [87, 83, 78, 255],
                dark: false,
            },
            Self::WarmPremium => ThemePalette {
                bg: [26, 18, 11, 255],
                bg_end: [43, 29, 18, 255],
                surface: [44, 31, 20, 220],
                surface_border: [244, 233, 218, 30],
                hero: [232, 163, 61, 255],
                accent: [244, 233, 218, 255],
                text: [244, 233, 218, 255],
                muted: [199, 184, 165, 255],
                dark: true,
            },
            Self::CleanLight => ThemePalette {
                bg: [247, 245, 242, 255],
                bg_end: [236, 233, 228, 255],
                surface: [255, 255, 255, 232],
                surface_border: [26, 26, 26, 24],
                hero: [37, 99, 235, 255],
                accent: [14, 165, 233, 255],
                text: [26, 26, 26, 255],
                muted: [82, 82, 91, 255],
                dark: false,
            },
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CounterSpec {
    #[serde(default)]
    pub from: f64,
    pub to: f64,
    pub prefix: Option<String>,
    pub suffix: Option<String>,
    #[serde(default)]
    pub decimals: u8,
    pub label: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraMotion {
    #[default]
    None,
    ZoomIn,
    ZoomOut,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAnimation {
    #[default]
    SlideUp,
    SlideLeft,
    Pop,
    Typewriter,
    WordReveal,
    Fade,
    None,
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
    pub theme: Option<MotionTheme>,
    pub background: Option<String>,
    pub accent_color: Option<String>,
    pub show_progress_bar: Option<bool>,
    pub film_look: Option<bool>,
    pub scenes: Vec<Scene>,
    #[serde(default)]
    pub overlays: Vec<TextOverlay>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKind {
    #[default]
    Circle,
    Ring,
    Rect,
    RoundedRect,
    Line,
    Arrow,
    Bar,
    Spark,
    Svg,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeLoop {
    #[default]
    None,
    Float,
    Pulse,
    Spin,
    Orbit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeLayer {
    #[default]
    BehindText,
    AboveText,
}

fn default_half() -> f32 {
    0.5
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShapeSpec {
    pub kind: ShapeKind,
    #[serde(default = "default_half")]
    pub x: f32,
    #[serde(default = "default_half")]
    pub y: f32,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub color: Option<String>,
    pub stroke_color: Option<String>,
    pub stroke_width: Option<f32>,
    pub opacity: Option<f32>,
    #[serde(default)]
    pub rotation: f32,
    pub svg: Option<String>,
    #[serde(default)]
    pub layer: ShapeLayer,
    #[serde(default)]
    pub delay_ms: u32,
    pub duration_ms: Option<u32>,
    pub from_x: Option<f32>,
    pub from_y: Option<f32>,
    pub from_scale: Option<f32>,
    pub to_scale: Option<f32>,
    pub from_rotation: Option<f32>,
    #[serde(default)]
    pub loop_motion: ShapeLoop,
    #[serde(default)]
    pub glow: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    pub duration_ms: u32,
    pub image: Option<String>,
    #[serde(default)]
    pub fit: ImageFit,
    pub background: Option<String>,
    pub background_end: Option<String>,
    pub accent_color: Option<String>,
    pub kicker: Option<String>,
    pub title: Option<String>,
    pub highlight: Option<String>,
    pub subtitle: Option<String>,
    #[serde(default)]
    pub bullets: Vec<String>,
    pub counter: Option<CounterSpec>,
    #[serde(default)]
    pub shapes: Vec<ShapeSpec>,
    pub text_position: Option<TextPosition>,
    pub text_color: Option<String>,
    #[serde(default)]
    pub text_animation: TextAnimation,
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
    #[serde(default)]
    pub animation: TextAnimation,
}

pub(super) struct ValidatedSpec {
    pub spec: MotionSpec,
    pub fps: u32,
    pub total_duration_ms: u32,
    pub total_frames: u32,
    pub palette: ThemePalette,
    pub default_bg: [u8; 4],
    pub default_accent: Option<[u8; 4]>,
    pub show_progress_bar: bool,
    pub film_look: bool,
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
        let validated = spec.validate(self.images.len())?;
        render::render_to_staging(render::RenderContext {
            store: &self.store,
            image_store: &self.image_store,
            images: &self.images,
            spec: validated,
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

        let counter_schema = json!({
            "type": "object",
            "required": ["to"],
            "additionalProperties": false,
            "description": "Optional animated numeric KPI counter (omit when no metric is shown)",
            "properties": {
                "from": { "type": "number" },
                "to": { "type": "number" },
                "prefix": { "type": "string" },
                "suffix": { "type": "string" },
                "decimals": { "type": "integer", "minimum": 0, "maximum": 3 },
                "label": { "type": "string" }
            }
        });
        let shape_schema = json!({
            "type": "object",
            "required": ["kind"],
            "additionalProperties": false,
            "description": "Animated vector primitive or inline SVG object with normalized 0.0–1.0 canvas coordinates",
            "properties": {
                "kind": { "type": "string", "enum": ["circle", "ring", "rect", "rounded_rect", "line", "arrow", "bar", "spark", "svg"] },
                "x": { "type": "number", "minimum": -0.5, "maximum": 1.5, "description": "Target normalized center X (0.0 left, 0.5 center, 1.0 right)" },
                "y": { "type": "number", "minimum": -0.5, "maximum": 1.5, "description": "Target normalized center Y (0.0 top, 0.5 center, 1.0 bottom)" },
                "width": { "type": "number", "minimum": 0.01, "maximum": 1.5, "description": "Normalized width relative to canvas width" },
                "height": { "type": "number", "minimum": 0.01, "maximum": 1.5, "description": "Normalized height relative to canvas height" },
                "color": { "type": "string", "description": "Optional fill color in #RRGGBB (defaults to scene hero color)" },
                "stroke_color": { "type": "string", "description": "Optional outline/stroke color in #RRGGBB" },
                "stroke_width": { "type": "number", "minimum": 0.5, "maximum": 32.0 },
                "opacity": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                "rotation": { "type": "number", "minimum": -3600.0, "maximum": 3600.0, "description": "Target rotation in degrees" },
                "svg": { "type": "string", "description": "Inline <svg viewBox='...'>...</svg> markup when kind is 'svg' (no external URLs/images/scripts)" },
                "layer": { "type": "string", "enum": ["behind_text", "above_text"], "description": "Draw order relative to scene text (default: behind_text)" },
                "delay_ms": { "type": "integer", "minimum": 0, "maximum": MAX_SCENE_MS },
                "duration_ms": { "type": "integer", "minimum": 50, "maximum": MAX_SCENE_MS },
                "from_x": { "type": "number", "minimum": -0.5, "maximum": 1.5 },
                "from_y": { "type": "number", "minimum": -0.5, "maximum": 1.5 },
                "from_scale": { "type": "number", "minimum": 0.05, "maximum": 3.0 },
                "to_scale": { "type": "number", "minimum": 0.05, "maximum": 3.0 },
                "from_rotation": { "type": "number", "minimum": -3600.0, "maximum": 3600.0 },
                "loop_motion": { "type": "string", "enum": ["none", "float", "pulse", "spin", "orbit"], "description": "Continuous ambient motion while visible" },
                "glow": { "type": "boolean", "description": "Render a soft hero glow behind this object" }
            }
        });
        let scene_schema = json!({
            "type": "object",
            "required": ["duration_ms"],
            "additionalProperties": false,
            "properties": {
                "duration_ms": { "type": "integer", "minimum": MIN_SCENE_MS, "maximum": MAX_SCENE_MS },
                "image": { "type": "string", "description": "Optional host-provided asset ID such as img-1. Omit or leave empty for text-only scenes." },
                "fit": { "type": "string", "enum": ["contain", "cover"] },
                "background": { "type": "string", "description": "Optional scene background primary color in #RRGGBB" },
                "background_end": { "type": "string", "description": "Optional secondary gradient color in #RRGGBB for rich animated backgrounds" },
                "accent_color": { "type": "string", "description": "Optional per-scene hero/accent color in #RRGGBB" },
                "kicker": { "type": "string", "description": "Short uppercase eyebrow/badge pill above the title (e.g. 'STEP 01', 'KEY FACT')" },
                "title": { "type": "string" },
                "highlight": { "type": "string", "description": "Single hero keyword or short phrase inside title to emphasize with an animated glowing hero pill" },
                "subtitle": { "type": "string" },
                "bullets": {
                    "type": "array",
                    "maxItems": MAX_BULLETS,
                    "items": { "type": "string" },
                    "description": "Up to 5 concise points rendered as staggered spring-animated cards"
                },
                "counter": counter_schema,
                "shapes": {
                    "type": "array",
                    "maxItems": MAX_SHAPES,
                    "items": shape_schema,
                    "description": "Up to 16 animated vector primitives or inline SVG objects (icons, diagrams, bars, rings, sparks, arrows)"
                },
                "text_position": { "type": "string", "enum": ["top", "center", "bottom"] },
                "text_color": { "type": "string", "description": "Optional text color override in #RRGGBB" },
                "text_animation": { "type": "string", "enum": ["slide_up", "slide_left", "pop", "typewriter", "word_reveal", "fade", "none"], "description": "Kinetic animation style for title (default: slide_up)" },
                "transition": { "type": "string", "enum": ["none", "fade", "slide_left", "slide_up", "scale_through", "wipe"] },
                "transition_ms": { "type": "integer", "minimum": 0, "maximum": 2000 },
                "motion": { "type": "string", "enum": ["none", "zoom_in", "zoom_out"] }
            }
        });
        let overlay_schema = json!({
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
                "fade_ms": { "type": "integer", "minimum": 0, "maximum": 2000 },
                "animation": { "type": "string", "enum": ["slide_up", "slide_left", "pop", "typewriter", "word_reveal", "fade", "none"], "description": "Overlay entrance animation style (default: slide_up)" }
            }
        });
        let schema = json!({
            "type": "object",
            "required": ["scenes"],
            "additionalProperties": false,
            "properties": {
                "width": { "type": "integer", "minimum": MIN_DIMENSION, "maximum": MAX_WIDTH },
                "height": { "type": "integer", "minimum": MIN_DIMENSION, "maximum": MAX_HEIGHT },
                "fps": { "type": "integer", "minimum": MIN_FPS, "maximum": MAX_FPS },
                "format": { "type": "string", "enum": ["mp4", "gif"] },
                "theme": { "type": "string", "enum": ["dark_tech", "warm_editorial", "warm_premium", "clean_light"], "description": "Cohesive 60/30/10 visual theme preset (base, surface, hero color, secondary accent, and text colors)" },
                "background": { "type": "string", "description": "Optional global background override in #RRGGBB" },
                "accent_color": { "type": "string", "description": "Optional global hero/accent color override in #RRGGBB" },
                "show_progress_bar": { "type": "boolean", "description": "Show a thin animated timeline progress bar along the bottom edge (defaults to true for text-only videos)" },
                "film_look": { "type": "boolean", "description": "Apply 5-layer finishing stack (subtle color grade, procedural film grain, and vignette; defaults to true for text-only videos)" },
                "scenes": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_SCENES,
                    "items": scene_schema
                },
                "overlays": {
                    "type": "array",
                    "maxItems": MAX_OVERLAYS,
                    "items": overlay_schema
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
    pub(super) fn validate(mut self, image_count: usize) -> Result<ValidatedSpec, BoxError> {
        if self.width < MIN_DIMENSION
            || self.width > MAX_WIDTH
            || self.height < MIN_DIMENSION
            || self.height > MAX_HEIGHT
            || u64::from(self.width) * u64::from(self.height) > MAX_PIXELS
        {
            return Err(format!(
                "Use dimensions between {MIN_DIMENSION}×{MIN_DIMENSION} and 1920×1080 (or vertical up to 1080×1920)."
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

        let palette = self.theme.unwrap_or_default().palette();
        self.background = normalize_optional_string(self.background);
        self.accent_color = normalize_optional_string(self.accent_color);
        let default_bg = self
            .background
            .as_deref()
            .map(parse_color)
            .transpose()?
            .unwrap_or(palette.bg);
        let default_accent = self
            .accent_color
            .as_deref()
            .map(parse_color)
            .transpose()?;

        let mut total_duration_ms = 0u32;
        for scene in &mut self.scenes {
            if !(MIN_SCENE_MS..=MAX_SCENE_MS).contains(&scene.duration_ms) {
                return Err(format!(
                    "Each scene duration must be between {MIN_SCENE_MS} ms and {MAX_SCENE_MS} ms."
                )
                .into());
            }
            total_duration_ms = total_duration_ms.saturating_add(scene.duration_ms);

            scene.image = normalize_optional_string(scene.image.take());
            scene.background = normalize_optional_string(scene.background.take());
            scene.background_end = normalize_optional_string(scene.background_end.take());
            scene.accent_color = normalize_optional_string(scene.accent_color.take());
            scene.kicker = normalize_optional_string(scene.kicker.take());
            scene.title = normalize_optional_string(scene.title.take());
            scene.highlight = normalize_optional_string(scene.highlight.take());
            scene.subtitle = normalize_optional_string(scene.subtitle.take());
            scene.text_color = normalize_optional_string(scene.text_color.take());
            scene.bullets = scene
                .bullets
                .drain(..)
                .filter_map(|item| {
                    let trimmed = item.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_owned())
                })
                .collect();
            if scene.bullets.len() > MAX_BULLETS {
                return Err(format!("Provide at most {MAX_BULLETS} bullets per scene.").into());
            }

            if let Some(counter) = scene.counter.as_mut() {
                counter.prefix = normalize_optional_string(counter.prefix.take());
                counter.suffix = normalize_optional_string(counter.suffix.take());
                counter.label = normalize_optional_string(counter.label.take());
                if !counter.from.is_finite() || !counter.to.is_finite() {
                    return Err("Counter values must be finite numbers.".into());
                }
                if counter.decimals > 3 {
                    return Err("Counter decimals cannot exceed 3.".into());
                }
                if let Some(prefix) = counter.prefix.as_deref() {
                    validate_text(prefix)?;
                }
                if let Some(suffix) = counter.suffix.as_deref() {
                    validate_text(suffix)?;
                }
                if let Some(label) = counter.label.as_deref() {
                    validate_text(label)?;
                }
                if counter.from == 0.0
                    && counter.to == 0.0
                    && counter.prefix.is_none()
                    && counter.suffix.is_none()
                    && counter.label.is_none()
                {
                    scene.counter = None;
                }
            }

            if let Some(asset_id) = scene.image.as_deref() {
                let Some(idx) = parse_asset_id(asset_id) else {
                    return Err(format!(
                        "Invalid image asset ID '{asset_id}'. Omit 'image' (or leave it empty) for text-only scenes, or use an attached asset ID such as 'img-1'."
                    )
                    .into());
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
            if let Some(bg_end) = scene.background_end.as_deref() {
                parse_color(bg_end)?;
            }
            if let Some(accent) = scene.accent_color.as_deref() {
                parse_color(accent)?;
            }
            if let Some(color) = scene.text_color.as_deref() {
                parse_color(color)?;
            }
            if let Some(kicker) = scene.kicker.as_deref() {
                validate_text(kicker)?;
            }
            if let Some(title) = scene.title.as_deref() {
                validate_text(title)?;
            }
            if let Some(highlight) = scene.highlight.as_deref() {
                validate_text(highlight)?;
            }
            if let Some(subtitle) = scene.subtitle.as_deref() {
                validate_text(subtitle)?;
            }
            for bullet in &scene.bullets {
                validate_text(bullet)?;
            }
            if scene.shapes.len() > MAX_SHAPES {
                return Err(format!("Provide at most {MAX_SHAPES} shapes per scene.").into());
            }
            for shape in &mut scene.shapes {
                validate_shape(shape, scene.duration_ms)?;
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

        for overlay in &mut self.overlays {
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
            overlay.color = normalize_optional_string(overlay.color.take());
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

        let has_text_only_scene = self.scenes.iter().any(|scene| scene.image.is_none());
        let show_progress_bar = self.show_progress_bar.unwrap_or(has_text_only_scene);
        let film_look = self.film_look.unwrap_or(has_text_only_scene);

        Ok(ValidatedSpec {
            spec: self,
            fps,
            total_duration_ms,
            total_frames,
            palette,
            default_bg,
            default_accent,
            show_progress_bar,
            film_look,
        })
    }
}

fn normalize_optional_string(value: Option<String>) -> Option<String> {
    value.and_then(|s| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    })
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

fn validate_shape(shape: &mut ShapeSpec, scene_duration_ms: u32) -> Result<(), BoxError> {
    let check_coord = |v: f32, name: &str| -> Result<(), BoxError> {
        if !v.is_finite() || !(-0.5..=1.5).contains(&v) {
            return Err(format!("Shape '{name}' must be between -0.5 and 1.5.").into());
        }
        Ok(())
    };
    check_coord(shape.x, "x")?;
    check_coord(shape.y, "y")?;
    if let Some(fx) = shape.from_x {
        check_coord(fx, "from_x")?;
    }
    if let Some(fy) = shape.from_y {
        check_coord(fy, "from_y")?;
    }
    if let Some(w) = shape.width
        && (!w.is_finite() || !(0.01..=1.5).contains(&w))
    {
        return Err("Shape width must be between 0.01 and 1.5.".into());
    }
    if let Some(h) = shape.height
        && (!h.is_finite() || !(0.01..=1.5).contains(&h))
    {
        return Err("Shape height must be between 0.01 and 1.5.".into());
    }
    if let Some(sw) = shape.stroke_width
        && (!sw.is_finite() || !(0.5..=32.0).contains(&sw))
    {
        return Err("Shape stroke_width must be between 0.5 and 32.0.".into());
    }
    if let Some(op) = shape.opacity
        && (!op.is_finite() || !(0.0..=1.0).contains(&op))
    {
        return Err("Shape opacity must be between 0.0 and 1.0.".into());
    }
    if !shape.rotation.is_finite() || !(-3600.0..=3600.0).contains(&shape.rotation) {
        return Err("Shape rotation must be between -3600 and 3600 degrees.".into());
    }
    if let Some(fr) = shape.from_rotation
        && (!fr.is_finite() || !(-3600.0..=3600.0).contains(&fr))
    {
        return Err("Shape from_rotation must be between -3600 and 3600 degrees.".into());
    }
    if let Some(fs) = shape.from_scale
        && (!fs.is_finite() || !(0.05..=3.0).contains(&fs))
    {
        return Err("Shape from_scale must be between 0.05 and 3.0.".into());
    }
    if let Some(ts) = shape.to_scale
        && (!ts.is_finite() || !(0.05..=3.0).contains(&ts))
    {
        return Err("Shape to_scale must be between 0.05 and 3.0.".into());
    }
    if shape.delay_ms > scene_duration_ms {
        shape.delay_ms = scene_duration_ms;
    }
    if let Some(d) = shape.duration_ms
        && !(50..=MAX_SCENE_MS).contains(&d)
    {
        return Err(format!("Shape duration_ms must be between 50 and {MAX_SCENE_MS}.").into());
    }

    shape.color = normalize_optional_string(shape.color.take());
    shape.stroke_color = normalize_optional_string(shape.stroke_color.take());
    shape.svg = normalize_optional_string(shape.svg.take());
    if let Some(color) = shape.color.as_deref() {
        parse_color(color)?;
    }
    if let Some(stroke) = shape.stroke_color.as_deref() {
        parse_color(stroke)?;
    }

    if shape.kind == ShapeKind::Svg {
        let Some(svg) = shape.svg.as_deref() else {
            return Err("SVG shape requires non-empty 'svg' markup.".into());
        };
        validate_svg_markup(svg)?;
    } else {
        shape.svg = None;
    }
    Ok(())
}

fn validate_svg_markup(svg: &str) -> Result<(), BoxError> {
    if svg.len() > MAX_SVG_BYTES {
        return Err(format!("Inline SVG cannot exceed {MAX_SVG_BYTES} bytes.").into());
    }
    if svg
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err("Inline SVG cannot contain control characters.".into());
    }
    let doc = roxmltree::Document::parse(svg)
        .map_err(|err| format!("Invalid inline SVG markup: {err}"))?;
    let root = doc.root_element();
    if !root.tag_name().name().eq_ignore_ascii_case("svg") {
        return Err("Inline SVG root element must be <svg>.".into());
    }
    let mut node_count = 0usize;
    for node in doc.descendants() {
        node_count += 1;
        if node_count > MAX_SVG_NODES {
            return Err(format!("Inline SVG exceeds {MAX_SVG_NODES} XML nodes.").into());
        }
        if !node.is_element() {
            continue;
        }
        let tag = node.tag_name().name().to_ascii_lowercase();
        if matches!(
            tag.as_str(),
            "script"
                | "foreignobject"
                | "image"
                | "feimage"
                | "iframe"
                | "object"
                | "embed"
                | "audio"
                | "video"
        ) {
            return Err(format!("Inline SVG element <{tag}> is not allowed.").into());
        }
        for attr in node.attributes() {
            let name = attr.name().to_ascii_lowercase();
            if name.starts_with("on") {
                return Err(format!("Inline SVG attribute '{name}' is not allowed.").into());
            }
            let val = attr.value().to_ascii_lowercase();
            if val.contains("http://")
                || val.contains("https://")
                || val.contains("file://")
                || val.contains("data:")
                || val.contains("javascript:")
            {
                return Err("Inline SVG cannot reference external URLs or scripts.".into());
            }
        }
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

        // Empty optional string fields normalize to None for text-only scenes
        let empty_optionals: MotionSpec = serde_json::from_value(json!({
            "width": 320,
            "height": 180,
            "background": "   ",
            "scenes": [{
                "duration_ms": 1000,
                "image": "",
                "background": "",
                "title": "Text Only",
                "subtitle": "   ",
                "text_color": ""
            }],
            "overlays": [{
                "text": "Caption",
                "start_ms": 0,
                "end_ms": 1000,
                "color": " "
            }]
        }))
        .unwrap();
        let checked_empty = empty_optionals.validate(0).unwrap();
        assert_eq!(checked_empty.spec.background, None);
        assert_eq!(checked_empty.spec.scenes[0].image, None);
        assert_eq!(checked_empty.spec.scenes[0].background, None);
        assert_eq!(checked_empty.spec.scenes[0].title.as_deref(), Some("Text Only"));
        assert_eq!(checked_empty.spec.scenes[0].subtitle, None);
        assert_eq!(checked_empty.spec.scenes[0].text_color, None);
        assert_eq!(checked_empty.spec.overlays[0].color, None);
    }

    #[test]
    fn text_only_scenes_with_empty_image_string_render_mp4() {
        let dir = tempfile::tempdir().unwrap();
        let motion_store = Store(dir.path().join("motion"));
        let job = Job {
            store: motion_store.clone(),
            image_store: ImageStore::new(dir.path().join("images")),
            images: vec![],
        };
        let spec: MotionSpec = serde_json::from_value(json!({
            "width": 320,
            "height": 180,
            "fps": 12,
            "format": "mp4",
            "background": "#101827",
            "scenes": [
                {
                    "duration_ms": 1000,
                    "image": "",
                    "background": "#101827",
                    "title": "Apa itu ransomware?",
                    "subtitle": "Kenali ancamannya.",
                    "text_position": "center",
                    "text_color": "#F8FAFC",
                    "transition": "fade",
                    "transition_ms": 300
                },
                {
                    "duration_ms": 1000,
                    "image": "   ",
                    "background": "#312052",
                    "title": "Lindungi datamu",
                    "transition": "slide_left",
                    "transition_ms": 300
                }
            ]
        }))
        .unwrap();

        let cancel = CancellationToken::new();
        let clip = job
            .render(spec, &cancel, &|_| {})
            .unwrap()
            .keep(&motion_store)
            .unwrap();
        assert_eq!(clip.duration_ms, 2000);
        assert!(clip.scenes.iter().all(|s| s.image.is_none()));
        assert!(motion_store.video_path(&clip).is_file());
        assert!(motion_store.poster_path(&clip).is_file());
        assert!(motion_store.preview_path(&clip).is_file());
    }

    #[test]
    fn kinetic_text_animations_produce_distinct_animated_frames() {
        let dir = tempfile::tempdir().unwrap();
        let motion_store = Store(dir.path().join("motion"));
        let job = Job {
            store: motion_store.clone(),
            image_store: ImageStore::new(dir.path().join("images")),
            images: vec![],
        };
        let spec: MotionSpec = serde_json::from_value(json!({
            "width": 320,
            "height": 180,
            "fps": 10,
            "format": "gif",
            "accent_color": "#38BDF8",
            "show_progress_bar": true,
            "scenes": [
                {
                    "duration_ms": 1200,
                    "background": "#0F172A",
                    "background_end": "#1E1B4B",
                    "title": "Apa itu ransomware?",
                    "subtitle": "Ancaman enkripsi data.",
                    "text_animation": "typewriter",
                    "motion": "zoom_in"
                },
                {
                    "duration_ms": 1200,
                    "background": "#1E1B4B",
                    "accent_color": "#F472B6",
                    "title": "Lindungi file penting",
                    "subtitle": "Backup rutin secara offline.",
                    "text_animation": "word_reveal",
                    "transition": "fade",
                    "transition_ms": 200
                },
                {
                    "duration_ms": 1000,
                    "background": "#134E4A",
                    "title": "Tetap waspada!",
                    "text_animation": "pop",
                    "transition": "slide_up",
                    "transition_ms": 200
                }
            ],
            "overlays": [
                {
                    "text": "Tips Keamanan",
                    "start_ms": 1200,
                    "end_ms": 3400,
                    "position": "top",
                    "animation": "slide_left"
                }
            ]
        }))
        .unwrap();

        let cancel = CancellationToken::new();
        let clip = job
            .render(spec, &cancel, &|_| {})
            .unwrap()
            .keep(&motion_store)
            .unwrap();
        assert_eq!(clip.duration_ms, 3400);

        let frames = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(
            fs::File::open(motion_store.video_path(&clip)).unwrap(),
        ))
        .unwrap()
        .into_frames()
        .collect_frames()
        .unwrap();
        assert_eq!(frames.len(), 34);

        // Verify frames inside scene 1 (typewriter) actively animate from early to mid scene.
        let early = frames[1].buffer().as_raw();
        let mid = frames[6].buffer().as_raw();
        let late = frames[10].buffer().as_raw();
        let diff_early_mid = early
            .as_chunks::<4>()
            .0
            .iter()
            .zip(mid.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        let diff_mid_late = mid
            .as_chunks::<4>()
            .0
            .iter()
            .zip(late.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            diff_early_mid > 200,
            "Expected visible kinetic animation during typewriter reveal (changed pixels: {diff_early_mid})"
        );
        assert!(
            diff_mid_late > 50,
            "Expected ongoing animation during scene progression (changed pixels: {diff_mid_late})"
        );
    }

    #[test]
    fn studio_components_theme_highlight_counter_bullets_and_transitions_render_mp4() {
        let dir = tempfile::tempdir().unwrap();
        let motion_store = Store(dir.path().join("motion"));
        let job = Job {
            store: motion_store.clone(),
            image_store: ImageStore::new(dir.path().join("images")),
            images: vec![],
        };

        // Validate vertical 9:16 portrait bounds and reject oversized square 1920x1920.
        let vertical_ok: MotionSpec = serde_json::from_value(json!({
            "width": 1080,
            "height": 1920,
            "scenes": [{ "duration_ms": 1000 }]
        }))
        .unwrap();
        assert!(vertical_ok.validate(0).is_ok());

        let too_many_pixels: MotionSpec = serde_json::from_value(json!({
            "width": 1920,
            "height": 1920,
            "scenes": [{ "duration_ms": 1000 }]
        }))
        .unwrap();
        assert!(too_many_pixels.validate(0).is_err());

        // Render studio-style 4-scene explainer exercising theme, kicker, highlight pill,
        // animated counter, staggered bullet cards, scale_through & wipe transitions, and 5-layer film look.
        let spec: MotionSpec = serde_json::from_value(json!({
            "width": 480,
            "height": 270,
            "fps": 12,
            "format": "mp4",
            "theme": "dark_tech",
            "film_look": true,
            "show_progress_bar": true,
            "scenes": [
                {
                    "duration_ms": 1200,
                    "kicker": "ANCAMAN SIBER",
                    "title": "Apa itu Ransomware?",
                    "highlight": "Ransomware",
                    "subtitle": "Malware yang menyandera file penting.",
                    "text_animation": "pop",
                    "motion": "zoom_in"
                },
                {
                    "duration_ms": 1200,
                    "kicker": "FAKTA KUNCI",
                    "title": "Serangan dimulai dari email",
                    "highlight": "email",
                    "counter": {
                        "from": 0,
                        "to": 94,
                        "suffix": "%",
                        "decimals": 0,
                        "label": "kasus berawal dari phishing"
                    },
                    "text_animation": "word_reveal",
                    "transition": "scale_through",
                    "transition_ms": 300
                },
                {
                    "duration_ms": 1400,
                    "kicker": "PERLINDUNGAN",
                    "title": "Tiga langkah wajib",
                    "highlight": "wajib",
                    "bullets": [
                        "Simpan backup offline rutin",
                        "Perbarui sistem & aplikasi",
                        "Verifikasi lampiran mencurigakan"
                    ],
                    "text_animation": "slide_up",
                    "transition": "wipe",
                    "transition_ms": 300
                },
                {
                    "duration_ms": 1000,
                    "kicker": "",
                    "title": "Lindungi datamu hari ini",
                    "highlight": "Lindungi",
                    "bullets": ["", "   "],
                    "counter": { "from": 0, "to": 0, "prefix": "", "suffix": "", "label": "" },
                    "text_animation": "slide_left",
                    "transition": "fade",
                    "transition_ms": 250
                }
            ]
        }))
        .unwrap();

        let cancel = CancellationToken::new();
        let clip = job
            .render(spec, &cancel, &|_| {})
            .unwrap()
            .keep(&motion_store)
            .unwrap();
        assert_eq!(clip.duration_ms, 4800);
        assert_eq!(clip.scenes.len(), 4);
        assert_eq!(clip.scenes[1].transition, "scale through");
        assert_eq!(clip.scenes[2].transition, "wipe");
        assert!(motion_store.video_path(&clip).is_file());
        assert!(motion_store.poster_path(&clip).is_file());
        assert!(motion_store.preview_path(&clip).is_file());
    }

    #[test]
    fn vector_shapes_and_sanitized_inline_svg_animate_and_reject_unsafe_markup() {
        // Unsafe inline SVGs are rejected at validation time.
        for bad_svg in [
            "<svg viewBox='0 0 64 64'><script>alert(1)</script></svg>",
            "<svg viewBox='0 0 64 64'><image href='https://example.com/a.png' width='10' height='10'/></svg>",
            "<svg viewBox='0 0 64 64'><rect onclick='evil()' width='10' height='10'/></svg>",
            "<svg viewBox='0 0 64 64'><a href='javascript:alert(1)'><rect width='10' height='10'/></a></svg>",
            "<not-svg/>",
            "",
        ] {
            let spec: MotionSpec = serde_json::from_value(json!({
                "width": 320,
                "height": 180,
                "scenes": [{
                    "duration_ms": 1000,
                    "shapes": [{ "kind": "svg", "svg": bad_svg }]
                }]
            }))
            .unwrap();
            assert!(spec.validate(0).is_err(), "Expected rejection for SVG: {bad_svg}");
        }

        // Render animated vector primitives + bespoke inline SVG padlock icon (shape-only + text scene).
        let dir = tempfile::tempdir().unwrap();
        let motion_store = Store(dir.path().join("motion"));
        let job = Job {
            store: motion_store.clone(),
            image_store: ImageStore::new(dir.path().join("images")),
            images: vec![],
        };
        let lock_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
            <rect x="14" y="28" width="36" height="26" rx="6" fill="#7C3AED"/>
            <path d="M22 28 V20 A10 10 0 0 1 42 20 V28" fill="none" stroke="#22D3EE" stroke-width="5" stroke-linecap="round"/>
            <circle cx="32" cy="41" r="4" fill="#F4F4F5"/>
        </svg>"##;

        let spec: MotionSpec = serde_json::from_value(json!({
            "width": 320,
            "height": 180,
            "fps": 10,
            "format": "gif",
            "theme": "dark_tech",
            "scenes": [
                {
                    "duration_ms": 1200,
                    "text_position": "bottom",
                    "title": "Data Terkunci",
                    "highlight": "Terkunci",
                    "shapes": [
                        {
                            "kind": "ring",
                            "x": 0.5,
                            "y": 0.32,
                            "width": 0.28,
                            "opacity": 0.25,
                            "loop_motion": "pulse"
                        },
                        {
                            "kind": "spark",
                            "x": 0.84,
                            "y": 0.24,
                            "width": 0.11,
                            "color": "#22D3EE",
                            "loop_motion": "spin"
                        },
                        {
                            "kind": "svg",
                            "x": 0.5,
                            "y": 0.32,
                            "width": 0.20,
                            "height": 0.34,
                            "svg": lock_svg,
                            "from_y": 0.15,
                            "from_scale": 0.5,
                            "to_scale": 1.0,
                            "from_rotation": -18.0,
                            "rotation": 0.0,
                            "loop_motion": "float",
                            "glow": true,
                            "layer": "above_text"
                        },
                        {
                            "kind": "arrow",
                            "x": 0.22,
                            "y": 0.32,
                            "width": 0.16,
                            "from_x": 0.10,
                            "rotation": 0.0,
                            "delay_ms": 150
                        }
                    ]
                },
                {
                    "duration_ms": 1000,
                    "shapes": [
                        { "kind": "bar", "x": 0.30, "y": 0.62, "width": 0.09, "height": 0.25, "delay_ms": 0 },
                        { "kind": "bar", "x": 0.50, "y": 0.54, "width": 0.09, "height": 0.42, "color": "#22D3EE", "delay_ms": 140 },
                        { "kind": "bar", "x": 0.70, "y": 0.46, "width": 0.09, "height": 0.56, "delay_ms": 280 },
                        { "kind": "rounded_rect", "x": 0.15, "y": 0.22, "width": 0.10, "height": 0.10, "loop_motion": "orbit" },
                        { "kind": "circle", "x": 0.85, "y": 0.22, "width": 0.07, "stroke_color": "#F4F4F5", "stroke_width": 2.0 },
                        { "kind": "line", "x": 0.50, "y": 0.80, "width": 0.55, "stroke_width": 3.0 }
                    ]
                }
            ]
        }))
        .unwrap();

        let cancel = CancellationToken::new();
        let clip = job
            .render(spec, &cancel, &|_| {})
            .unwrap()
            .keep(&motion_store)
            .unwrap();
        assert_eq!(clip.duration_ms, 2200);

        let frames = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(
            fs::File::open(motion_store.video_path(&clip)).unwrap(),
        ))
        .unwrap()
        .into_frames()
        .collect_frames()
        .unwrap();
        assert_eq!(frames.len(), 22);

        // Verify shape-only scene 2 visibly animates as bars grow and shapes orbit.
        let s2_early = frames[13].buffer().as_raw();
        let s2_late = frames[19].buffer().as_raw();
        let changed = s2_early
            .as_chunks::<4>()
            .0
            .iter()
            .zip(s2_late.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            changed > 150,
            "Expected animated vector shapes to visibly change across scene 2 (changed: {changed})"
        );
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

        // Verify MP4 has valid fast-start container layout (ftyp, moov before mdat, avc1 codec)
        let mp4_bytes = fs::read(motion_store.video_path(&clip)).unwrap();
        assert_eq!(&mp4_bytes[4..8], b"ftyp");
        let moov_pos = mp4_bytes.windows(4).position(|w| w == b"moov").unwrap();
        let mdat_pos = mp4_bytes.windows(4).position(|w| w == b"mdat").unwrap();
        assert!(moov_pos < mdat_pos, "Expected fast-start moov before mdat");
        assert!(
            mp4_bytes.windows(4).any(|w| w == b"avc1"),
            "Expected H.264 avc1 sample entry in MP4"
        );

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
