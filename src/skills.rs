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
    Coding,
}

impl Skill {
    pub const ALL: [Self; 8] = [
        Self::General,
        Self::EditImage,
        Self::GenerateImage,
        Self::AiImageEdit,
        Self::Motion,
        Self::Excel,
        Self::Word,
        Self::Coding,
    ];

    pub fn office(self) -> bool {
        matches!(self, Self::Excel | Self::Word)
    }

    pub fn needs_attachment(self) -> bool {
        matches!(self, Self::EditImage | Self::AiImageEdit)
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
            Self::Coding => "Coding",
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
