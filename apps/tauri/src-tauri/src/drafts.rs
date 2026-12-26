//! Device-local composer drafts for the desktop preview.
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct DraftFiles {
    directory: PathBuf,
}

impl DraftFiles {
    pub fn new(directory: &Path) -> Self {
        Self {
            directory: directory.to_owned(),
        }
    }

    pub fn attachment_index(&self) -> Self {
        Self::new(&self.directory.join("tauri-attachments"))
    }

    pub fn load(&self, key: &str) -> io::Result<String> {
        Ok(self.read()?.remove(key).unwrap_or_default())
    }

    pub fn save(&self, key: &str, text: &str) -> io::Result<()> {
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.directory.join("tauri-drafts.lock"))?;
        lock.lock()?;
        let mut drafts = self.read()?;
        if text.is_empty() {
            if drafts.remove(key).is_none() {
                return Ok(());
            }
        } else {
            if drafts.get(key).is_some_and(|draft| draft == text) {
                return Ok(());
            }
            drafts.insert(key.to_owned(), text.to_owned());
        }
        let mut output = tempfile::NamedTempFile::new_in(&self.directory)?;
        serde_json::to_writer(output.as_file_mut(), &drafts)?;
        output.as_file().sync_all()?;
        output.persist(self.directory.join("tauri-drafts.json"))?;
        Ok(())
    }

    pub fn ensure_directory(&self) -> io::Result<()> {
        fs::create_dir_all(&self.directory)
    }

    pub fn read(&self) -> io::Result<BTreeMap<String, String>> {
        match fs::read(self.directory.join("tauri-drafts.json")) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(error) => Err(error),
        }
    }
}
