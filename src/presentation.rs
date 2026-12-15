mod pptx;

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::artifacts::export_copy;

pub(super) type BoxError = Box<dyn std::error::Error + Send + Sync>;

const MAX_SLIDES: usize = 25;
const MAX_BULLETS: usize = 10;
const MAX_METRICS: usize = 4;
const MAX_TITLE_CHARS: usize = 160;
const MAX_TEXT_CHARS: usize = 280;
const MAX_NOTES_CHARS: usize = 800;

#[derive(Clone, Debug)]
pub struct Store(pub PathBuf);

impl Store {
    pub fn path(&self, id: Uuid) -> PathBuf {
        self.0.join(format!("{id}.pptx"))
    }

    pub fn export(
        &self,
        deck: &DeckOutput,
        destination: &Path,
        project: Option<&Path>,
    ) -> Result<(), BoxError> {
        export_copy(&self.path(deck.id), "pptx", destination, project)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeckTheme {
    #[default]
    Indigo,
    Slate,
    Emerald,
    Dark,
}

pub(crate) struct ThemePalette {
    pub bg: &'static str,
    pub card_bg: &'static str,
    pub border: &'static str,
    pub ink: &'static str,
    pub muted: &'static str,
    pub accent: &'static str,
    pub accent_soft: &'static str,
    pub on_accent: &'static str,
}

impl DeckTheme {
    pub const ALL: [Self; 4] = [Self::Indigo, Self::Slate, Self::Emerald, Self::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Self::Indigo => "Indigo",
            Self::Slate => "Slate",
            Self::Emerald => "Emerald",
            Self::Dark => "Dark",
        }
    }

    pub(crate) fn palette(self) -> ThemePalette {
        match self {
            Self::Indigo => ThemePalette {
                bg: "F8F8FC",
                card_bg: "FFFFFF",
                border: "E2E1F0",
                ink: "1E1F2E",
                muted: "64687D",
                accent: "6155CC",
                accent_soft: "E3DFFC",
                on_accent: "FFFFFF",
            },
            Self::Slate => ThemePalette {
                bg: "F8FAFC",
                card_bg: "FFFFFF",
                border: "CBD5E1",
                ink: "0F172A",
                muted: "475569",
                accent: "2563EB",
                accent_soft: "DBEAFE",
                on_accent: "FFFFFF",
            },
            Self::Emerald => ThemePalette {
                bg: "F4FBF8",
                card_bg: "FFFFFF",
                border: "C9E7DC",
                ink: "132A24",
                muted: "4A6B62",
                accent: "0F766E",
                accent_soft: "CCFBF1",
                on_accent: "FFFFFF",
            },
            Self::Dark => ThemePalette {
                bg: "12141E",
                card_bg: "1C1F2E",
                border: "2E3248",
                ink: "F4F5FA",
                muted: "A2A7BE",
                accent: "8661F8",
                accent_soft: "D1C2FF",
                on_accent: "FFFFFF",
            },
        }
    }

    pub fn ui_colors(self) -> (u32, u32, u32, u32, u32, u32) {
        match self {
            Self::Indigo => (0xf8f8fc, 0xffffff, 0xe2e1f0, 0x1e1f2e, 0x64687d, 0x6155cc),
            Self::Slate => (0xf8fafc, 0xffffff, 0xcbd5e1, 0x0f172a, 0x475569, 0x2563eb),
            Self::Emerald => (0xf4fbf8, 0xffffff, 0xc9e7dc, 0x132a24, 0x4a6b62, 0x0f766e),
            Self::Dark => (0x12141e, 0x1c1f2e, 0x2e3248, 0xf4f5fa, 0xa2a7be, 0x8661f8),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlideLayout {
    Title,
    #[default]
    Bullets,
    TwoColumn,
    Section,
    Summary,
}

impl SlideLayout {
    pub fn label(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Bullets => "Bullets",
            Self::TwoColumn => "Two columns",
            Self::Section => "Section",
            Self::Summary => "Summary",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricCard {
    pub label: String,
    pub value: String,
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlideSpec {
    #[serde(default)]
    pub layout: SlideLayout,
    pub title: String,
    pub subtitle: Option<String>,
    pub footer: Option<String>,
    #[serde(default)]
    pub bullets: Vec<String>,
    pub left_heading: Option<String>,
    #[serde(default)]
    pub left_bullets: Vec<String>,
    pub right_heading: Option<String>,
    #[serde(default)]
    pub right_bullets: Vec<String>,
    #[serde(default)]
    pub metrics: Vec<MetricCard>,
    pub notes: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresentationSpec {
    pub title: String,
    #[serde(default)]
    pub theme: DeckTheme,
    pub slides: Vec<SlideSpec>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckOutput {
    pub id: Uuid,
    pub name: String,
    pub title: String,
    pub theme: DeckTheme,
    pub slides: Vec<SlideSpec>,
}

#[derive(Debug)]
pub struct PendingDeck {
    pub deck: DeckOutput,
    staged: tempfile::TempPath,
}

impl PendingDeck {
    pub fn keep(self, store: &Store) -> Result<DeckOutput, BoxError> {
        fs::create_dir_all(&store.0)?;
        self.staged.persist_noclobber(store.path(self.deck.id))?;
        #[cfg(unix)]
        fs::File::open(&store.0)?.sync_all()?;
        Ok(self.deck)
    }
}

#[derive(Clone)]
pub struct Job {
    pub store: Store,
    pub preferred_theme: DeckTheme,
}

impl Job {
    pub fn build(&self, spec: PresentationSpec) -> Result<PendingDeck, BoxError> {
        let spec = spec.validate()?;
        fs::create_dir_all(&self.store.0)?;
        let mut staged = tempfile::NamedTempFile::new_in(&self.store.0)?;
        let staged_path = staged.path().to_path_buf();
        pptx::write_and_validate(&spec, staged.as_file_mut(), &staged_path)?;

        let stem = sanitize_stem(&spec.title);
        let name = format!(
            "{}.pptx",
            if stem.is_empty() {
                "presentation"
            } else {
                &stem
            }
        );
        let deck = DeckOutput {
            id: Uuid::new_v4(),
            name,
            title: spec.title,
            theme: spec.theme,
            slides: spec.slides,
        };
        Ok(PendingDeck {
            deck,
            staged: staged.into_temp_path(),
        })
    }

    pub fn configure(
        self,
        config: &mut loccle::AgentConfig,
        events: async_channel::Sender<crate::runtime::Update>,
    ) -> Result<(), String> {
        let instructions = crate::skills::powerpoint_instructions()?;
        config.system_prompt = Some(format!(
            "{instructions}\n\nPreferred theme selected by user: {} (use \"{}\" unless the prompt asks for a different theme).",
            self.preferred_theme.label(),
            self.preferred_theme.label().to_ascii_lowercase()
        ));
        config.max_iterations = Some(12);

        let schema = json!({
            "type": "object",
            "required": ["title", "slides"],
            "additionalProperties": false,
            "properties": {
                "title": { "type": "string", "minLength": 1, "maxLength": MAX_TITLE_CHARS },
                "theme": { "type": "string", "enum": ["indigo", "slate", "emerald", "dark"] },
                "slides": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_SLIDES,
                    "items": {
                        "type": "object",
                        "required": ["layout", "title"],
                        "additionalProperties": false,
                        "properties": {
                            "layout": { "type": "string", "enum": ["title", "bullets", "two_column", "section", "summary"] },
                            "title": { "type": "string", "minLength": 1, "maxLength": MAX_TITLE_CHARS },
                            "subtitle": { "type": "string", "maxLength": MAX_TEXT_CHARS },
                            "footer": { "type": "string", "maxLength": MAX_TITLE_CHARS },
                            "bullets": {
                                "type": "array",
                                "maxItems": MAX_BULLETS,
                                "items": { "type": "string", "maxLength": MAX_TEXT_CHARS }
                            },
                            "left_heading": { "type": "string", "maxLength": MAX_TITLE_CHARS },
                            "left_bullets": {
                                "type": "array",
                                "maxItems": MAX_BULLETS,
                                "items": { "type": "string", "maxLength": MAX_TEXT_CHARS }
                            },
                            "right_heading": { "type": "string", "maxLength": MAX_TITLE_CHARS },
                            "right_bullets": {
                                "type": "array",
                                "maxItems": MAX_BULLETS,
                                "items": { "type": "string", "maxLength": MAX_TEXT_CHARS }
                            },
                            "metrics": {
                                "type": "array",
                                "maxItems": MAX_METRICS,
                                "items": {
                                    "type": "object",
                                    "required": ["label", "value"],
                                    "additionalProperties": false,
                                    "properties": {
                                        "label": { "type": "string", "maxLength": 80 },
                                        "value": { "type": "string", "maxLength": 48 },
                                        "note": { "type": "string", "maxLength": 140 }
                                    }
                                }
                            },
                            "notes": { "type": "string", "maxLength": MAX_NOTES_CHARS }
                        }
                    }
                }
            }
        });

        let tool = loccle::create_tool(
            "create_presentation",
            "Generate a local widescreen 16:9 PowerPoint (.pptx) presentation deck with themed layouts.",
            schema,
            move |spec: PresentationSpec, ctx| {
                let job = self.clone();
                let events = events.clone();
                async move {
                    let _ = events.try_send(crate::runtime::Update::Progress(
                        "Generating PowerPoint deck…",
                    ));
                    let task = tokio::task::spawn_blocking(move || {
                        job.build(spec).map_err(|e| e.to_string())
                    });
                    let pending = tokio::select! {
                        biased;
                        _ = ctx.cancellation_token.cancelled() => return Err("Presentation generation stopped.".to_owned()),
                        result = task => result.map_err(|e| e.to_string())??,
                    };
                    let summary = json!({
                        "id": pending.deck.id,
                        "name": pending.deck.name,
                        "slides": pending.deck.slides.len(),
                        "theme": pending.deck.theme.label().to_ascii_lowercase(),
                    });
                    events
                        .try_send(crate::runtime::Update::Presentation(pending))
                        .map_err(|_| "Presentation preview is unavailable.")?;
                    Ok::<_, String>(summary)
                }
            },
        );
        config.tools.push(tool.arced());
        Ok(())
    }
}

impl PresentationSpec {
    fn validate(mut self) -> Result<Self, BoxError> {
        self.title = clean_text(&self.title, MAX_TITLE_CHARS, false)?;
        if self.title.is_empty() {
            return Err("Presentation title cannot be empty.".into());
        }
        if self.slides.is_empty() || self.slides.len() > MAX_SLIDES {
            return Err(format!("Provide between 1 and {MAX_SLIDES} slides.").into());
        }
        for slide in &mut self.slides {
            slide.title = clean_text(&slide.title, MAX_TITLE_CHARS, false)?;
            if slide.title.is_empty() {
                return Err("Every slide must have a non-empty title.".into());
            }
            if let Some(sub) = &mut slide.subtitle {
                *sub = clean_text(sub, MAX_TEXT_CHARS, true)?;
            }
            if let Some(footer) = &mut slide.footer {
                *footer = clean_text(footer, MAX_TITLE_CHARS, false)?;
            }
            if let Some(notes) = &mut slide.notes {
                *notes = clean_text(notes, MAX_NOTES_CHARS, true)?;
            }
            if let Some(h) = &mut slide.left_heading {
                *h = clean_text(h, MAX_TITLE_CHARS, false)?;
            }
            if let Some(h) = &mut slide.right_heading {
                *h = clean_text(h, MAX_TITLE_CHARS, false)?;
            }
            validate_bullets(&mut slide.bullets)?;
            validate_bullets(&mut slide.left_bullets)?;
            validate_bullets(&mut slide.right_bullets)?;
            if slide.metrics.len() > MAX_METRICS {
                return Err(
                    format!("Provide at most {MAX_METRICS} metric cards per slide.").into(),
                );
            }
            for metric in &mut slide.metrics {
                metric.label = clean_text(&metric.label, 80, false)?;
                metric.value = clean_text(&metric.value, 48, false)?;
                if metric.label.is_empty() || metric.value.is_empty() {
                    return Err("Metric cards require both a label and a value.".into());
                }
                if let Some(note) = &mut metric.note {
                    *note = clean_text(note, 140, false)?;
                }
            }
        }
        Ok(self)
    }
}

fn validate_bullets(items: &mut Vec<String>) -> Result<(), BoxError> {
    if items.len() > MAX_BULLETS {
        return Err(format!("Provide at most {MAX_BULLETS} bullets per list.").into());
    }
    let mut cleaned = Vec::with_capacity(items.len());
    for item in items.drain(..) {
        let text = clean_text(&item, MAX_TEXT_CHARS, false)?;
        if !text.is_empty() {
            cleaned.push(text);
        }
    }
    *items = cleaned;
    Ok(())
}

fn clean_text(value: &str, max_chars: usize, allow_newline: bool) -> Result<String, BoxError> {
    let trimmed = value.trim();
    if trimmed.chars().count() > max_chars {
        return Err(format!("Text exceeds the {max_chars}-character limit.").into());
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() && !(allow_newline && c == '\n'))
    {
        return Err("Text cannot contain unsupported control characters.".into());
    }
    Ok(trimmed.to_owned())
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
    use std::process::{Command, Stdio};

    fn sample_spec() -> PresentationSpec {
        serde_json::from_value(json!({
            "title": "Q3 Product Roadmap & Strategy",
            "theme": "indigo",
            "slides": [
                {
                    "layout": "title",
                    "title": "Q3 Product Roadmap & Strategy",
                    "subtitle": "Delivering fast local-first AI workflows",
                    "footer": "Loccle Team · 2026"
                },
                {
                    "layout": "bullets",
                    "title": "Key Priorities",
                    "subtitle": "Three focus areas for the quarter",
                    "bullets": [
                        "Ship native Rust Office & PowerPoint generation",
                        "Harden offline workspace recovery & migrations",
                        "Streamline Linux distribution packages"
                    ],
                    "notes": "Emphasize zero external runtime dependencies for Office."
                },
                {
                    "layout": "two_column",
                    "title": "Before vs After",
                    "left_heading": "Previous Flow",
                    "left_bullets": ["Manual slide formatting", "External scripts required"],
                    "right_heading": "With Loccle",
                    "right_bullets": ["Structured themed decks", "Instant inline preview & export"]
                },
                {
                    "layout": "section",
                    "title": "Targets & Metrics",
                    "subtitle": "Measuring delivery quality"
                },
                {
                    "layout": "summary",
                    "title": "Q3 Success Metrics",
                    "metrics": [
                        { "label": "Build Time", "value": "< 3s", "note": "Incremental tests" },
                        { "label": "Skills", "value": "9", "note": "Built-in workflows" },
                        { "label": "Dependencies", "value": "0", "note": "Pure Rust OOXML" }
                    ],
                    "bullets": ["All decks verified before export"]
                }
            ]
        }))
        .unwrap()
    }

    #[test]
    fn generates_validates_and_exports_five_slide_pptx_deck() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let store = Store(root.join("presentations"));
        let job = Job {
            store: store.clone(),
            preferred_theme: DeckTheme::Indigo,
        };

        let pending = job.build(sample_spec()).unwrap();
        let deck = pending.keep(&store).unwrap();
        assert_eq!(deck.slides.len(), 5);
        assert_eq!(deck.name, "q3-product-roadmap-strategy.pptx");
        assert!(store.path(deck.id).is_file());

        // Verify XML escaping for '&' in slide 1
        let mut zip = zip::ZipArchive::new(fs::File::open(store.path(deck.id)).unwrap()).unwrap();
        let mut slide1 = String::new();
        std::io::Read::read_to_string(
            &mut zip.by_name("ppt/slides/slide1.xml").unwrap(),
            &mut slide1,
        )
        .unwrap();
        assert!(slide1.contains("Q3 Product Roadmap &amp; Strategy"));

        // Export checks for Chat and Project
        let chat_out = root.join("roadmap.pptx");
        let project_out = project.join("roadmap.pptx");
        store.export(&deck, &chat_out, None).unwrap();
        store.export(&deck, &project_out, Some(&project)).unwrap();
        assert!(store.export(&deck, &chat_out, None).is_err());
        assert!(
            store
                .export(&deck, &root.join("outside.pptx"), Some(&project))
                .is_err()
        );
        assert!(store.export(&deck, &root.join("wrong.docx"), None).is_err());

        // Validation rejects empty slide list and control chars
        let invalid_empty: PresentationSpec = serde_json::from_value(json!({
            "title": "Empty",
            "slides": []
        }))
        .unwrap();
        assert!(job.build(invalid_empty).is_err());

        let invalid_ctrl: PresentationSpec = serde_json::from_value(json!({
            "title": "Bad\u{0007}Title",
            "slides": [{ "layout": "title", "title": "Hi" }]
        }))
        .unwrap();
        assert!(job.build(invalid_ctrl).is_err());
    }

    #[test]
    #[ignore = "Requires LibreOffice for independent PPTX conversion check"]
    fn libreoffice_converts_generated_pptx_to_pdf() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store(dir.path().join("presentations"));
        let job = Job {
            store: store.clone(),
            preferred_theme: DeckTheme::Dark,
        };
        let mut spec = sample_spec();
        spec.theme = DeckTheme::Dark;
        let deck = job.build(spec).unwrap().keep(&store).unwrap();
        let pptx_path = store.path(deck.id);
        let profile = dir.path().join("lo-profile");
        let out_dir = dir.path().join("pdf-out");
        fs::create_dir(&out_dir).unwrap();

        let status = Command::new("soffice")
            .arg(format!(
                "-env:UserInstallation=file://{}",
                profile.display()
            ))
            .args(["--headless", "--convert-to", "pdf", "--outdir"])
            .arg(&out_dir)
            .arg(&pptx_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .status()
            .unwrap();
        assert!(status.success());
        let pdf = out_dir.join(format!("{}.pdf", deck.id));
        assert!(pdf.is_file());
        let bytes = fs::read(&pdf).unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
    }
}
