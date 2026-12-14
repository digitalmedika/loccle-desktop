use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Skill {
    #[default]
    General,
    EditImage,
    GenerateImage,
    AiImageEdit,
}

impl Skill {
    pub const ALL: [Self; 4] = [
        Self::General,
        Self::EditImage,
        Self::GenerateImage,
        Self::AiImageEdit,
    ];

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
