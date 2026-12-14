use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Skill {
    #[default]
    General,
    EditImage,
}

impl Skill {
    pub const ALL: [Self; 2] = [Self::General, Self::EditImage];

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::EditImage => "Edit Image",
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
