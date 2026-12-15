use std::{
    fmt::Write,
    process::{Command, Stdio},
    sync::OnceLock,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencyStatus {
    pub name: &'static str,
    pub scope: &'static str,
    pub available: bool,
    pub detail: String,
    pub guidance: Option<&'static str>,
}

pub fn git_status() -> Result<String, &'static str> {
    static DETECTED: OnceLock<Result<String, &'static str>> = OnceLock::new();
    DETECTED.get_or_init(|| detect_git("git")).clone()
}

pub(crate) fn detect_git(bin: &str) -> Result<String, &'static str> {
    let output = Command::new(bin)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| {
            "Git was not found on PATH. Install git (e.g. `sudo dnf install git` or `sudo apt install git`) for optional Coding checkpoints. Other skills remain available."
        })?;
    if !output.status.success() {
        return Err("Git did not respond cleanly. Check your git installation.");
    }
    let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Ok(if version.is_empty() {
        "git available".into()
    } else {
        version
    })
}

pub(crate) fn detect_ffprobe(bin: &str) -> Result<String, &'static str> {
    let output = Command::new(bin)
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| {
            "ffprobe was not found on PATH. Install the ffmpeg package for full Motion clip verification."
        })?;
    if !output.status.success() {
        return Err("ffprobe did not respond cleanly.");
    }
    let first_line = String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .unwrap_or("ffprobe available")
        .trim()
        .to_owned();
    Ok(first_line)
}

pub fn ffprobe_status() -> Result<String, &'static str> {
    static DETECTED: OnceLock<Result<String, &'static str>> = OnceLock::new();
    DETECTED.get_or_init(|| detect_ffprobe("ffprobe")).clone()
}

pub fn collect_local_dependencies() -> Vec<DependencyStatus> {
    let ffmpeg = match crate::motion::ffmpeg_status() {
        Ok(encoder) => DependencyStatus {
            name: "FFmpeg",
            scope: "Motion (MP4 & GIF)",
            available: true,
            detail: format!("Ready · {encoder} encoder available"),
            guidance: None,
        },
        Err(err) => DependencyStatus {
            name: "FFmpeg",
            scope: "Motion (MP4 & GIF)",
            available: false,
            detail: err.to_owned(),
            guidance: Some(
                "Install ffmpeg (e.g. `sudo dnf install ffmpeg` or `sudo apt install ffmpeg`) and ensure it is on PATH. Other skills remain available.",
            ),
        },
    };

    let ffprobe = match ffprobe_status() {
        Ok(version) => DependencyStatus {
            name: "ffprobe",
            scope: "Motion clip verification",
            available: true,
            detail: version,
            guidance: None,
        },
        Err(err) => DependencyStatus {
            name: "ffprobe",
            scope: "Motion clip verification",
            available: false,
            detail: err.to_owned(),
            guidance: Some(
                "ffprobe usually ships with ffmpeg. Motion falls back to container header validation without it.",
            ),
        },
    };

    let git = match git_status() {
        Ok(version) => DependencyStatus {
            name: "Git",
            scope: "Coding checkpoints (optional)",
            available: true,
            detail: version,
            guidance: None,
        },
        Err(err) => DependencyStatus {
            name: "Git",
            scope: "Coding checkpoints (optional)",
            available: false,
            detail: "Not installed".into(),
            guidance: Some(err),
        },
    };

    let office = DependencyStatus {
        name: "Office (Excel, Word & PowerPoint)",
        scope: "Built-in native Rust",
        available: true,
        detail:
            "Ready · native OOXML worker (.xlsx, .docx, .pptx — no Python or LibreOffice required)"
                .into(),
        guidance: None,
    };

    let images = DependencyStatus {
        name: "Local image editing",
        scope: "Built-in native Rust",
        available: true,
        detail: "Ready · PNG, JPEG, and WebP supported".into(),
        guidance: None,
    };

    vec![images, office, ffmpeg, ffprobe, git]
}

pub fn format_cli_report() -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Loccle Desktop {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(
        out,
        "Data directory: {}",
        crate::storage::default_data_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|e| format!("unavailable ({e})"))
    );

    let chat_provider = crate::provider::Provider::load();
    let _ = writeln!(out, "Chat provider:  {}", chat_provider.label());

    match crate::media::ImageProvider::load() {
        Ok(img) => {
            let _ = writeln!(
                out,
                "Image provider: {} ({})",
                img.model(),
                img.destination()
            );
        }
        Err(err) => {
            let _ = writeln!(out, "Image provider: not configured ({err})");
        }
    }

    let _ = writeln!(out, "\nLocal capabilities:");
    for dep in collect_local_dependencies() {
        let mark = if dep.available {
            "[ok]     "
        } else {
            "[missing]"
        };
        let _ = writeln!(out, "  {mark} {} ({}): {}", dep.name, dep.scope, dep.detail);
        if let Some(guide) = dep.guidance {
            let _ = writeln!(out, "            -> {guide}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_optional_tools_report_specific_guidance() {
        let git_err = detect_git("nonexistent-git-binary-loccle-test").unwrap_err();
        assert!(git_err.contains("Install git"));
        assert!(git_err.contains("Other skills remain available"));

        let probe_err = detect_ffprobe("nonexistent-ffprobe-binary-loccle-test").unwrap_err();
        assert!(probe_err.contains("ffprobe"));
    }

    #[test]
    fn cli_report_includes_version_and_builtin_skills() {
        let report = format_cli_report();
        assert!(report.contains(env!("CARGO_PKG_VERSION")));
        assert!(report.contains("Local image editing"));
        assert!(report.contains("Office (Excel, Word & PowerPoint)"));
        assert!(report.contains("FFmpeg"));
        assert!(report.contains("Git"));
    }
}
