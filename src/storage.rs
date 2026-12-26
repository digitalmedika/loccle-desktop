use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

pub const CURRENT_WORKSPACE_VERSION: u32 = 2;

pub fn default_data_dir() -> io::Result<PathBuf> {
    #[cfg(windows)]
    let (data_env, fallback) = ("LOCALAPPDATA", "AppData/Local");
    #[cfg(not(windows))]
    let (data_env, fallback) = ("XDG_DATA_HOME", ".local/share");

    let data_home = std::env::var_os(data_env)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(fallback)))
        .ok_or_else(|| io::Error::other("No application data directory"))?;
    Ok(data_home.join("loccle-desktop"))
}

#[derive(Debug)]
pub enum LoadOutcome<T> {
    Clean,
    Loaded(T),
    Migrated {
        workspace: T,
        #[cfg_attr(not(test), allow(dead_code))]
        from_version: u32,
    },
    Recovered {
        backup: PathBuf,
        reason: String,
    },
}

pub struct Storage {
    directory: PathBuf,
    _lock: File,
}

impl Drop for Storage {
    fn drop(&mut self) {
        let _ = self._lock.unlock();
    }
}

impl Storage {
    pub fn open() -> io::Result<Self> {
        Self::in_directory(default_data_dir()?)
    }

    pub(crate) fn in_directory(directory: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&directory)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("workspace.lock"))?;
        lock.try_lock().map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => {
                io::Error::other("Loccle is already using this workspace")
            }
            std::fs::TryLockError::Error(error) => error,
        })?;
        Ok(Self {
            directory,
            _lock: lock,
        })
    }

    pub fn office(&self) -> crate::office::Store {
        crate::office::Store(self.directory.join("office"))
    }

    pub fn design_review(&self) -> PathBuf {
        self.directory.join("design-review.html")
    }

    pub fn presentations(&self) -> crate::presentation::Store {
        crate::presentation::Store(self.directory.join("presentations"))
    }

    pub fn motion(&self) -> crate::motion::Store {
        crate::motion::Store(self.directory.join("motion"))
    }

    pub fn artifacts(&self) -> crate::artifacts::ImageStore {
        crate::artifacts::ImageStore::new(self.directory.join("artifacts"))
    }

    fn path(&self) -> PathBuf {
        self.directory.join("workspace.json")
    }

    #[cfg(test)]
    pub fn load<T: DeserializeOwned>(&self) -> io::Result<Option<T>> {
        match File::open(self.path()) {
            Ok(file) => Ok(Some(serde_json::from_reader(BufReader::new(file))?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn load_or_recover<T, F>(&self, migrate: F) -> io::Result<LoadOutcome<T>>
    where
        T: DeserializeOwned + Serialize,
        F: FnOnce(u32, Value) -> Result<T, String>,
    {
        let file = match File::open(self.path()) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(LoadOutcome::Clean);
            }
            Err(error) => return Err(error),
        };

        let raw: Value = match serde_json::from_reader(BufReader::new(file)) {
            Ok(value) => value,
            Err(error) => {
                let backup = self.backup_corrupt_workspace()?;
                return Ok(LoadOutcome::Recovered {
                    backup,
                    reason: format!("Damaged workspace JSON ({error})"),
                });
            }
        };

        let version = raw
            .get("version")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);

        if version == 0 || version > CURRENT_WORKSPACE_VERSION {
            let backup = self.backup_corrupt_workspace()?;
            return Ok(LoadOutcome::Recovered {
                backup,
                reason: format!("Unsupported workspace version {version}"),
            });
        }

        match migrate(version, raw) {
            Ok(workspace) => {
                if version < CURRENT_WORKSPACE_VERSION {
                    let _ = self.save(&workspace);
                    Ok(LoadOutcome::Migrated {
                        workspace,
                        from_version: version,
                    })
                } else {
                    Ok(LoadOutcome::Loaded(workspace))
                }
            }
            Err(reason) => {
                let backup = self.backup_corrupt_workspace()?;
                Ok(LoadOutcome::Recovered { backup, reason })
            }
        }
    }

    fn backup_corrupt_workspace(&self) -> io::Result<PathBuf> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut candidate = self
            .directory
            .join(format!("workspace.backup-{stamp}.json"));
        let mut suffix = 1u32;
        while candidate.exists() {
            candidate = self
                .directory
                .join(format!("workspace.backup-{stamp}-{suffix}.json"));
            suffix += 1;
        }
        fs::rename(self.path(), &candidate)?;
        sync_directory(&self.directory)?;
        Ok(candidate)
    }

    /// Removes orphaned `motion/staging-*` directories left behind if a previous
    /// process exited abruptly while rendering.
    pub fn cleanup_stale_staging(&self) -> usize {
        let motion_dir = self.directory.join("motion");
        let Ok(entries) = fs::read_dir(&motion_dir) else {
            return 0;
        };
        let mut removed = 0;
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("staging-")
                && entry.path().is_dir()
                && fs::remove_dir_all(entry.path()).is_ok()
            {
                removed += 1;
            }
        }
        removed
    }

    pub fn save(&self, workspace: &impl Serialize) -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
        let mut writer = BufWriter::new(file.as_file_mut());
        serde_json::to_writer(&mut writer, workspace)?;
        writer.flush()?;
        drop(writer);
        file.as_file().sync_all()?;
        file.persist(self.path())?;
        sync_directory(&self.directory)
    }
}

fn sync_directory(#[cfg_attr(not(unix), allow(unused_variables))] path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};
    use serde_json::json;

    #[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    struct TestWorkspace {
        version: u32,
        items: Vec<String>,
    }

    #[test]
    fn clean_install_migration_corruption_recovery_and_staging_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::in_directory(dir.path().to_owned()).unwrap();

        // 1. Clean installation starts empty without error
        let clean = storage
            .load_or_recover::<TestWorkspace, _>(|_, _| unreachable!())
            .unwrap();
        assert!(matches!(clean, LoadOutcome::Clean));

        // 2. Migrates v1 -> v2 seamlessly
        fs::write(
            dir.path().join("workspace.json"),
            r#"{"version":1,"items":["hello"]}"#,
        )
        .unwrap();
        let migrated = storage
            .load_or_recover(|version, mut raw| {
                if version == 1 {
                    raw["version"] = json!(CURRENT_WORKSPACE_VERSION);
                }
                serde_json::from_value::<TestWorkspace>(raw).map_err(|e| e.to_string())
            })
            .unwrap();
        match migrated {
            LoadOutcome::Migrated {
                workspace,
                from_version,
            } => {
                assert_eq!(from_version, 1);
                assert_eq!(workspace.version, CURRENT_WORKSPACE_VERSION);
                assert_eq!(workspace.items, vec!["hello"]);
            }
            other => panic!("Expected Migrated, got {other:?}"),
        }
        let persisted: TestWorkspace = storage.load().unwrap().unwrap();
        assert_eq!(persisted.version, CURRENT_WORKSPACE_VERSION);

        // 3. Corrupted JSON backs up original file and leaves storage usable
        fs::write(dir.path().join("workspace.json"), "{truncated json").unwrap();
        let recovered = storage
            .load_or_recover::<TestWorkspace, _>(|_, raw| {
                serde_json::from_value(raw).map_err(|e| e.to_string())
            })
            .unwrap();
        match recovered {
            LoadOutcome::Recovered { backup, reason } => {
                assert!(backup.is_file());
                assert_eq!(fs::read_to_string(&backup).unwrap(), "{truncated json");
                assert!(reason.contains("Damaged workspace JSON"));
                assert!(!dir.path().join("workspace.json").exists());
            }
            other => panic!("Expected Recovered, got {other:?}"),
        }

        // 4. Unsupported future version backs up instead of silently breaking
        fs::write(dir.path().join("workspace.json"), r#"{"version":99}"#).unwrap();
        let future = storage
            .load_or_recover::<TestWorkspace, _>(|_, _| unreachable!())
            .unwrap();
        match future {
            LoadOutcome::Recovered { backup, reason } => {
                assert!(backup.is_file());
                assert!(reason.contains("Unsupported workspace version 99"));
            }
            other => panic!("Expected Recovered, got {other:?}"),
        }

        // 5. Stale motion staging dirs are cleaned up while persisted clips stay intact
        let motion_dir = dir.path().join("motion");
        fs::create_dir_all(motion_dir.join("staging-aborted")).unwrap();
        fs::write(motion_dir.join("staging-aborted/clip.mp4"), b"partial").unwrap();
        fs::write(motion_dir.join("saved-clip.mp4"), b"complete").unwrap();
        assert_eq!(storage.cleanup_stale_staging(), 1);
        assert!(!motion_dir.join("staging-aborted").exists());
        assert!(motion_dir.join("saved-clip.mp4").is_file());
    }
}
