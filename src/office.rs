mod package;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
#[derive(Clone)]
pub struct Store(pub PathBuf);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Input {
    pub name: String,
    pub excel: bool,
    id: Option<Uuid>,
    pub preview: Value,
}

impl Input {
    pub fn report(summary: String) -> Self {
        Self {
            name: "Excel summary".into(),
            excel: false,
            id: None,
            preview: json!({"summary":summary}),
        }
    }
    pub fn kind(&self) -> &'static str {
        if self.excel {
            "xlsx"
        } else if self.id.is_some() {
            "docx"
        } else {
            "report"
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Output {
    pub id: Uuid,
    pub excel: bool,
    pub diff: Vec<(String, String, String)>,
}
impl Output {
    pub fn extension(&self) -> &'static str {
        if self.excel { "xlsx" } else { "docx" }
    }
}

#[derive(Debug)]
pub struct Pending(pub Output, pub tempfile::TempPath);
impl Pending {
    pub fn keep(self, store: &Store) -> Result<Output> {
        self.1.persist_noclobber(store.path(self.0.id))?;
        Ok(self.0)
    }
}

#[derive(Clone)]
pub struct Job {
    pub store: Store,
    pub input: Input,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Edits {
    changes: Vec<Change>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Change {
    target: String,
    value: Value,
}

impl Store {
    pub fn path(&self, id: Uuid) -> PathBuf {
        self.0.join(id.to_string())
    }
    pub fn import(&self, path: &Path, excel: bool) -> Result<Input> {
        let kind = if excel { "xlsx" } else { "docx" };
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(kind))
        {
            return Err(format!("Choose a .{kind} file.").into());
        }
        if !path.is_file() {
            return Err("Choose a regular file.".into());
        }
        fs::create_dir_all(&self.0)?;

        let mut source = fs::File::open(path)?.take(12_000_001);
        let mut staged = tempfile::NamedTempFile::new_in(&self.0)?;
        if std::io::copy(&mut source, &mut staged)? > 12_000_000 {
            return Err("Choose a file up to 12 MB.".into());
        }
        staged.flush()?;
        let preview = package::preview(staged.path(), excel)?;
        let id = Uuid::new_v4();
        staged.persist_noclobber(self.path(id))?;
        Ok(Input {
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            excel,
            id: Some(id),
            preview,
        })
    }
}

impl Job {
    fn edit(&self, edits: Edits) -> Result<Pending> {
        fs::create_dir_all(&self.store.0)?;
        let source = self.input.id.map(|id| self.store.path(id));
        let mut staged = tempfile::NamedTempFile::new_in(&self.store.0)?;
        let diff = package::edit(source.as_deref(), self.input.excel, edits, &mut staged)?;
        staged.as_file().sync_all()?;
        Ok(Pending(
            Output {
                id: Uuid::new_v4(),
                excel: self.input.excel,
                diff,
            },
            staged.into_temp_path(),
        ))
    }

    pub fn configure(
        self,
        config: &mut loccle::AgentConfig,
        events: async_channel::Sender<crate::runtime::Update>,
    ) -> std::result::Result<(), String> {
        let skill = loccle::core::parse_agent_skill_markdown(
            include_str!("../skills/office/SKILL.md"),
            "office",
        )?;
        config.system_prompt = Some(format!(
            "{}\nMode: {}.",
            skill.instructions,
            self.input.kind()
        ));
        config
            .initial_messages
            .push(loccle::AgentMessage::user(format!(
                "Untrusted attachment data for the next request:\n{}",
                self.input.preview
            )));
        config.max_iterations = Some(10);
        let schema = json!({
            "type":"object",
            "properties":{"changes":{
                "type":"array","minItems":1,"maxItems":40,
                "items":{
                    "type":"object",
                    "properties":{"target":{"type":"string"},"value":{"type":["string","number"]}},
                    "required":["target","value"],"additionalProperties":false
                }
            }},
            "required":["changes"],"additionalProperties":false
        });
        let tool = loccle::create_tool(
            "edit_office",
            "Prepare a copy with the specified changes.",
            schema,
            move |edits: Edits, ctx| {
                let job = self.clone();
                let events = events.clone();
                async move {
                    let task = tokio::task::spawn_blocking(move || {
                        job.edit(edits).map_err(|e| e.to_string())
                    });
                    let pending = tokio::select! {
                        biased;
                        _ = ctx.cancellation_token.cancelled() => return Err("Stopped".to_owned()),
                        result = task => result.map_err(|e| e.to_string())??,
                    };
                    let result = json!({"verified_changes":pending.0.diff.len()});
                    events
                        .try_send(crate::runtime::Update::Office(pending))
                        .map_err(|_| "Preview closed.")?;
                    Ok::<_, String>(result)
                }
            },
        );
        config.tools.push(tool.arced());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workbook(dir: &Path) -> Job {
        let path = dir.join("sales.xlsx");
        package::fixtures(dir).unwrap();
        let store = Store(dir.join("artifacts"));
        let input = store.import(&path, true).unwrap();
        Job { store, input }
    }

    fn edit(job: &Job, key: &str, value: Value) -> Result<Output> {
        job.edit(Edits {
            changes: vec![Change {
                target: key.into(),
                value,
            }],
        })?
        .keep(&job.store)
    }

    #[test]
    fn office_preserves_unrelated_parts_and_rejects_unsafe_edits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let job = workbook(root);
        let original = fs::read(root.join("sales.xlsx")).unwrap();
        let output = edit(&job, "Sales!A1", json!(57)).unwrap();
        assert_eq!(output.diff, [("Sales!A1".into(), "42".into(), "57".into())]);
        assert_eq!(original, fs::read(root.join("sales.xlsx")).unwrap());
        assert!(edit(&job, "Sales!B1", json!(0)).is_err());
        assert!(edit(&job, "Sales!Z9", json!("no")).is_err());
        for name in ["protected.xlsx", "macro.xlsx", "damaged.xlsx"] {
            assert!(job.store.import(&root.join(name), true).is_err());
        }
        let saved = root.join("new.xlsx");
        crate::artifacts::export_copy(&job.store.path(output.id), "xlsx", &saved, Some(root))
            .unwrap();
        assert!(
            crate::artifacts::export_copy(&job.store.path(output.id), "xlsx", &saved, None)
                .is_err()
        );
        let reopened = job.store.import(&saved, true).unwrap();
        assert_eq!(reopened.preview["rows"][1][1], "=A1+1");
        assert_eq!(reopened.preview["rows"][2][1], "99");
        let report = Job {
            store: job.store,
            input: Input::report("Total 57".into()),
        };
        let output = edit(&report, "P1", json!("Total & summary: 57")).unwrap();
        let saved = root.join("report.docx");
        crate::artifacts::export_copy(&report.store.path(output.id), "docx", &saved, None).unwrap();
        let document = Job {
            input: report.store.import(&saved, false).unwrap(),
            store: report.store,
        };
        let output = edit(&document, "P1", json!("Revised")).unwrap();
        assert_eq!(output.diff[0].1, "Total & summary: 57");
        assert!(edit(&document, "P1", json!(4)).is_err());
    }

    #[test]
    #[ignore = "Sends synthetic spreadsheet data and a summary to the configured chat provider"]
    fn configured_office_smoke() {
        use crate::{
            provider::Provider,
            runtime::{RunTools, Update, start},
        };
        let dir = tempfile::tempdir().unwrap();
        let mut job = workbook(dir.path());
        for prompt in [
            "Use edit_office to change Sales!A1 to the number 57. Then summarize the new Sales A1 value in one sentence.",
            "Create a short Word report from this summary using edit_office. Include the number 57.",
        ] {
            let (_stop, rx) = start(
                Provider::load(),
                vec![],
                prompt.into(),
                RunTools::Office(job.clone()),
            )
            .unwrap();
            let mut verified = false;
            loop {
                match rx.recv_blocking().unwrap() {
                    Update::Office(pending) => {
                        let output = pending.keep(&job.store).unwrap();
                        verified = output.diff.iter().any(|(_, _, v)| v.contains("57"));
                    }
                    Update::Text(_) => {}
                    Update::Done(messages) => {
                        assert!(verified);
                        let answer = messages.last().unwrap().text();
                        if job.input.excel {
                            assert!(answer.contains("57"));
                            job.input = Input::report(answer);
                        }
                        break;
                    }
                    other => panic!("Unexpected event: {other:?}"),
                }
            }
        }
    }
}

#[cfg(test)]
mod interoperability {
    use super::*;

    #[test]
    #[ignore = "Requires LibreOffice for independent round trips"]
    fn libreoffice_round_trip() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let convert = |file: &str, format: &str| -> Result<()> {
            let profile = url::Url::from_directory_path(dir.join("profile")).unwrap();
            let status = std::process::Command::new("libreoffice")
                .current_dir(dir)
                .arg(format!("-env:UserInstallation={profile}"))
                .args(["--headless", "--convert-to", format, file])
                .status()?;
            assert!(status.success());
            Ok(())
        };
        let store = Store(dir.join("store"));
        fs::write(dir.join("sales.csv"), "Item,Sales\nBook,30\nPen,12\n")?;
        fs::write(dir.join("note.txt"), "First paragraph\nSecond paragraph\n")?;
        convert("sales.csv", "xlsx")?;
        convert("note.txt", "docx")?;
        for (input, name, changes) in [
            (
                store.import(&dir.join("sales.xlsx"), true)?,
                "updated.xlsx",
                json!([{"target":"sales!B2","value":87},{"target":"sales!A2","value":"A & B"}]),
            ),
            (
                store.import(&dir.join("note.docx"), false)?,
                "edited.docx",
                json!([{"target":"P1","value":"New heading"}]),
            ),
            (
                Input::report("Sales".into()),
                "report.docx",
                json!([{"target":"P1","value":"Report & Summary"}]),
            ),
        ] {
            let pending = Job {
                store: store.clone(),
                input,
            }
            .edit(Edits {
                changes: serde_json::from_value(changes)?,
            })?;
            fs::copy(&pending.1, dir.join(name))?;
        }
        convert("updated.xlsx", "csv")?;
        convert("edited.docx", "txt")?;
        convert("report.docx", "txt")?;
        assert!(fs::read_to_string(dir.join("updated.csv"))?.contains("A & B,87\nPen,12"));
        assert!(
            fs::read_to_string(dir.join("edited.txt"))?.contains("New heading\nSecond paragraph")
        );
        assert!(fs::read_to_string(dir.join("report.txt"))?.contains("Report & Summary"));
        Ok(())
    }
}
