use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};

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
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| std::env::home_dir().map(|home| home.join(".local/share")))
            .ok_or_else(|| io::Error::other("No application data directory"))?;
        Self::in_directory(data_home.join("loccle-desktop"))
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

    pub fn motion(&self) -> crate::motion::Store {
        crate::motion::Store(self.directory.join("motion"))
    }

    pub fn artifacts(&self) -> crate::artifacts::ImageStore {
        crate::artifacts::ImageStore::new(self.directory.join("artifacts"))
    }

    fn path(&self) -> PathBuf {
        self.directory.join("workspace.json")
    }

    pub fn load<T: DeserializeOwned>(&self) -> io::Result<Option<T>> {
        match File::open(self.path()) {
            Ok(file) => Ok(Some(serde_json::from_reader(BufReader::new(file))?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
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

fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    Ok(())
}
