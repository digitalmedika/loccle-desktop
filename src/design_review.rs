use std::{io, path::Path};
use url::Url;

pub mod note;
pub mod visual;
pub use note::{DesignNote, deserialize_design_notes, format_notes_for_agent};

pub fn open(page: &Path, root: &Path, target: &str) -> io::Result<()> {
    let mut url =
        Url::from_file_path(page).map_err(|_| io::Error::other("Lokasi pratinjau tidak valid"))?;
    let project = Url::from_directory_path(root)
        .map_err(|_| io::Error::other("Lokasi proyek tidak valid"))?;
    let fragment = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("root", project.as_str())
        .append_pair("target", target)
        .finish();
    url.set_fragment(Some(&fragment));
    std::fs::write(page, include_str!("ui/design-review.html"))?;
    open::that_detached(url.as_str())
}

// The runtime supplies a canonical workspace root. Never pass raw model input to the browser.
pub(crate) fn resolve(root: &Path, target: &str) -> Result<Url, String> {
    if let Ok(url) = Url::parse(target) {
        if matches!(url.scheme(), "http" | "https")
            && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
            && url.username().is_empty()
            && url.password().is_none()
        {
            return Ok(url);
        }
        return Err("Only local web servers are supported.".into());
    }
    let path = Path::new(target);
    if path.components().all(|c| {
        matches!(
            c,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )
    }) && let Ok(file) = root.join(path).canonicalize()
        && file.starts_with(root)
        && file.is_file()
        && file
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
        && let Ok(url) = Url::from_file_path(file)
    {
        return Ok(url);
    }
    Err("Choose an existing HTML file inside the project.".into())
}

pub fn configure(
    config: &mut loccle::AgentConfig,
    root: std::path::PathBuf,
    page: std::path::PathBuf,
    updates: async_channel::Sender<crate::runtime::Update>,
) {
    #[derive(serde::Deserialize)]
    struct Preview {
        target: String,
    }
    config.system_prompt.get_or_insert_default().push_str(
        "\nFor web UI tasks, identify the frontend from project files. After building or changing visible UI, or when reviewing a web design, proactively call `open_web_preview` once without waiting for a user request unless they opt out. Use the actual project-relative HTML entry for static pages. For framework apps use the project's verified running loopback development URL; respect command approvals and never guess ports. Skip non-web and backend-only work. This opens a browser for the user, not a visual inspection by you."
    );
    config.tool_policies.insert(
        "open_web_preview".into(),
        loccle::ToolPolicy::auto_approved(),
    );
    config.tools.push(loccle::create_tool(
        "open_web_preview",
        "Open this project's HTML file or running localhost app in the user's design review browser.",
        serde_json::json!({"type":"object", "properties":{"target":{"type":"string"}}, "required":["target"], "additionalProperties":false}),
        move |input: Preview, _| {
            let result = resolve(&root, &input.target).and_then(|url| {
                if (cfg!(any(target_os = "macos", target_os = "windows")) && url.scheme() != "file")
                    || crate::browser::detect_chrome().is_ok() {
                    return updates.try_send(crate::runtime::Update::OpenPreview(input.target))
                        .map_err(|_| "Preview panel unavailable".to_string());
                }
                open(&page, &root, url.as_str()).map_err(|e| e.to_string())
            });
            async move { result.map(|_| serde_json::json!({"launch_requested":true})) }
        },
    ).arced());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restrict_agent_preview_to_project_html_and_loopback() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::write(root.join("my page.html"), "").unwrap();
        assert!(
            resolve(&root, "my page.html")
                .unwrap()
                .as_str()
                .ends_with("my%20page.html")
        );
        assert!(resolve(&root, "http://localhost:5173/login").is_ok());
        for target in [
            "missing.html",
            "../index.html",
            "https://localhost.example",
            "http://user@localhost",
            "file:///tmp/a.html",
            "javascript:alert(1)",
        ] {
            assert!(resolve(&root, target).is_err(), "{target}");
        }
        #[cfg(unix)]
        {
            let outside = tempfile::NamedTempFile::with_suffix(".html").unwrap();
            std::os::unix::fs::symlink(outside.path(), root.join("link.html")).unwrap();
            assert!(resolve(&root, "link.html").is_err());
        }
    }
}
