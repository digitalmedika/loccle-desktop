use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Skill {
    #[default]
    General,
    EditImage,
    GenerateImage,
    AiImageEdit,
    Motion,
    Excel,
    Word,
    PowerPoint,
    Coding,
    Browser,
}

impl Skill {
    pub const ALL: [Self; 10] = [
        Self::General,
        Self::EditImage,
        Self::GenerateImage,
        Self::AiImageEdit,
        Self::Motion,
        Self::Excel,
        Self::Word,
        Self::PowerPoint,
        Self::Coding,
        Self::Browser,
    ];

    pub fn office(self) -> bool {
        matches!(self, Self::Excel | Self::Word)
    }

    pub fn needs_attachment(self) -> bool {
        matches!(self, Self::EditImage | Self::AiImageEdit)
    }

    pub fn accepts_image_attachment(self) -> bool {
        matches!(
            self,
            Self::General
                | Self::Coding
                | Self::Browser
                | Self::PowerPoint
                | Self::EditImage
                | Self::AiImageEdit
        )
    }

    pub fn uses_image_provider(self) -> bool {
        matches!(self, Self::GenerateImage | Self::AiImageEdit)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::EditImage => "Edit Image",
            Self::GenerateImage => "Generate Image",
            Self::AiImageEdit => "AI Edit",
            Self::Motion => "Motion",
            Self::Excel => "Excel",
            Self::Word => "Word",
            Self::PowerPoint => "PowerPoint",
            Self::Coding => "Coding",
            Self::Browser => "Browser",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::General => "message-square",
            Self::EditImage => "image",
            Self::GenerateImage => "sparkles",
            Self::AiImageEdit => "wand-sparkles",
            Self::Motion => "clapperboard",
            Self::Excel => "file-spreadsheet",
            Self::Word => "file-text",
            Self::PowerPoint => "presentation",
            Self::Coding => "code",
            Self::Browser => "globe",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::General => "Chat and questions",
            Self::EditImage => "Resize, pad, crop locally",
            Self::GenerateImage => "Create image from prompt",
            Self::AiImageEdit => "Edit image with AI model",
            Self::Motion => "Timeline MP4 & GIF clips",
            Self::Excel => "Inspect & edit .xlsx",
            Self::Word => "Revise .docx & reports",
            Self::PowerPoint => "Generate .pptx slide decks",
            Self::Coding => "Diffs, patches & checks",
            Self::Browser => "Browse, click & inspect web pages",
        }
    }
}

pub fn image_instructions() -> Result<String, String> {
    loccle::core::parse_agent_skill_markdown(
        include_str!("../skills/edit-image/SKILL.md"),
        "edit-image",
    )
    .map(|skill| skill.instructions)
}

pub fn motion_instructions() -> Result<String, String> {
    loccle::core::parse_agent_skill_markdown(include_str!("../skills/motion/SKILL.md"), "motion")
        .map(|skill| skill.instructions)
}

pub fn coding_instructions() -> Result<String, String> {
    loccle::core::parse_agent_skill_markdown(include_str!("../skills/coding/SKILL.md"), "coding")
        .map(|skill| skill.instructions)
}

pub fn browser_instructions() -> Result<String, String> {
    loccle::core::parse_agent_skill_markdown(include_str!("../skills/browser/SKILL.md"), "browser")
        .map(|skill| skill.instructions)
}

pub fn powerpoint_instructions() -> Result<String, String> {
    loccle::core::parse_agent_skill_markdown(
        include_str!("../skills/powerpoint/SKILL.md"),
        "powerpoint",
    )
    .map(|skill| skill.instructions)
}
