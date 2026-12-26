use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};

use loccle::ToolPolicy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use similar::{ChangeTag, TextDiff};
use uuid::Uuid;

const MAX_REPO_INSTRUCTIONS_CHARS: usize = 4_000;
const MAX_COMMAND_OUTPUT_CHARS: usize = 12_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileDiffAction {
    Add,
    Update,
    Delete,
    Move { from: String, to: String },
}

impl FileDiffAction {
    pub fn tag(&self) -> &'static str {
        match self {
            Self::Add => "A",
            Self::Update => "M",
            Self::Delete => "D",
            Self::Move { .. } => "R",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiffPreview {
    pub path: String,
    pub action: FileDiffAction,
    pub unified_diff: String,
    pub added: usize,
    pub removed: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub command: String,
    pub success: bool,
    pub output: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointRecord {
    pub id: String,
    pub ref_name: String,
    pub head_commit: String,
    pub short_ref: String,
    #[serde(default)]
    pub restored: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodingActivity {
    Checkpoint(CheckpointRecord),
    PatchApplied { diffs: Vec<FileDiffPreview> },
    PatchRejected { paths: Vec<String> },
    PatchFailed { paths: Vec<String>, error: String },
    CommandRuns(Vec<CommandOutcome>),
    CommandRejected { commands: Vec<String> },
}

#[derive(Clone, Debug)]
pub enum ApprovalPreview {
    ReadFiles {
        paths: Vec<String>,
        raw: String,
    },
    SearchCodebase {
        queries: Vec<String>,
    },
    ApplyPatch {
        diffs: Vec<FileDiffPreview>,
        outside_cwd: bool,
        raw: String,
    },
    RunCommands {
        commands: Vec<String>,
    },
    BrowserAction {
        action: String,
        detail: String,
    },
    Other {
        tool_name: String,
        raw: String,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CodingMode {
    /// Autonomous mode: auto-approves reads, searches, file patches, and shell commands.
    #[default]
    Auto,
    /// Vibe-coding mode: auto-approves reads, searches, and file patches; asks before shell commands.
    Vibe,
    /// Review-first mode: auto-approves reads and searches; asks before file patches and shell commands.
    Safe,
    /// Planning mode: read-only tools only; file patches and shell commands are disabled.
    Plan,
}

impl CodingMode {
    pub const ALL: [Self; 4] = [Self::Auto, Self::Vibe, Self::Safe, Self::Plan];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "AUTO",
            Self::Vibe => "VIBE",
            Self::Safe => "SAFE",
            Self::Plan => "PLAN",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Auto => "auto-approve all",
            Self::Vibe => "auto-patch, ask shell",
            Self::Safe => "ask edits & shell",
            Self::Plan => "read-only planning",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Auto => "zap",
            Self::Vibe => "rocket",
            Self::Safe => "shield-check",
            Self::Plan => "compass",
        }
    }

    pub fn system_prompt_addon(self) -> &'static str {
        match self {
            Self::Auto => {
                "Active mode: AUTO (Autonomous). All workspace tools including `apply_patch` and `run_commands` are auto-approved. Verify your edits by running tests/checks and report concise results."
            }
            Self::Vibe => {
                "Active mode: VIBE (Build). You can read, search, edit files with `apply_patch`, and run verification commands (shell commands require user confirmation). Keep changes focused, clean, and well-tested."
            }
            Self::Safe => {
                "Active mode: SAFE (Review). Every file modification (`apply_patch`) and shell command (`run_commands`) requires explicit user approval. Keep patches minimal and explain intent clearly before calling write tools."
            }
            Self::Plan => {
                "Active mode: PLAN (Read-Only). Do NOT attempt to modify files or execute shell commands. Inspect the codebase using read/search tools and produce a concrete, actionable technical plan."
            }
        }
    }

    pub fn tool_policies(self) -> HashMap<String, ToolPolicy> {
        let mut policies = HashMap::new();
        policies.insert("read_files".into(), ToolPolicy::auto_approved());
        policies.insert("search_codebase".into(), ToolPolicy::auto_approved());
        match self {
            Self::Auto => {
                policies.insert("apply_patch".into(), ToolPolicy::auto_approved());
                policies.insert("run_commands".into(), ToolPolicy::auto_approved());
                policies.insert("*".into(), ToolPolicy::auto_approved());
            }
            Self::Vibe => {
                policies.insert("apply_patch".into(), ToolPolicy::auto_approved());
                policies.insert("run_commands".into(), ToolPolicy::require_approval());
            }
            Self::Safe => {
                policies.insert("apply_patch".into(), ToolPolicy::require_approval());
                policies.insert("run_commands".into(), ToolPolicy::require_approval());
            }
            Self::Plan => {
                policies.insert("apply_patch".into(), ToolPolicy::disabled());
                policies.insert("run_commands".into(), ToolPolicy::disabled());
            }
        }
        policies
    }
}

#[derive(Clone, Debug)]
pub struct Job {
    pub root: PathBuf,
    pub review_page: Option<PathBuf>,
    pub visual_review: Option<crate::artifacts::ImageStore>,
    pub mode: CodingMode,
    pub checkpoints: bool,
}

pub fn preview_approval(tool_name: &str, input: &Value, cwd: &Path) -> ApprovalPreview {
    let raw = serde_json::to_string_pretty(input).unwrap_or_default();
    match tool_name {
        "read_files" => {
            let paths = input
                .get("files")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let path = item.get("path")?.as_str()?;
                            match (
                                item.get("start_line").and_then(Value::as_u64),
                                item.get("end_line").and_then(Value::as_u64),
                            ) {
                                (Some(s), Some(e)) => Some(format!("{path}:{s}-{e}")),
                                (Some(s), None) => Some(format!("{path}:{s}+")),
                                _ => Some(path.to_owned()),
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            ApprovalPreview::ReadFiles { paths, raw }
        }
        "search_codebase" => {
            let queries = extract_search_queries(input);
            ApprovalPreview::SearchCodebase { queries }
        }
        "apply_patch" => {
            let diffs = preview_apply_patch(input, cwd);
            let outside_cwd = edit_targets_outside_cwd(input, cwd);
            ApprovalPreview::ApplyPatch {
                diffs,
                outside_cwd,
                raw,
            }
        }
        "run_commands" => ApprovalPreview::RunCommands {
            commands: extract_run_commands(input),
        },
        "browser_action" => {
            let (action, detail) = crate::browser::describe_action(input);
            ApprovalPreview::BrowserAction { action, detail }
        }
        _ => ApprovalPreview::Other {
            tool_name: tool_name.to_owned(),
            raw,
        },
    }
}

pub fn extract_search_queries(input: &Value) -> Vec<String> {
    if let Some(s) = input.as_str() {
        return vec![s.to_owned()];
    }
    if let Some(arr) = input.as_array() {
        return arr
            .iter()
            .filter_map(Value::as_str)
            .map(ToOwned::to_owned)
            .collect();
    }
    if let Some(queries) = input.get("queries") {
        if let Some(s) = queries.as_str() {
            return vec![s.to_owned()];
        }
        if let Some(arr) = queries.as_array() {
            return arr
                .iter()
                .filter_map(|v| {
                    v.as_str()
                        .or_else(|| v.get("pattern").and_then(Value::as_str))
                        .or_else(|| v.get("query").and_then(Value::as_str))
                })
                .map(ToOwned::to_owned)
                .collect();
        }
    }
    Vec::new()
}

pub fn extract_patch_paths(input: &Value) -> Vec<String> {
    let Some(patch) = extract_patch_text(input) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for raw_line in patch.lines() {
        let line = raw_line.trim_end_matches('\r');
        for prefix in [
            "*** Add File: ",
            "*** Delete File: ",
            "*** Update File: ",
            "*** Move to: ",
        ] {
            if let Some(p) = line.strip_prefix(prefix) {
                let trimmed = p.trim();
                if !trimmed.is_empty() {
                    paths.push(trimmed.to_owned());
                }
            }
        }
    }
    paths
}

pub fn is_path_outside_cwd(path: &str, cwd: &Path) -> bool {
    let raw = Path::new(path);
    let canon_cwd = fs::canonicalize(cwd)
        .or_else(|_| std::path::absolute(cwd))
        .unwrap_or_else(|_| cwd.to_path_buf());
    let orig_cwd = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let norm_canon_cwd = normalize_lexical(&canon_cwd);
    let norm_orig_cwd = normalize_lexical(&orig_cwd);

    let candidate = if raw.is_absolute() {
        normalize_lexical(raw)
    } else {
        normalize_lexical(&norm_canon_cwd.join(raw))
    };

    !(candidate.starts_with(&norm_canon_cwd) || candidate.starts_with(&norm_orig_cwd))
}

pub fn edit_targets_outside_cwd(input: &Value, cwd: &Path) -> bool {
    extract_patch_paths(input)
        .iter()
        .any(|p| is_path_outside_cwd(p, cwd))
}

pub fn preview_apply_patch(input: &Value, cwd: &Path) -> Vec<FileDiffPreview> {
    let Some(patch) = extract_patch_text(input) else {
        return Vec::new();
    };
    parse_apply_patch_preview(&patch, cwd)
}

pub fn extract_run_commands(input: &Value) -> Vec<String> {
    if let Some(s) = input.as_str() {
        return vec![s.to_owned()];
    }
    if let Some(arr) = input.as_array() {
        return arr.iter().filter_map(format_command_entry).collect();
    }
    let Some(obj) = input.as_object() else {
        return Vec::new();
    };
    if let Some(cmds) = obj.get("commands") {
        if let Some(s) = cmds.as_str() {
            return vec![s.to_owned()];
        }
        if let Some(arr) = cmds.as_array() {
            return arr.iter().filter_map(format_command_entry).collect();
        }
        if let Some(single) = format_command_entry(cmds) {
            return vec![single];
        }
    }
    if let Some(cmd) = obj
        .get("command")
        .or_else(|| obj.get("cmd"))
        .and_then(Value::as_str)
    {
        if let Some(args) = obj.get("args").and_then(Value::as_array) {
            let arg_str: Vec<&str> = args.iter().filter_map(Value::as_str).collect();
            if !arg_str.is_empty() {
                return vec![format!("{cmd} {}", arg_str.join(" "))];
            }
        }
        return vec![cmd.to_owned()];
    }
    Vec::new()
}

pub fn parse_command_outcomes(output: &Value) -> Vec<CommandOutcome> {
    let Some(entries) = output.as_array() else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let obj = entry.as_object()?;
            let command = obj
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("command")
                .to_owned();
            let success = obj.get("success").and_then(Value::as_bool).unwrap_or(false);
            let raw_output = obj
                .get("result")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let output = truncate_chars(raw_output, MAX_COMMAND_OUTPUT_CHARS);
            let error = obj
                .get("error")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Some(CommandOutcome {
                command,
                success,
                output,
                error,
            })
        })
        .collect()
}

pub fn parse_patch_outcome(output: &Value) -> Result<(), String> {
    if output.get("success").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    let message = output
        .get("error")
        .and_then(Value::as_str)
        .or_else(|| output.as_str())
        .unwrap_or("Patch could not be applied.");
    Err(message.to_owned())
}

pub fn is_git_repo(root: &Path) -> bool {
    let inside = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--is-inside-work-tree"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    let Ok(out) = inside else {
        return false;
    };
    if !out.status.success() || String::from_utf8_lossy(&out.stdout).trim() != "true" {
        return false;
    }
    git_head_commit(root).is_ok()
}

pub fn workspace_context(root: &Path) -> String {
    let mut sections = Vec::new();
    let name = root
        .file_name()
        .unwrap_or(root.as_os_str())
        .to_string_lossy();
    sections.push(format!("Active project folder: {name}"));

    if is_git_repo(root) {
        let branch = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|b| !b.is_empty());
        if let Some(branch) = branch {
            sections.push(format!("Git repository detected (branch: {branch})."));
        } else {
            sections.push("Git repository detected.".into());
        }
    } else {
        sections.push("Not a Git repository.".into());
    }

    let instructions_path = root.join("AGENTS.md");
    if let Ok(meta) = fs::symlink_metadata(&instructions_path)
        && meta.file_type().is_file()
        && let Ok(text) = fs::read_to_string(&instructions_path)
    {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            sections.push(format!(
                "Repository instructions (AGENTS.md):\n{}",
                truncate_chars(trimmed, MAX_REPO_INSTRUCTIONS_CHARS)
            ));
        }
    }

    sections.join("\n")
}

pub fn create_checkpoint(root: &Path) -> Result<CheckpointRecord, String> {
    if !is_git_repo(root) {
        return Err("Git checkpoints require a Git repository with an existing commit.".into());
    }
    let head_commit = git_head_commit(root)?;
    let id = Uuid::new_v4().simple().to_string();
    let ref_name = format!("refs/loccle-desktop/checkpoints/{id}");

    let temp_dir = tempfile::tempdir().map_err(|e| format!("Could not create temp index: {e}"))?;
    let temp_index = temp_dir.path().join("index");

    // Seed temporary index from HEAD, then stage all tracked + non-ignored untracked files.
    run_git_env(root, &["read-tree", "HEAD"], &temp_index)?;
    run_git_env(root, &["add", "-A"], &temp_index)?;
    let tree = run_git_env(root, &["write-tree"], &temp_index)?;
    let commit = run_git_with_author(
        root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &head_commit,
            "-m",
            &format!("loccle-desktop checkpoint {id}"),
        ],
    )?;
    run_git(root, &["update-ref", &ref_name, &commit])?;

    let short_ref = commit.chars().take(7).collect();
    Ok(CheckpointRecord {
        id,
        ref_name,
        head_commit,
        short_ref,
        restored: false,
    })
}

pub fn restore_checkpoint(root: &Path, record: &CheckpointRecord) -> Result<(), String> {
    if !is_git_repo(root) {
        return Err("Project folder is not a Git repository.".into());
    }
    let current_head = git_head_commit(root)?;
    if current_head != record.head_commit {
        return Err(
            "HEAD has changed since this checkpoint was created. Switch back to the original commit before restoring."
                .into(),
        );
    }

    let checkpoint_commit = run_git(root, &["rev-parse", "--verify", &record.ref_name])
        .map_err(|_| "Checkpoint ref is no longer available in this Git repository.".to_owned())?;

    let checkpoint_files = git_nul_list(
        root,
        &["ls-tree", "-r", "--name-only", "-z", &checkpoint_commit],
    )?;
    let checkpoint_set: HashSet<String> = checkpoint_files.into_iter().collect();

    let current_files = git_nul_list(
        root,
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ],
    )?;

    let canon_root = fs::canonicalize(root).map_err(|e| format!("Invalid workspace root: {e}"))?;
    for rel in current_files {
        if !checkpoint_set.contains(&rel) {
            let full = root.join(&rel);
            if let Ok(meta) = fs::symlink_metadata(&full) {
                if let Some(parent) = full.parent()
                    && let Ok(canon_parent) = fs::canonicalize(parent)
                    && !canon_parent.starts_with(&canon_root)
                {
                    continue;
                }
                if meta.file_type().is_file() || meta.file_type().is_symlink() {
                    let _ = fs::remove_file(&full);
                }
            }
        }
    }

    run_git(root, &["checkout", &checkpoint_commit, "--", "."])?;
    run_git(root, &["reset", "--mixed", "HEAD"])?;
    Ok(())
}

fn git_head_commit(root: &Path) -> Result<String, String> {
    run_git(root, &["rev-parse", "--verify", "HEAD"])
}

fn run_git(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Could not run git: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("git {} failed", args.first().copied().unwrap_or_default())
        } else {
            stderr
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn run_git_env(root: &Path, args: &[&str], index_file: &Path) -> Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .env("GIT_INDEX_FILE", index_file)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Could not run git: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("git {} failed", args.first().copied().unwrap_or_default())
        } else {
            stderr
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn run_git_with_author(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .env("GIT_AUTHOR_NAME", "Loccle Desktop")
        .env("GIT_AUTHOR_EMAIL", "checkpoint@loccle.local")
        .env("GIT_COMMITTER_NAME", "Loccle Desktop")
        .env("GIT_COMMITTER_EMAIL", "checkpoint@loccle.local")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Could not run git: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            "git commit-tree failed".into()
        } else {
            stderr
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn git_nul_list(root: &Path, args: &[&str]) -> Result<Vec<String>, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Could not run git: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(stderr);
    }
    Ok(output
        .stdout
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect())
}

fn format_command_entry(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        return Some(s.to_owned());
    }
    let obj = val.as_object()?;
    let cmd = obj.get("command")?.as_str()?;
    if let Some(args) = obj.get("args").and_then(Value::as_array) {
        let joined: Vec<&str> = args.iter().filter_map(Value::as_str).collect();
        if !joined.is_empty() {
            return Some(format!("{cmd} {}", joined.join(" ")));
        }
    }
    Some(cmd.to_owned())
}

fn extract_patch_text(input: &Value) -> Option<String> {
    if let Some(s) = input.as_str() {
        return Some(s.to_owned());
    }
    input
        .get("input")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            Component::Normal(name) => out.push(name),
        }
    }
    out
}

fn diff_header_path(prefix: &str, path: &str) -> String {
    format!("{prefix}/{}", path.trim_start_matches('/'))
}

fn parse_apply_patch_preview(patch: &str, cwd: &Path) -> Vec<FileDiffPreview> {
    let lines: Vec<&str> = patch.lines().collect();
    let mut previews = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i].trim_end_matches('\r');
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            let path = path.trim().to_owned();
            i += 1;
            let mut body_lines = Vec::new();
            while i < lines.len() && !is_patch_header(lines[i]) {
                let raw = lines[i].trim_end_matches('\r');
                body_lines.push(raw.strip_prefix('+').unwrap_or(raw).to_owned());
                i += 1;
            }
            let new_text = if body_lines.is_empty() {
                String::new()
            } else {
                format!("{}\n", body_lines.join("\n"))
            };
            let added = body_lines.len();
            let unified_diff =
                build_unified_diff("/dev/null", &diff_header_path("b", &path), "", &new_text);
            previews.push(FileDiffPreview {
                path,
                action: FileDiffAction::Add,
                unified_diff,
                added,
                removed: 0,
            });
            continue;
        }

        if let Some(path) = line.strip_prefix("*** Delete File: ") {
            let path = path.trim().to_owned();
            i += 1;
            let old_text = read_workspace_text(&path, cwd).unwrap_or_default();
            let removed = old_text.lines().count();
            let unified_diff =
                build_unified_diff(&diff_header_path("a", &path), "/dev/null", &old_text, "");
            previews.push(FileDiffPreview {
                path,
                action: FileDiffAction::Delete,
                unified_diff,
                added: 0,
                removed,
            });
            continue;
        }

        if let Some(path) = line.strip_prefix("*** Update File: ") {
            let from_path = path.trim().to_owned();
            i += 1;
            let mut move_to = None;
            if i < lines.len()
                && let Some(dest) = lines[i]
                    .trim_end_matches('\r')
                    .strip_prefix("*** Move to: ")
            {
                move_to = Some(dest.trim().to_owned());
                i += 1;
            }
            let mut hunk_lines = Vec::new();
            while i < lines.len() && !is_patch_header(lines[i]) {
                hunk_lines.push(lines[i].trim_end_matches('\r'));
                i += 1;
            }
            let target_path = move_to.clone().unwrap_or_else(|| from_path.clone());
            let action = match move_to {
                Some(to) => FileDiffAction::Move {
                    from: from_path.clone(),
                    to,
                },
                None => FileDiffAction::Update,
            };
            let (unified_diff, added, removed) =
                synthesize_update_diff(&from_path, &target_path, &hunk_lines, cwd);
            previews.push(FileDiffPreview {
                path: target_path,
                action,
                unified_diff,
                added,
                removed,
            });
            continue;
        }

        i += 1;
    }

    previews
}

fn read_workspace_text(path: &str, cwd: &Path) -> Option<String> {
    if is_path_outside_cwd(path, cwd) {
        return None;
    }
    let full = cwd.join(path);
    let canon_cwd = fs::canonicalize(cwd).ok()?;
    let canon_file = fs::canonicalize(&full).ok()?;
    if !canon_file.starts_with(&canon_cwd) {
        return None;
    }
    fs::read_to_string(canon_file).ok()
}

fn is_patch_header(line: &str) -> bool {
    let trimmed = line.trim_end_matches('\r');
    trimmed.starts_with("*** Add File: ")
        || trimmed.starts_with("*** Delete File: ")
        || trimmed.starts_with("*** Update File: ")
        || trimmed == "*** End Patch"
}

fn synthesize_update_diff(
    from_path: &str,
    to_path: &str,
    hunk_lines: &[&str],
    cwd: &Path,
) -> (String, usize, usize) {
    if let Some(existing) = read_workspace_text(from_path, cwd)
        && let Some(updated) = apply_hunks_in_memory(&existing, hunk_lines)
    {
        let diff = TextDiff::from_lines(&existing, &updated);
        let mut added = 0;
        let mut removed = 0;
        for change in diff.iter_all_changes() {
            match change.tag() {
                ChangeTag::Insert => added += 1,
                ChangeTag::Delete => removed += 1,
                ChangeTag::Equal => {}
            }
        }
        let unified = diff
            .unified_diff()
            .context_radius(3)
            .header(
                &diff_header_path("a", from_path),
                &diff_header_path("b", to_path),
            )
            .to_string();
        if !unified.trim().is_empty() {
            return (unified, added, removed);
        }
    }

    let mut added = 0usize;
    let mut removed = 0usize;
    let mut out = format!(
        "--- {}\n+++ {}\n",
        diff_header_path("a", from_path),
        diff_header_path("b", to_path)
    );
    let mut current_hunk: Vec<String> = Vec::new();
    let mut old_count = 0usize;
    let mut new_count = 0usize;
    let mut cursor = 1usize;

    let flush = |out: &mut String,
                 current_hunk: &mut Vec<String>,
                 old_count: &mut usize,
                 new_count: &mut usize,
                 cursor: &mut usize| {
        if current_hunk.is_empty() {
            return;
        }
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            *cursor, *old_count, *cursor, *new_count
        ));
        for line in current_hunk.drain(..) {
            out.push_str(&line);
            out.push('\n');
        }
        *cursor += (*old_count).max(1);
        *old_count = 0;
        *new_count = 0;
    };

    for &line in hunk_lines {
        if line.starts_with("@@") {
            flush(
                &mut out,
                &mut current_hunk,
                &mut old_count,
                &mut new_count,
                &mut cursor,
            );
            continue;
        }
        if line == "*** End of File" {
            continue;
        }
        if let Some(rest) = line.strip_prefix('+') {
            added += 1;
            new_count += 1;
            current_hunk.push(format!("+{rest}"));
        } else if let Some(rest) = line.strip_prefix('-') {
            removed += 1;
            old_count += 1;
            current_hunk.push(format!("-{rest}"));
        } else if let Some(rest) = line.strip_prefix(' ') {
            old_count += 1;
            new_count += 1;
            current_hunk.push(format!(" {rest}"));
        } else {
            old_count += 1;
            new_count += 1;
            current_hunk.push(format!(" {line}"));
        }
    }
    flush(
        &mut out,
        &mut current_hunk,
        &mut old_count,
        &mut new_count,
        &mut cursor,
    );

    (out, added, removed)
}

fn apply_hunks_in_memory(existing: &str, hunk_lines: &[&str]) -> Option<String> {
    let mut file_lines: Vec<String> = existing.lines().map(ToOwned::to_owned).collect();
    let had_trailing_nl = existing.ends_with('\n');

    let mut hunks: Vec<Vec<&str>> = Vec::new();
    let mut current = Vec::new();
    for &line in hunk_lines {
        if line.starts_with("@@") {
            if !current.is_empty() {
                hunks.push(std::mem::take(&mut current));
            }
        } else if line != "*** End of File" {
            current.push(line);
        }
    }
    if !current.is_empty() {
        hunks.push(current);
    }

    let mut search_from = 0usize;
    for hunk in hunks {
        let mut old_block = Vec::new();
        let mut new_block = Vec::new();
        for line in hunk {
            if let Some(rest) = line.strip_prefix('+') {
                new_block.push(rest.to_owned());
            } else if let Some(rest) = line.strip_prefix('-') {
                old_block.push(rest.to_owned());
            } else if let Some(rest) = line.strip_prefix(' ') {
                old_block.push(rest.to_owned());
                new_block.push(rest.to_owned());
            } else {
                old_block.push(line.to_owned());
                new_block.push(line.to_owned());
            }
        }
        if old_block.is_empty() {
            file_lines.extend(new_block);
            continue;
        }
        let pos = find_subslice(&file_lines, &old_block, search_from)
            .or_else(|| find_subslice(&file_lines, &old_block, 0))?;
        let end = pos + old_block.len();
        let new_len = new_block.len();
        file_lines.splice(pos..end, new_block);
        search_from = pos + new_len;
    }

    let mut out = file_lines.join("\n");
    if had_trailing_nl || !out.is_empty() {
        out.push('\n');
    }
    Some(out)
}

fn find_subslice(haystack: &[String], needle: &[String], start: usize) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() || start > haystack.len() - needle.len() {
        return None;
    }
    (start..=haystack.len() - needle.len())
        .find(|&idx| haystack[idx..idx + needle.len()] == *needle)
}

fn build_unified_diff(old_header: &str, new_header: &str, old: &str, new: &str) -> String {
    TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .header(old_header, new_header)
        .to_string()
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}\n… [truncated]")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_apply_patch_add_update_delete_and_detects_outside_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        let external = dir.path().join("ext");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&external).unwrap();
        fs::write(ws.join("lib.rs"), "pub fn value() -> u32 {\n    1\n}\n").unwrap();
        fs::write(ws.join("old.txt"), "remove me\n").unwrap();
        fs::write(external.join("secret.txt"), "do not read\n").unwrap();

        let patch = "*** Begin Patch\n\
*** Update File: lib.rs\n\
@@\n\
 pub fn value() -> u32 {\n\
-    1\n\
+    42\n\
 }\n\
*** Add File: extra.rs\n\
+pub const OK: bool = true;\n\
*** Delete File: old.txt\n\
*** End Patch";

        let input = json!({ "input": patch });
        assert!(!edit_targets_outside_cwd(&input, &ws));
        let diffs = preview_apply_patch(&input, &ws);
        assert_eq!(diffs.len(), 3);
        assert_eq!(diffs[0].action, FileDiffAction::Update);
        assert_eq!((diffs[0].added, diffs[0].removed), (1, 1));
        assert!(diffs[0].unified_diff.contains("+    42"));
        assert_eq!(diffs[1].action, FileDiffAction::Add);
        assert_eq!(diffs[1].added, 1);
        assert_eq!(diffs[2].action, FileDiffAction::Delete);
        assert_eq!(diffs[2].removed, 1);

        let escape_input = json!({
            "input": "*** Begin Patch\n*** Update File: ../ext/secret.txt\n@@\n-do not read\n+hacked\n*** End Patch"
        });
        assert!(edit_targets_outside_cwd(&escape_input, &ws));
        // Preview never reads file contents outside workspace root
        let escape_diffs = preview_apply_patch(&escape_input, &ws);
        assert_eq!(escape_diffs.len(), 1);
    }

    #[test]
    fn extracts_commands_and_parses_outcomes() {
        assert_eq!(
            extract_run_commands(&json!({"commands": ["cargo test", "cargo clippy"]})),
            vec!["cargo test", "cargo clippy"]
        );
        let outcomes = parse_command_outcomes(&json!([
            {"query": "cargo test", "result": "test result: ok. 3 passed", "success": true},
            {"query": "false", "result": "[Command exited with code 1]", "success": false, "error": "Command exited with code 1"}
        ]));
        assert_eq!(outcomes.len(), 2);
        assert!(outcomes[0].success);
        assert!(outcomes[0].output.contains("3 passed"));
        assert!(!outcomes[1].success);
        assert_eq!(
            outcomes[1].error.as_deref(),
            Some("Command exited with code 1")
        );
    }

    #[test]
    fn git_checkpoint_captures_and_restores_modified_added_and_deleted_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Plain directory is not a Git repository
        assert!(!is_git_repo(root));
        assert!(create_checkpoint(root).is_err());

        run_git(root, &["init"]).unwrap();
        run_git(root, &["config", "core.autocrlf", "false"]).unwrap();
        fs::write(root.join("app.txt"), "v1\n").unwrap();
        fs::write(root.join("keep.txt"), "stay\n").unwrap();
        run_git(root, &["add", "."]).unwrap();
        run_git_with_author(root, &["commit", "-m", "initial"]).unwrap();
        assert!(is_git_repo(root));

        // Create a pre-turn dirty modification + untracked file
        fs::write(root.join("app.txt"), "v1-local-edit\n").unwrap();
        fs::write(root.join("notes.txt"), "my local note\n").unwrap();

        let ckpt = create_checkpoint(root).unwrap();
        // Does not pollute git stash list
        assert!(run_git(root, &["stash", "list"]).unwrap().is_empty());

        // Simulate coding turn changes: modify, delete, and add a new file
        fs::write(root.join("app.txt"), "v2-patched\n").unwrap();
        fs::remove_file(root.join("keep.txt")).unwrap();
        fs::write(root.join("generated.txt"), "new file from patch\n").unwrap();

        restore_checkpoint(root, &ckpt).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("app.txt")).unwrap(),
            "v1-local-edit\n"
        );
        assert_eq!(fs::read_to_string(root.join("keep.txt")).unwrap(), "stay\n");
        assert_eq!(
            fs::read_to_string(root.join("notes.txt")).unwrap(),
            "my local note\n"
        );
        assert!(!root.join("generated.txt").exists());

        // Moving HEAD prevents unsafe restore
        fs::write(root.join("app.txt"), "committed\n").unwrap();
        run_git(root, &["add", "app.txt"]).unwrap();
        run_git_with_author(root, &["commit", "-m", "second"]).unwrap();
        assert!(restore_checkpoint(root, &ckpt).is_err());
    }
}
